//! Transpose (imports from other services) for apps: `encore.import`. Each user sees and changes only their own.
//!
//!   POST importUpload?name=<file name>            body: the export (zip, json, csv, xml, m3u) → {import}
//!   importOnline?source=spotify|lastfm|deezer&account=   (Last.fm user name, Deezer user id) → {import}
//!                                                 (spotify: the server's Spotify login, for admins and the user
//!                                                 Spotify sync is for)
//!   importLink?url=&start=&askMissing=&keepSynced=   a playlist's or album's link (Spotify, Apple Music, Deezer,
//!                                                 TIDAL; a Deezer profile's) → {import}. start=true brings it in
//!                                                 at once; otherwise it waits at its preview, like the others
//!   getLinkedPlaylists[?id=]                      → {linkedPlaylists: {playlist: [...], service: [...], canAsk}}:
//!                                                 your playlists that came from a link, and which services' links
//!                                                 this server reads
//!   updateLinkedPlaylist?id=&keepSynced=&sync=    keep it up to date (or stop); sync=true reads it again now
//!                                                 → {linkedPlaylist, import?}
//!   unlinkPlaylist?id=                            forget where it came from (the playlist stays)
//!   getImports                                    → {imports: {import: [...]}} (newest first)
//!   getImport?id=                                 → {import: {id, status, progress, source, report, …}}
//!   startImport?id=&kinds=liked,albums,artists,playlists,plays,ratings,counts,podcasts&askMissing=N|all
//!               &keepSynced=
//!   undoImport?id=   deleteImport?id=
//!
//! status: reading → preview (report: what was found, matchRate, changes it would make) → running → done
//! (report.changes: what it changed) → undone; or failed (error).

use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
};

use serde_json::json;

use super::{ApiError, Ctx, Reply, ok};
use crate::{
    auth::User,
    import::{
        apply::{MAX_ASK, Options},
        jobs,
        link::{self, Pasted, Service},
    },
};

async fn mine(c: &Ctx) -> Result<jobs::BatchRow, ApiError> {
    let id = c.p.req("id")?;
    match jobs::get(&c.st, id).await? {
        Some(b) if b.user_id == c.user.id => Ok(b),
        _ => Err(ApiError::not_found("Import")),
    }
}

fn failed(e: anyhow::Error) -> ApiError {
    ApiError::new(0, format!("{e:#}"))
}

/// Uploads still arriving, per user: they count as waiting imports, so several sent at once can't all pass the
/// check before any of them is made an import.
static ARRIVING: LazyLock<Mutex<HashMap<String, i64>>> = LazyLock::new(Default::default);

/// One upload's place among the arriving ones, given back when it's dropped (made an import, or failed).
struct Arriving(String);

impl Arriving {
    /// Takes a place: how many others were arriving already.
    fn take(user: &str) -> (Self, i64) {
        let mut g = ARRIVING.lock().unwrap_or_else(|e| e.into_inner());
        let n = g.entry(user.to_string()).or_default();
        *n += 1;
        (Self(user.to_string()), *n - 1)
    }
}

impl Drop for Arriving {
    fn drop(&mut self) {
        let mut g = ARRIVING.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = g.get_mut(&self.0) {
            *n -= 1;
            if *n <= 0 {
                g.remove(&self.0);
            }
        }
    }
}

pub async fn upload(st: &crate::api::Shared, user: &User, name: &str, body: axum::body::Body) -> Result<Reply, ApiError> {
    let (_place, others) = Arriving::take(&user.id);
    jobs::room_besides(st, &user.id, others).await.map_err(failed)?; // before taking the upload
    let file = jobs::save_upload_stream(st, name, body).await.map_err(failed)?;
    let id = match jobs::create(st, &user.id, json!({ "file": file, "name": name })).await {
        Ok(id) => id,
        Err(e) => {
            let _ = tokio::fs::remove_file(crate::import::upload_dir(&st.cfg.data_dir).join(&file)).await;
            return Err(failed(e));
        }
    };
    let b = jobs::get(st, &id).await?.ok_or_else(|| ApiError::not_found("Import"))?;
    ok(json!({ "import": jobs::batch_json(&b) }))
}

pub async fn online(c: &Ctx) -> Result<Reply, ApiError> {
    let source = c.p.req("source")?;
    if !["spotify", "lastfm", "deezer"].contains(&source) {
        return Err(ApiError::new(10, "source is spotify, lastfm or deezer"));
    }
    // Spotify is the server's own Spotify login: only for the one it syncs for, or an admin
    if source == "spotify" && !c.user.is_admin && crate::listenbrainz::owner(&c.st).await.as_deref() != Some(c.user.id.as_str()) {
        return Err(ApiError::new(50, "Spotify here is someone else's account: only an admin can import from it"));
    }
    let input = json!({ "online": source, "user": c.p.get("account").unwrap_or("") });
    jobs::room_for_another(&c.st, &c.user.id).await.map_err(failed)?;
    let id = jobs::create(&c.st, &c.user.id, input).await.map_err(failed)?;
    let b = jobs::get(&c.st, &id).await?.ok_or_else(|| ApiError::not_found("Import"))?;
    ok(json!({ "import": jobs::batch_json(&b) }))
}

