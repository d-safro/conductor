//! `encore.library`: a library per account over one set of files (see `crate::shelf`).
//!
//! - `getLibrary`: whether your library is your own or the server's shared one, and what it holds.
//! - `addToLibrary?id=…`: put songs in your library; an album's or an artist's id stands for their songs.
//! - `removeFromLibrary?id=…`: take them out again. The files stay on the server (they're everyone's); only an
//!   admin deletes a song for good (`encore.removeSongs`).
//! - `setLibrary?own=true|false[&start=shared|mine][&username=]`: have a library of your own, or share the server's
//!   (an admin can set anyone's).
//!
//! In every answer that lists songs, albums or artists, one that is on the server but not in your library has
//! `inLibrary: false` (the field is left out otherwise). Lists show your library; `library=server` on a list or
//! search call shows the whole server instead, for picking what to add.

use serde_json::json;

use super::{ApiError, Ctx, Reply, ok};
use crate::shelf::{self, Scope, Start};

async fn info(c: &Ctx, user_id: &str, own: bool) -> Result<serde_json::Value, ApiError> {
    let scope = Scope::of(&c.st.db, user_id, own).await;
    let (songs, albums, artists, server) = shelf::counts(&c.st.db, &scope).await?;
    Ok(json!({ "own": own, "songCount": songs, "albumCount": albums, "artistCount": artists, "serverSongCount": server }))
}

pub async fn get(c: &Ctx) -> Result<Reply, ApiError> {
    ok(json!({ "library": info(c, &c.user.id, c.user.own_library).await? }))
}

/// The songs the `id`s stand for (songs, albums, artists). An id that is none of them is "not found".
async fn songs_of(c: &Ctx, ids: &[&str]) -> Result<Vec<String>, ApiError> {
    if ids.is_empty() {
        return Err(ApiError::missing("id"));
    }
    let mut out: Vec<String> = vec![];
    for id in ids {
        let Some(songs) = shelf::tracks_of(&c.st.db, id).await? else { return Err(ApiError::not_found("Item")) };
        for s in songs {
            if !out.contains(&s) {
                out.push(s);
            }
        }
    }
    Ok(out)
}

pub async fn add(c: &Ctx) -> Result<Reply, ApiError> {
    let songs = songs_of(c, &c.p.all("id")).await?;
    let added = shelf::add_and_tell(&c.st, &c.user.id, &songs).await?;
    let mut v = info(c, &c.user.id, c.user.own_library).await?;
    v["added"] = added.into();
    ok(json!({ "library": v }))
}

pub async fn remove(c: &Ctx) -> Result<Reply, ApiError> {
    let songs = songs_of(c, &c.p.all("id")).await?;
    let done = shelf::remove_tracks(&c.st.db, &c.user.id, &songs).await?;
    if !done.removed.is_empty() {
        shelf::changed(&c.st, &c.user.id);
    }
    let mut v = info(c, &c.user.id, c.user.own_library).await?;
    v["removed"] = done.removed.len().into();
    // songs of the shared library stay in the library of an account that shares it
    v["shared"] = done.shared.len().into();
    ok(json!({ "library": v }))
}

pub async fn set(c: &Ctx) -> Result<Reply, ApiError> {
    let own = c.p.bool("own").ok_or_else(|| ApiError::missing("own"))?;
    let start = match c.p.get("start").unwrap_or("shared") {
        "shared" => Start::Shared,
        "mine" => Start::Mine,
        other => return Err(ApiError::new(10, format!("start: shared or mine, not {other}"))),
    };
    let (id, name) = match c.p.get("username").filter(|n| !n.is_empty() && !n.eq_ignore_ascii_case(&c.user.name)) {
        None => (c.user.id.clone(), c.user.name.clone()),
        Some(_) if !c.user.is_admin => return Err(ApiError::new(50, "Only admins can change someone else's library")),
        Some(n) => {
            let (id, name, _) = super::users::find(c, n).await?;
            (id, name)
        }
    };
    shelf::set_mode(&c.st.db, &id, own, start).await?;
    shelf::changed(&c.st, &id);
    tracing::info!(user = %name, own, by = %c.user.name, "library changed");
    ok(json!({ "library": info(c, &id, own).await? }))
}
