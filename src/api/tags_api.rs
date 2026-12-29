//! `encore.tags`: a song's details (title, artist, album, album artist, track, disc, year, genre) fixed by hand,
//! with suggested fixes, undo, and the list of songs whose details look wrong. The work is `crate::tags`. Admins
//! only: the files are everyone's.

use serde_json::{Value, json};

use super::{ApiError, Ctx, Reply, empty, ok};
use crate::tags::{self, FIELDS, Patch, Refusal, problems, suggest};

fn admins_only(c: &Ctx) -> Result<(), ApiError> {
    if c.user.is_admin { Ok(()) } else { Err(ApiError::new(50, "Only admins can change songs' details")) }
}

fn refused(r: Refusal) -> ApiError {
    match r {
        Refusal::NotFound => ApiError::not_found("Song"),
        Refusal::Bad(m) => ApiError::new(10, m),
        Refusal::Conflict(m) => ApiError::new(0, m),
        Refusal::Server(e) => e.into(),
    }
}

async fn song(c: &Ctx) -> Result<tags::Song, ApiError> {
    tags::song(&c.st.db, c.p.req("id")?).await?.ok_or_else(|| ApiError::not_found("Song"))
}

/// A song's details, where its file is, whether they were changed here and what looks wrong with them.
pub async fn get_song_tags(c: &Ctx) -> Result<Reply, ApiError> {
    admins_only(c)?;
    let s = song(c).await?;
    ok(json!({ "songTags": tags::shown(&c.st, &s).await? }))
}

/// Suggested fixes for a song, the likeliest first. `query`: look it up by these words instead.
pub async fn get_tag_suggestions(c: &Ctx) -> Result<Reply, ApiError> {
    admins_only(c)?;
    let s = song(c).await?;
    let query = c.p.get("query").map(str::trim).filter(|q| !q.is_empty());
    if query.is_some_and(|q| q.chars().count() > 200) {
        return Err(ApiError::new(10, "query is too long"));
    }
    let (found, asked) = suggest::suggest(&c.st, &s, query).await?;
    let now = s.tags();
    let list: Vec<Value> = found.iter().map(|x| suggest::json_of(&now, x)).collect();
    ok(json!({ "tagSuggestions": {
        "id": s.id, "query": query.unwrap_or(""), "online": c.st.cfg.tags_online, "sources": asked, "suggestion": list,
    } }))
}

/// Change a song's details: only the fields sent change; one sent empty is taken out (not the title or artist).
/// `wholeAlbum=true`: the album's name, album artist, year and genre go on every song of the album.
pub async fn set_song_tags(c: &Ctx) -> Result<Reply, ApiError> {
    admins_only(c)?;
    let id = c.p.req("id")?;
    let mut patch = Patch::new();
    for k in FIELDS {
        if let Some(v) = c.p.get(k) {
            patch.insert((*k).into(), json!(v));
        }
    }
    if patch.is_empty() {
        return Err(ApiError::new(10, format!("Nothing to change: send one of {}", FIELDS.join(", "))));
    }
    let whole = c.p.bool("wholeAlbum").unwrap_or(false);
    let (st, by, song) = (c.st.clone(), c.user.name.clone(), id.to_string());
    let done = tags::to_its_end(async move { tags::set(&st, &by, &song, &patch, whole).await }).await.map_err(refused)?;
    let s = tags::song(&c.st.db, id).await?.ok_or_else(|| ApiError::not_found("Song"))?;
    let mut v = tags::shown(&c.st, &s).await?;
    v["changed"] = json!(done.ids.len());
    v["keptOnServer"] = json!(done.kept_here);
    if done.kept_here > 0 {
        v["note"] = json!(format!("The file couldn't be written ({}), so the change is kept on the server", done.why));
    }
    ok(json!({ "songTags": v }))
}

/// Take back what was changed here: the song's details are what its file said before.
pub async fn undo_song_tags(c: &Ctx) -> Result<Reply, ApiError> {
    admins_only(c)?;
    let id = c.p.req("id")?;
    let (st, by, song) = (c.st.clone(), c.user.name.clone(), id.to_string());
    tags::to_its_end(async move { tags::undo(&st, &by, &song).await }).await.map_err(refused)?;
    let s = tags::song(&c.st.db, id).await?.ok_or_else(|| ApiError::not_found("Song"))?;
    ok(json!({ "songTags": tags::shown(&c.st, &s).await? }))
}

/// The songs whose details look wrong, the gravest first, each with the fix the rules would make.
pub async fn get_tag_problems(c: &Ctx) -> Result<Reply, ApiError> {
    admins_only(c)?;
    let kind = match c.p.get("kind").filter(|k| !k.is_empty()) {
        None => None,
        Some(k) => match problems::KINDS.iter().find(|x| x.eq_ignore_ascii_case(k)) {
            Some(x) => Some(*x),
            None => return Err(ApiError::new(10, format!("Unknown kind: {k} (one of {})", problems::KINDS.join(", ")))),
        },
    };
    let offset = c.p.int("offset").unwrap_or(0).max(0) as usize;
    let count = c.p.int("count").unwrap_or(50).clamp(0, 500) as usize;
    let ignored = c.p.bool("ignored").unwrap_or(false);
    ok(json!({ "tagProblems": problems::list(&c.st, kind, ignored, offset, count).await? }))
}

/// Set songs (`id`, once each) aside as fine the way they are, or with `ignore=false` bring them back.
pub async fn ignore_tag_problems(c: &Ctx) -> Result<Reply, ApiError> {
    admins_only(c)?;
    let ids = c.p.all("id");
    if ids.is_empty() {
        return Err(ApiError::missing("id"));
    }
    for id in &ids {
        if tags::song(&c.st.db, id).await?.is_none() {
            return Err(ApiError::not_found("Song"));
        }
    }
    problems::ignore(&c.st.db, &ids, c.p.bool("ignore").unwrap_or(true)).await?;
    empty()
}
