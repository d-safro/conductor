//! Imports as batches: read and match in the background (a preview: what was found, the match rate, what would
//! change), then, when started, applied with progress; undone later if wanted. The same calls serve the admin page,
//! Encore (`encore.import`) and the CLI.
//!
//! An uploaded export is kept in `<data_dir>/imports` only until it's imported (or a day at most), then deleted.

use std::{path::PathBuf, sync::Arc};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use tracing::{info, warn};

use super::{
    Parsed,
    apply::{self, Options, Plan},
};
use crate::{
    api::AppState,
    db::{self, now},
};

/// One import runs at a time (they write a lot).
static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
const KEEP_UPLOADS_SECS: u64 = 24 * 3600;

fn upload_path(st: &AppState, name: &str) -> Option<PathBuf> {
    let ok = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_') && !name.starts_with('.');
    ok.then(|| super::upload_dir(&st.cfg.data_dir).join(name))
}

/// Keep an upload until it's imported: its file name in the imports folder. `hint`: the name it was sent with
/// (only its extension is kept, so the format can be told).
pub async fn save_upload(st: &AppState, hint: &str, body: &[u8]) -> Result<String> {
    let ext: String = hint.rsplit_once('.').map(|(_, e)| e.to_lowercase()).filter(|e| e.len() <= 5 && e.chars().all(|c| c.is_ascii_alphanumeric())).unwrap_or_else(|| "zip".into());
    let name = format!("{}.{ext}", db::random_id());
    let dir = super::upload_dir(&st.cfg.data_dir);
    tokio::fs::create_dir_all(&dir).await?;
    tokio::fs::write(dir.join(&name), body).await.context("saving the upload")?;
    Ok(name)
}

/// The largest export taken (a Google Takeout can be big).
pub const MAX_UPLOAD: u64 = 2 << 30;

/// Like `save_upload`, written as it arrives.
pub async fn save_upload_stream(st: &AppState, hint: &str, body: axum::body::Body) -> Result<String> {
    use futures_util::StreamExt;
    use tokio::io::AsyncWriteExt;
    let name = save_upload(st, hint, b"").await?;
    let path = super::upload_dir(&st.cfg.data_dir).join(&name);
    let res = async {
        let mut f = tokio::fs::File::create(&path).await?;
        let mut total = 0u64;
        let mut s = body.into_data_stream();
        while let Some(chunk) = s.next().await {
            let c = chunk.context("receiving the upload")?;
            total += c.len() as u64;
            if total > MAX_UPLOAD {
                bail!("that file is bigger than 2 GB");
            }
            f.write_all(&c).await?;
        }
        f.flush().await?;
        if total == 0 {
            bail!("the upload was empty");
        }
        anyhow::Ok(())
    }
    .await;
    if let Err(e) = res {
        let _ = tokio::fs::remove_file(&path).await;
        return Err(e);
    }
    Ok(name)
}

/// A file `save_upload` made: a random id and an extension.
fn is_upload_name(name: &str) -> bool {
    name.split_once('.').is_some_and(|(id, ext)| {
        id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()) && (1..=5).contains(&ext.len()) && ext.bytes().all(|b| b.is_ascii_alphanumeric())
    })
}

/// Uploads left behind (never imported) go after a day. Only uploads: the folder also holds what `import --to`
/// sent to another server (sent-*.json), which has to stay for running it again and for undo.
pub async fn tidy_uploads(st: &AppState) {
    let dir = super::upload_dir(&st.cfg.data_dir);
    let Ok(mut rd) = tokio::fs::read_dir(&dir).await else { return };
    while let Ok(Some(e)) = rd.next_entry().await {
        if !is_upload_name(&e.file_name().to_string_lossy()) {
            continue;
        }
        let old = e.metadata().await.ok().and_then(|m| m.modified().ok()).and_then(|t| t.elapsed().ok()).is_some_and(|a| a.as_secs() > KEEP_UPLOADS_SECS);
        if old {
            let _ = tokio::fs::remove_file(e.path()).await;
        }
    }
}