/// askMissing: a number, or "all".
fn ask_missing(c: &Ctx) -> usize {
    match c.p.get("askMissing") {
        Some(a) if a.eq_ignore_ascii_case("all") => MAX_ASK,
        _ => c.p.int("askMissing").unwrap_or(0).clamp(0, MAX_ASK as i64) as usize,
    }
}

pub async fn link(c: &Ctx) -> Result<Reply, ApiError> {
    // said at once when it's no link this server reads (a share link is followed once the import runs)
    let url = match link::parse(c.p.req("url")?).map_err(|e| ApiError::new(10, format!("{e:#}")))? {
        Pasted::Link(l) => {
            l.service.ready(&c.st).map_err(|why| ApiError::new(0, why))?;
            l.url
        }
        Pasted::Short(u) => u,
    };
    let input = json!({ "link": url, "login": jobs::spotify_login_for(&c.st, &c.user.id).await });
    let id = if c.p.bool("start").unwrap_or(false) {
        let mut opts = Options::only("playlists,albums");
        opts.ask_missing = ask_missing(c);
        opts.keep_synced = c.p.bool("keepSynced");
        jobs::launch(&c.st, &c.user.id, input, opts).await.map_err(failed)?
    } else {
        jobs::room_for_another(&c.st, &c.user.id).await.map_err(failed)?;
        jobs::create(&c.st, &c.user.id, input).await.map_err(failed)?
    };
    let b = jobs::get(&c.st, &id).await?.ok_or_else(|| ApiError::not_found("Import"))?;
    ok(json!({ "import": jobs::batch_json(&b) }))
}

async fn my_source(c: &Ctx) -> Result<jobs::SourceRow, ApiError> {
    match jobs::source(&c.st, c.p.req("id")?).await.map_err(failed)? {
        Some(s) if s.user_id == c.user.id => Ok(s),
        _ => Err(ApiError::not_found("Linked playlist")),
    }
}

pub async fn linked(c: &Ctx) -> Result<Reply, ApiError> {
    let mut all = jobs::sources(&c.st, Some(&c.user.id)).await.map_err(failed)?;
    if let Some(id) = c.p.get("id") {
        all.retain(|s| s.playlist_id == id);
    }
    let services: Vec<_> = Service::ALL
        .into_iter()
        .map(|s| json!({ "id": s.id(), "name": s.name(), "ready": s.ready(&c.st).is_ok(), "note": s.ready(&c.st).err().unwrap_or("") }))
        .collect();
    ok(json!({ "linkedPlaylists": {
        "playlist": all.iter().map(jobs::source_json).collect::<Vec<_>>(),
        "service": services,
        // songs you don't have can be asked for here
        "canAsk": c.st.cfg.catalog && !c.st.cfg.read_only,
        "syncHours": c.st.cfg.link_sync_hours,
    } }))
}

pub async fn update_linked(c: &Ctx) -> Result<Reply, ApiError> {
    let s = my_source(c).await?;
    if let Some(keep) = c.p.bool("keepSynced") {
        jobs::keep_synced(&c.st, &s.playlist_id, keep).await.map_err(failed)?;
    }
    let mut out = json!({});
    if c.p.bool("sync").unwrap_or(false) {
        let id = jobs::update_source(&c.st, &s.playlist_id).await.map_err(failed)?;
        let b = jobs::get(&c.st, &id).await?.ok_or_else(|| ApiError::not_found("Import"))?;
        out["import"] = jobs::batch_json(&b);
    }
    let s = jobs::source(&c.st, &s.playlist_id).await.map_err(failed)?.ok_or_else(|| ApiError::not_found("Linked playlist"))?;
    out["linkedPlaylist"] = jobs::source_json(&s);
    ok(out)
}

pub async fn unlink(c: &Ctx) -> Result<Reply, ApiError> {
    let s = my_source(c).await?;
    jobs::unlink(&c.st, &s.playlist_id).await.map_err(failed)?;
    ok(json!({}))
}

pub async fn list(c: &Ctx) -> Result<Reply, ApiError> {
    let all = jobs::list(&c.st, Some(&c.user.id)).await.map_err(failed)?;
    ok(json!({ "imports": { "import": all } }))
}

pub async fn get(c: &Ctx) -> Result<Reply, ApiError> {
    let b = mine(c).await?;
    ok(json!({ "import": jobs::batch_json(&b) }))
}

pub async fn start(c: &Ctx) -> Result<Reply, ApiError> {
    let b = mine(c).await?;
    let mut opts = c.p.get("kinds").map(Options::only).unwrap_or_default();
    opts.ask_missing = ask_missing(c);
    opts.keep_synced = c.p.bool("keepSynced");
    jobs::start(&c.st, &b.id, opts).await.map_err(failed)?;
    get(c).await
}

pub async fn undo(c: &Ctx) -> Result<Reply, ApiError> {
    let b = mine(c).await?;
    jobs::undo(&c.st, &b.id).await.map_err(failed)?;
    get(c).await
}

pub async fn delete(c: &Ctx) -> Result<Reply, ApiError> {
    let b = mine(c).await?;
    jobs::discard(&c.st, &b.id).await.map_err(failed)?;
    ok(json!({}))
}