/// May this user's imports read through the Spotify account the server is signed in to? It's one person's
/// account (it also sees their private playlists): theirs, and an admin's.
pub async fn spotify_login_for(st: &AppState, user: &str) -> bool {
    let admin: Option<bool> = sqlx::query_scalar("SELECT is_admin FROM user WHERE id = ?").bind(user).fetch_optional(&st.db).await.ok().flatten();
    admin == Some(true) || crate::listenbrainz::owner(st).await.as_deref() == Some(user)
}

/// What an input names: {"file": …}, {"online": "spotify" | "lastfm" | "deezer", "user": …} or
/// {"link": a playlist's or album's address, "login": the server's Spotify sign-in may read it}.
pub async fn read(st: &AppState, input: &Value) -> Result<Parsed> {
    if let Some(link) = input["link"].as_str() {
        return super::link::read(st, link, input["login"].as_bool().unwrap_or(false)).await;
    }
    if let Some(name) = input["file"].as_str() {
        let path = upload_path(st, name).context("bad file name")?;
        let sent = input["name"].as_str().map(String::from);
        return tokio::task::spawn_blocking(move || super::parse_upload(&path, sent.as_deref())).await?;
    }
    if let Some(path) = input["path"].as_str() {
        let path = PathBuf::from(path);
        return tokio::task::spawn_blocking(move || super::parse_path(&path)).await?;
    }
    let user = input["user"].as_str().unwrap_or("");
    match input["online"].as_str() {
        Some("spotify") => super::online::spotify(st).await,
        Some("lastfm") => super::online::lastfm(st, user).await,
        Some("deezer") => super::online::deezer(st, user).await,
        _ => bail!("nothing to import"),
    }
}

/// Match to Conductor's library, with ISRCs from Spotify for Spotify songs the names didn't match.
pub async fn plan(st: &AppState, p: &Parsed, opts: &Options) -> Result<Plan> {
    let lib = apply::conductor_library(&st.db).await?;
    let none = std::collections::HashMap::new();
    let first = apply::plan(p, &lib, opts, &none);
    if first.missing.is_empty() {
        return Ok(first);
    }
    let unmatched: Vec<&super::Song> = first.missing.iter().map(|m| &m.song).filter(|s| s.spotify.is_some() && s.isrc.is_none()).collect();
    let isrcs = if unmatched.is_empty() { none } else { super::online::spotify_isrcs(st, &unmatched).await };
    let arrived = arrived(st, &first).await?;
    if isrcs.is_empty() && arrived.is_empty() {
        return Ok(first);
    }
    Ok(apply::plan_with(p, &lib, opts, &isrcs, &arrived))
}

/// Songs the plan misses that an earlier import asked for and that have arrived since: `Song::key` → the song.
async fn arrived(st: &AppState, plan: &Plan) -> Result<std::collections::HashMap<String, String>> {
    let here: std::collections::HashMap<String, String> = sqlx::query_as::<_, (String, String)>(
        "SELECT r.key, r.local_id FROM request r JOIN track t ON t.id = r.local_id WHERE t.missing_since IS NULL",
    )
    .fetch_all(&st.db)
    .await?
    .into_iter()
    .collect();
    if here.is_empty() {
        return Ok(Default::default());
    }
    let asked: std::collections::HashMap<String, String> =
        sqlx::query_as::<_, (String, String)>("SELECT song_key, request_key FROM import_song").fetch_all(&st.db).await?.into_iter().collect();
    let mut out = std::collections::HashMap::new();
    for m in &plan.missing {
        let key = m.song.key();
        let request = m.song.deezer.map(|d| format!("dz-t-{d}")).or_else(|| asked.get(&key).cloned());
        if let Some(local) = request.and_then(|r| here.get(&r)) {
            out.insert(key, local.clone());
        }
    }
    Ok(out)
}

async fn set(st: &AppState, id: &str, status: &str, report: Option<&Value>, error: Option<&str>) {
    let _ = sqlx::query(
        "UPDATE import_batch SET status = ?, report_json = COALESCE(?, report_json), error = ?,
            done_at = CASE WHEN ? IN ('done', 'failed', 'undone') THEN ? ELSE done_at END WHERE id = ?",
    )
    .bind(status)
    .bind(report.map(Value::to_string))
    .bind(error)
    .bind(status)
    .bind(now())
    .bind(id)
    .execute(&st.db)
    .await;
}

async fn drop_upload(st: &AppState, input: &Value) {
    if let Some(p) = input["file"].as_str().and_then(|n| upload_path(st, n)) {
        let _ = tokio::fs::remove_file(p).await;
    }
}

/// A new import for `user`: read and matched in the background; its preview is in the batch's report.
/// Imports a user can have waiting (being read, or read and not started yet): each can hold an upload of up to 2 GB
/// until it's started or discarded.
pub const MAX_WAITING: i64 = 5;

/// Refused when the user already has `MAX_WAITING` imports waiting.
pub async fn room_for_another(st: &AppState, user: &str) -> Result<()> {
    room_besides(st, user, 0).await
}

/// Like `room_for_another`, with `others` more on their way (uploads still arriving).
pub async fn room_besides(st: &AppState, user: &str, others: i64) -> Result<()> {
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM import_batch WHERE user_id = ? AND status IN ('reading', 'preview')")
        .bind(user)
        .fetch_one(&st.db)
        .await?;
    let n = n + others;
    if n >= MAX_WAITING {
        bail!("{n} imports are waiting already: start or discard some first");
    }
    Ok(())
}

pub async fn create(st: &Arc<AppState>, user: &str, input: Value) -> Result<String> {
    tidy_uploads(st).await;
    let id = db::random_id()[..16].to_string();
    sqlx::query("INSERT INTO import_batch (id, user_id, input_json, status, created_at) VALUES (?, ?, ?, 'reading', ?)")
        .bind(&id)
        .bind(user)
        .bind(input.to_string())
        .bind(now())
        .execute(&st.db)
        .await?;
    let (st, id2, user) = (st.clone(), id.clone(), user.to_string());
    tokio::spawn(async move {
        let res = async {
            let p = read(&st, &input).await?;
            let plan = plan(&st, &p, &Options::default()).await?;
            let changes = apply::preview(&st.db, &user, &plan).await?;
            let note = apply::podcast_note(&st.db, &user, &plan).await?;
            let mut report = plan.report;
            report.notes.extend(note);
            report.changes = Some(changes);
            anyhow::Ok((plan.source, report))
        }
        .await;
        match res {
            Ok((source, report)) => {
                let _ = sqlx::query("UPDATE import_batch SET source = ? WHERE id = ?").bind(&source).bind(&id2).execute(&st.db).await;
                set(&st, &id2, "preview", Some(&serde_json::to_value(&report).unwrap_or_default()), None).await;
            }
            Err(e) => {
                warn!(batch = %id2, "import couldn't be read: {e:#}");
                drop_upload(&st, &input).await;
                set(&st, &id2, "failed", None, Some(&format!("{e:#}"))).await;
            }
        }
    });
    Ok(id)
}

/// Import a previewed batch (in the background) with these options.
pub async fn start(st: &Arc<AppState>, id: &str, opts: Options) -> Result<()> {
    let row: Option<(String, String, String)> =
        sqlx::query_as("SELECT user_id, input_json, status FROM import_batch WHERE id = ?").bind(id).fetch_optional(&st.db).await?;
    let Some((user, input, status)) = row else { bail!("no such import") };
    if status != "preview" {
        bail!("this import is {status}");
    }
    // only once, even when started twice at the same moment
    let r = sqlx::query("UPDATE import_batch SET status = 'running', progress = 0, options_json = ? WHERE id = ? AND status = 'preview'")
        .bind(serde_json::to_string(&opts)?)
        .bind(id)
        .execute(&st.db)
        .await?;
    if r.rows_affected() == 0 {
        bail!("this import has started already");
    }
    let input: Value = serde_json::from_str(&input).unwrap_or_default();
    let (st, id) = (st.clone(), id.to_string());
    tokio::spawn(async move {
        let res = run(&st, &id, &user, &input, &opts).await;
        drop_upload(&st, &input).await;
        if let Err(e) = res {
            warn!(batch = %id, "import failed: {e:#}");
            set(&st, &id, "failed", None, Some(&format!("{e:#}"))).await;
        }
    });
    Ok(())
}

/// A new import that starts at once, without waiting at its preview (a link pasted with "just bring it in", a
/// linked playlist's update): its id. It runs in the background.
pub async fn launch(st: &Arc<AppState>, user: &str, input: Value, opts: Options) -> Result<String> {
    let id = db::random_id()[..16].to_string();
    sqlx::query("INSERT INTO import_batch (id, user_id, input_json, options_json, status, created_at) VALUES (?, ?, ?, ?, 'running', ?)")
        .bind(&id)
        .bind(user)
        .bind(input.to_string())
        .bind(serde_json::to_string(&opts)?)
        .bind(now())
        .execute(&st.db)
        .await?;
    let (st, id2, user) = (st.clone(), id.clone(), user.to_string());
    tokio::spawn(async move {
        let _ = finish(&st, &id2, &user, &input, &opts).await;
    });
    Ok(id)
}

/// `run`, and what a linked playlist's update leaves behind: why it failed, on the playlist; only its latest
/// update by itself, in the list of imports.
async fn finish(st: &AppState, id: &str, user: &str, input: &Value, opts: &Options) -> Result<Value> {
    let res = run(st, id, user, input, opts).await;
    let playlist = input["playlist"].as_str();
    match &res {
        Ok(_) if opts.auto => {
            let _ = sqlx::query(
                "DELETE FROM import_batch WHERE user_id = ? AND id != ? AND status IN ('done', 'failed')
                   AND json_extract(input_json, '$.auto') = 1 AND json_extract(input_json, '$.playlist') = ?",
            )
            .bind(user)
            .bind(id)
            .bind(playlist)
            .execute(&st.db)
            .await;
        }
        Ok(_) => {}
        Err(e) => {
            warn!(batch = %id, "import failed: {e:#}");
            set(st, id, "failed", None, Some(&format!("{e:#}"))).await;
            if let Some(pid) = playlist {
                let _ = sqlx::query("UPDATE playlist_source SET error = ?, synced_at = ? WHERE playlist_id = ?")
                    .bind(format!("{e:#}"))
                    .bind(now())
                    .bind(pid)
                    .execute(&st.db)
                    .await;
            }
        }
    }
    res
}

/// Read, match and apply now (the CLI, and `start`'s background work).
pub async fn run(st: &AppState, id: &str, user: &str, input: &Value, opts: &Options) -> Result<Value> {
    let _one = ONE.lock().await;
    let p = read(st, input).await?;
    let plan = plan(st, &p, opts).await?;
    let changes = apply::apply(st, id, user, &plan, opts).await?;
    let note = apply::podcast_note(&st.db, user, &plan).await?;
    let mut report = plan.report;
    report.notes.extend(note);
    info!(batch = %id, plays = changes.plays, hearts = changes.hearts, playlists = changes.playlists_new + changes.playlists_updated, "import done");
    report.changes = Some(changes);
    let report = serde_json::to_value(&report)?;
    sqlx::query("UPDATE import_batch SET source = ? WHERE id = ?").bind(&plan.source).bind(id).execute(&st.db).await?;
    set(st, id, "done", Some(&report), None).await;
    Ok(report)
}

/// Imports that were reading or running when Conductor stopped: failed (what they changed can be undone).
pub async fn recover(st: &AppState) {
    let r = sqlx::query(
        "UPDATE import_batch SET status = 'failed', error = 'stopped part way (Conductor was stopped); undo it to take back what it changed'
         WHERE status IN ('reading', 'running')",
    )
    .execute(&st.db)
    .await;
    if let Ok(r) = r
        && r.rows_affected() > 0
    {
        warn!(imports = r.rows_affected(), "imports stopped part way when Conductor stopped: marked failed");
    }
}

/// Take back what an import changed: a finished one, or one that failed part way (what it got to is undone).
pub async fn undo(st: &AppState, id: &str) -> Result<()> {
    let status: Option<String> = sqlx::query_scalar("SELECT status FROM import_batch WHERE id = ?").bind(id).fetch_optional(&st.db).await?;
    match status.as_deref() {
        Some("done") | Some("failed") => {
            let _one = ONE.lock().await;
            apply::undo(st, id).await
        }
        Some(s) => bail!("this import is {s}: only a finished one can be undone"),
        None => bail!("no such import"),
    }
}

/// Forget a preview (or a failed import); its upload goes.
pub async fn discard(st: &AppState, id: &str) -> Result<()> {
    let row: Option<(String, String)> = sqlx::query_as("SELECT input_json, status FROM import_batch WHERE id = ?").bind(id).fetch_optional(&st.db).await?;
    let Some((input, status)) = row else { bail!("no such import") };
    if !["preview", "failed", "reading"].contains(&status.as_str()) {
        bail!("this import is {status}: undo it instead");
    }
    if status == "failed" {
        // it may have failed part way: what it changed goes too, not left behind with nothing to undo it by
        let _one = ONE.lock().await;
        apply::undo(st, id).await?;
    }
    drop_upload(st, &serde_json::from_str(&input).unwrap_or_default()).await;
    sqlx::query("DELETE FROM import_batch WHERE id = ?").bind(id).execute(&st.db).await?;
    Ok(())
}

pub fn batch_json(r: &BatchRow) -> Value {
    let input: Value = serde_json::from_str(&r.input_json).unwrap_or_default();
    json!({
        "id": r.id, "userId": r.user_id, "source": r.source, "status": r.status, "progress": r.progress,
        "created": r.created_at, "done": r.done_at, "error": r.error,
        "from": input["online"].as_str().unwrap_or(if input["file"].is_string() || input["path"].is_string() {
            "file"
        } else if input["link"].is_string() {
            "link"
        } else {
            ""
        }),
        "link": input["link"], "auto": input["auto"].as_bool().unwrap_or(false),
        "report": serde_json::from_str::<Value>(&r.report_json).unwrap_or_default(),
        "options": serde_json::from_str::<Value>(&r.options_json).unwrap_or_default(),
    })
}

#[derive(sqlx::FromRow)]
pub struct BatchRow {
    pub id: String,
    pub user_id: String,
    pub source: String,
    pub input_json: String,
    pub options_json: String,
    pub status: String,
    pub progress: f64,
    pub report_json: String,
    pub error: Option<String>,
    pub created_at: i64,
    pub done_at: Option<i64>,
}

pub async fn get(st: &AppState, id: &str) -> Result<Option<BatchRow>> {
    Ok(sqlx::query_as("SELECT * FROM import_batch WHERE id = ?").bind(id).fetch_optional(&st.db).await?)
}

/// Imports, newest first (one user's, or everyone's).
pub async fn list(st: &AppState, user: Option<&str>) -> Result<Vec<Value>> {
    let rows: Vec<BatchRow> = match user {
        Some(u) => sqlx::query_as("SELECT * FROM import_batch WHERE user_id = ? ORDER BY created_at DESC LIMIT 100").bind(u).fetch_all(&st.db).await?,
        None => sqlx::query_as("SELECT * FROM import_batch ORDER BY created_at DESC LIMIT 100").fetch_all(&st.db).await?,
    };
    Ok(rows.iter().map(|r| {
        let mut v = batch_json(r);
        // the list leaves out the long parts of the report
        if let Some(rep) = v["report"].as_object_mut() {
            rep.remove("missing");
            rep.remove("albumsMissing");
            rep.remove("artistsMissing");
        }
        v
    }).collect())
}

// ───────────── linked playlists: where they came from, updating them, keeping them up to date ─────────────

#[derive(sqlx::FromRow)]
pub struct SourceRow {
    pub playlist_id: String,
    pub user_id: String,
    pub url: String,
    pub service: String,
    pub title: String,
    pub songs: i64,
    pub ask: bool,
    pub keep_synced: bool,
    pub synced_at: i64,
    pub error: Option<String>,
    /// the playlist's name here
    pub name: String,
    /// songs in it now
    pub here: i64,
    /// songs asked for into it that are still being looked for / that couldn't be found
    pub waiting: i64,
    pub not_found: i64,
    /// being updated right now
    pub syncing: i64,
}

const SOURCE_COLUMNS: &str = "s.playlist_id, s.user_id, s.url, s.service, s.title, s.songs, s.ask, s.keep_synced, s.synced_at, s.error, p.name,
    (SELECT COUNT(*) FROM playlist_entry e WHERE e.playlist_id = s.playlist_id) AS here,
    (SELECT COUNT(*) FROM request_want w JOIN request r ON r.key = w.key WHERE w.playlist_id = s.playlist_id AND r.local_id IS NULL AND r.status != 'notfound') AS waiting,
    (SELECT COUNT(*) FROM request_want w JOIN request r ON r.key = w.key WHERE w.playlist_id = s.playlist_id AND r.local_id IS NULL AND r.status = 'notfound') AS not_found,
    (SELECT COUNT(*) FROM import_batch b WHERE b.user_id = s.user_id AND b.status IN ('reading', 'running') AND json_extract(b.input_json, '$.playlist') = s.playlist_id) AS syncing";

pub fn source_json(r: &SourceRow) -> Value {
    let service = super::link::Service::ALL.into_iter().find(|s| s.id() == r.service);
    json!({
        "playlistId": r.playlist_id, "name": r.name, "service": r.service, "serviceName": service.map(|s| s.name()).unwrap_or(&r.service),
        "url": r.url, "title": r.title, "songs": r.songs, "have": r.here, "waiting": r.waiting, "notFound": r.not_found,
        "askMissing": r.ask, "keepSynced": r.keep_synced, "synced": r.synced_at * 1000, "syncing": r.syncing > 0, "error": r.error,
    })
}

/// A user's linked playlists (newest update first), or everyone's.
pub async fn sources(st: &AppState, user: Option<&str>) -> Result<Vec<SourceRow>> {
    let sql = format!(
        "SELECT {SOURCE_COLUMNS} FROM playlist_source s JOIN playlist p ON p.id = s.playlist_id WHERE (?1 IS NULL OR s.user_id = ?1) ORDER BY s.synced_at DESC LIMIT 500"
    );
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql)).bind(user).fetch_all(&st.db).await?)
}

/// Where this playlist came from, if it was read from a link.
pub async fn source(st: &AppState, playlist: &str) -> Result<Option<SourceRow>> {
    let sql = format!("SELECT {SOURCE_COLUMNS} FROM playlist_source s JOIN playlist p ON p.id = s.playlist_id WHERE s.playlist_id = ?");
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql)).bind(playlist).fetch_optional(&st.db).await?)
}

/// Keep a linked playlist up to date, or stop.
pub async fn keep_synced(st: &AppState, playlist: &str, keep: bool) -> Result<()> {
    sqlx::query("UPDATE playlist_source SET keep_synced = ? WHERE playlist_id = ?").bind(keep).bind(playlist).execute(&st.db).await?;
    Ok(())
}

/// Forget where a playlist came from: it stays as it is, and the link would make a new one.
pub async fn unlink(st: &AppState, playlist: &str) -> Result<()> {
    sqlx::query("DELETE FROM playlist_source WHERE playlist_id = ?").bind(playlist).execute(&st.db).await?;
    Ok(())
}

fn update_of(r: &SourceRow, login: bool, auto: bool) -> (Value, Options) {
    let mut opts = Options::only("playlists");
    opts.ask_missing = if r.ask { apply::MAX_ASK } else { 0 };
    opts.auto = auto;
    (json!({ "link": r.url, "login": login, "playlist": r.playlist_id, "auto": auto }), opts)
}

/// Read a linked playlist again and update it, in the background: the import doing it (the one already at it,
/// when there is one).
pub async fn update_source(st: &Arc<AppState>, playlist: &str) -> Result<String> {
    let r = source(st, playlist).await?.context("that playlist wasn't brought in from a link")?;
    let running: Option<String> = sqlx::query_scalar(
        "SELECT id FROM import_batch WHERE user_id = ? AND status IN ('reading', 'running') AND json_extract(input_json, '$.playlist') = ? LIMIT 1",
    )
    .bind(&r.user_id)
    .bind(playlist)
    .fetch_optional(&st.db)
    .await?;
    if let Some(id) = running {
        return Ok(id);
    }
    let (input, opts) = update_of(&r, spotify_login_for(st, &r.user_id).await, false);
    launch(st, &r.user_id, input, opts).await
}

/// Update the linked playlists set to stay up to date that are due. Returns how many were updated.
pub async fn update_due(st: &AppState) -> Result<usize> {
    let hours = st.cfg.link_sync_hours as i64;
    if hours == 0 {
        return Ok(0);
    }
    let due: Vec<String> = sqlx::query_scalar("SELECT playlist_id FROM playlist_source WHERE keep_synced = 1 AND synced_at < ? ORDER BY synced_at LIMIT 50")
        .bind(now() - hours * 3600)
        .fetch_all(&st.db)
        .await?;
    let mut n = 0;
    for pid in due {
        let Some(r) = source(st, &pid).await? else { continue };
        if r.syncing > 0 {
            continue;
        }
        let (input, opts) = update_of(&r, spotify_login_for(st, &r.user_id).await, true);
        let id = db::random_id()[..16].to_string();
        sqlx::query("INSERT INTO import_batch (id, user_id, input_json, options_json, status, created_at) VALUES (?, ?, ?, ?, 'running', ?)")
            .bind(&id)
            .bind(&r.user_id)
            .bind(input.to_string())
            .bind(serde_json::to_string(&opts)?)
            .bind(now())
            .execute(&st.db)
            .await?;
        if finish(st, &id, &r.user_id, &input, &opts).await.is_ok() {
            n += 1;
        }
        tokio::time::sleep(std::time::Duration::from_secs(if st.cfg.slskd_fast_test { 0 } else { 5 })).await; // not all at once
    }
    Ok(n)
}

/// Keeps linked playlists up to date: looks every quarter of an hour for the ones that are due.
pub async fn worker(st: Arc<AppState>) {
    tokio::time::sleep(std::time::Duration::from_secs(if st.cfg.slskd_fast_test { 0 } else { 240 })).await;
    loop {
        match update_due(&st).await {
            Ok(0) => {}
            Ok(n) => info!(playlists = n, "linked playlists updated"),
            Err(e) => warn!("updating linked playlists: {e:#}"),
        }
        tokio::time::sleep(std::time::Duration::from_secs(if st.cfg.slskd_fast_test { 2 } else { 900 })).await;
    }
}
