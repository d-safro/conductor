//! The admin page at /admin (admins only): status, scan, downloads (retry / cancel), picking a Soulseek file by
//! hand for songs the automatic search couldn't get (or a song that's here already, or a file sent), fixing
//! songs' details, Lidarr albums, users.
//! Sign-in sets an HttpOnly, SameSite=Strict cookie (kept in memory for 12 hours); every change also needs the
//! `X-Conductor: 1` header, which other sites can't send.

#![allow(clippy::result_large_err)] // handlers return axum Responses as errors

use std::sync::atomic::Ordering;

use axum::{
    Json, Router,
    extract::{ConnectInfo, DefaultBodyLimit, Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::{delete, get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    api::Shared,
    auth::{self, User},
    catalog::requests,
    db::{self, now},
    library, tags,
};

const PAGE: &str = include_str!("../web/admin/index.html");
const COOKIE: &str = "conductor_admin";
const HOURS: i64 = 12;

/// Podium itself: only its own script, never inside another site's frame, never cached.
async fn page() -> Response {
    static C: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| crate::page::csp(PAGE, crate::page::ADMIN_POLICY));
    ([(header::CONTENT_SECURITY_POLICY, C.as_str()), (header::X_FRAME_OPTIONS, "DENY"), (header::CACHE_CONTROL, "no-store")], Html(PAGE))
        .into_response()
}

/// Whether this request came over HTTPS: its own, or (from a proxy on this computer, as Prelude's Caddy, a Cloudflare
/// Tunnel or Tailscale serve are, or one in `trusted_proxies`) what the proxy says it was.
fn https(cfg: &crate::config::Config, h: &HeaderMap, peer: std::net::SocketAddr) -> bool {
    cfg.is_proxy(peer.ip())
        && (h.get("x-forwarded-proto").and_then(|v| v.to_str().ok()).is_some_and(|p| p.eq_ignore_ascii_case("https"))
            || h.get("forwarded").and_then(|v| v.to_str().ok()).is_some_and(|f| f.to_ascii_lowercase().contains("proto=https")))
}

pub fn routes() -> Router<Shared> {
    Router::new()
        .route("/admin", get(page))
        .route("/admin/", get(page))
        .route("/admin/api/login", post(login).layer(DefaultBodyLimit::max(auth::LOGIN_BODY)))
        .route("/admin/api/logout", post(logout))
        .route("/admin/api/settings", get(settings).post(set_setting))
        .route("/admin/api/status", get(status))
        .route("/admin/api/scan", post(scan))
        .route("/admin/api/libraries/{id}/gone", post(songs_gone))
        .route("/admin/api/requests", get(requests))
        .route("/admin/api/requests/{key}/retry", post(retry))
        .route("/admin/api/requests/{key}", delete(cancel))
        .route("/admin/api/pick", get(pick_list))
        .route("/admin/api/pick/{key}/search", post(pick_search))
        .route("/admin/api/pick/{key}/skip", post(pick_skip))
        .route("/admin/api/pick/{key}", post(pick_file))
        .route("/admin/api/pick/{key}/match", post(pick_match))
        .route("/admin/api/pick/{key}/upload", post(pick_upload))
        .route("/admin/api/songs", get(song_search))
        .route("/admin/api/tags", get(tag_problems))
        .route("/admin/api/tags/{id}", get(tag_song).post(tag_set))
        .route("/admin/api/tags/undo", post(tag_undo_change))
        .route("/admin/api/tags/{id}/suggest", get(tag_suggest))
        .route("/admin/api/tags/{id}/undo", post(tag_undo))
        .route("/admin/api/tags/{id}/ignore", post(tag_ignore))
        .route("/admin/api/import", get(import_list))
        .route("/admin/api/import/upload", post(import_upload))
        .route("/admin/api/import/online", post(import_online))
        .route("/admin/api/import/{id}", get(import_get).delete(import_discard))
        .route("/admin/api/import/{id}/start", post(import_start))
        .route("/admin/api/import/{id}/undo", post(import_undo))
        .route("/admin/api/lidarr", get(lidarr))
        .route("/admin/api/lidarr/{id}/retry", post(lidarr_retry))
        .route("/admin/api/users", get(users).post(add_user))
        .route("/admin/api/users/{name}/password", post(set_password))
        .route("/admin/api/users/{name}/library", post(set_library))
        .route("/admin/api/users/{name}/avatar", get(user_avatar).delete(remove_avatar))
        .route("/admin/api/personal", get(personal))
        .route("/admin/api/personal/share", post(personal_share))
        .route("/admin/api/personal/delete", post(personal_delete))
        .route("/admin/api/users/{name}/apikey", post(new_api_key))
        .route("/admin/api/users/{name}/apikeys", get(api_keys))
        .route("/admin/api/users/{name}/apikeys/{id}", delete(delete_api_key))
}

fn err(code: StatusCode, msg: &str) -> Response {
    (code, Json(json!({ "error": msg }))).into_response()
}

fn cookie_of(h: &HeaderMap) -> Option<String> {
    h.get_all(header::COOKIE).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(';')).find_map(|kv| {
        let (k, v) = kv.trim().split_once('=')?;
        (k == COOKIE).then(|| v.to_string())
    })
}

/// The signed-in admin. Changes (`write`) also need the X-Conductor header.
async fn admin(st: &Shared, h: &HeaderMap, write: bool) -> Result<User, Response> {
    if write && h.get("x-conductor").and_then(|v| v.to_str().ok()) != Some("1") {
        return Err(err(StatusCode::FORBIDDEN, "missing X-Conductor header"));
    }
    let tok = cookie_of(h).ok_or_else(|| err(StatusCode::UNAUTHORIZED, "sign in"))?;
    let (uid, enc) = {
        let t = st.native_tokens.lock().await;
        t.get(&format!("admin:{tok}")).filter(|s| s.expires > now()).map(|s| (s.user_id.clone(), s.password_enc.clone()))
    }
    .ok_or_else(|| err(StatusCode::UNAUTHORIZED, "sign in"))?;
    let u: Option<User> = sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT {} FROM user WHERE id = ?", crate::auth::USER_COLS)))
        .bind(uid)
        .fetch_optional(&st.db)
        .await
        .ok()
        .flatten();
    match u {
        Some(u) if u.password_enc != enc => Err(err(StatusCode::UNAUTHORIZED, "sign in")), // changed since
        Some(u) if u.is_admin => Ok(u),
        _ => Err(err(StatusCode::FORBIDDEN, "admins only")),
    }
}

macro_rules! need_admin {
    ($st:expr, $h:expr, $w:expr) => {
        match admin(&$st, &$h, $w).await {
            Ok(u) => u,
            Err(r) => return r,
        }
    };
}

#[derive(Deserialize)]
struct Login {
    username: String,
    password: String,
}

async fn login(
    State(st): State<Shared>,
    ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>,
    h: HeaderMap,
    Json(b): Json<Login>,
) -> Response {
    if h.get("x-conductor").and_then(|v| v.to_str().ok()) != Some("1") {
        return err(StatusCode::FORBIDDEN, "missing X-Conductor header");
    }
    let from = crate::jam::asker(&st.cfg, &h, peer);
    if st.login_fails.blocked("admin", &from, &b.username, auth::ADMIN_TRIES) {
        return err(StatusCode::TOO_MANY_REQUESTS, "Too many wrong passwords. Try again in a few minutes.");
    }
    let Ok(Some(u)) = auth::verify_password(&st.db, &st.secrets, &b.username, &b.password).await else {
        st.login_fails.wrong(&st.db, &st.secrets, "admin", &from, &b.username, |p| auth::constant_eq(p, &b.password)).await;
        return err(StatusCode::UNAUTHORIZED, "Wrong username or password");
    };
    st.login_fails.passed("admin", &from, &u);
    if !u.is_admin {
        return err(StatusCode::FORBIDDEN, "This page is for admins");
    }
    let tok = format!("{}{}", db::random_id(), db::random_id());
    let session = auth::Session { user_id: u.id, expires: now() + HOURS * 3600, password_enc: u.password_enc };
    st.native_tokens.lock().await.insert(format!("admin:{tok}"), session);
    // Secure when it came over HTTPS (a domain through Prelude's proxy): the browser then never sends it in the clear
    let secure = if https(&st.cfg, &h, peer) { "; Secure" } else { "" };
    let c = format!("{COOKIE}={tok}; Path=/admin; HttpOnly; SameSite=Strict; Max-Age={}{secure}", HOURS * 3600);
    let mut r = Json(json!({ "ok": true, "name": u.name })).into_response();
    r.headers_mut().insert(header::SET_COOKIE, HeaderValue::from_str(&c).unwrap());
    r
}

async fn logout(State(st): State<Shared>, h: HeaderMap) -> Response {
    if let Some(t) = cookie_of(&h) {
        st.native_tokens.lock().await.remove(&format!("admin:{t}"));
    }
    let mut r = Json(json!({ "ok": true })).into_response();
    r.headers_mut().insert(header::SET_COOKIE, HeaderValue::from_static("conductor_admin=; Path=/admin; Max-Age=0"));
    r
}

async fn count(st: &Shared, sql: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_string())).fetch_one(&st.db).await.unwrap_or(0)
}

async fn status(State(st): State<Shared>, h: HeaderMap) -> Response {
    let u = need_admin!(st, h, false);
    let libs: Vec<Value> = st
        .libs
        .iter()
        .map(|(id, l)| {
            // (most of its songs seem gone at once: they're left alone until someone says they are)
            let seem_gone = st.scan.held(*id).map(|(songs, of)| json!({ "songs": songs, "of": of }));
            json!({ "id": id, "name": l.name, "path": l.path.to_string_lossy(), "connected": library::is_online(l), "seemGone": seem_gone })
        })
        .collect();
    let by_status: Vec<(String, i64)> =
        sqlx::query_as("SELECT status, COUNT(*) FROM request GROUP BY status").fetch_all(&st.db).await.unwrap_or_default();
    let set = |o: &Option<String>| o.as_deref().is_some_and(|s| !s.is_empty());
    Json(json!({
        "you": u.name, "version": env!("CARGO_PKG_VERSION"), "libraries": libs,
        "songs": count(&st, "SELECT COUNT(*) FROM track WHERE missing_since IS NULL").await,
        "missing": count(&st, "SELECT COUNT(*) FROM track WHERE missing_since IS NOT NULL").await,
        "albums": count(&st, "SELECT COUNT(*) FROM album WHERE song_count > 0").await,
        "artists": count(&st, "SELECT COUNT(*) FROM artist WHERE album_count > 0").await,
        "playlists": count(&st, "SELECT COUNT(*) FROM playlist").await,
        "podcasts": count(&st, "SELECT COUNT(*) FROM podcast").await,
        "scanning": st.scan.scanning.load(Ordering::Relaxed),
        "levelling": crate::loudness::status(&st).await,
        "sound": crate::audio::status(&st).await,
        "lastScan": st.scan.last_scan.load(Ordering::Relaxed),
        "requests": by_status.into_iter().map(|(s, n)| (s, json!(n))).collect::<serde_json::Map<_, _>>(),
        "onTrial": count(&st, "SELECT COUNT(*) FROM request WHERE trial = 1").await,
        "lidarr": count(&st, "SELECT COUNT(*) FROM lidarr_grab WHERE status != 'done'").await,
        "vpn": crate::vpn::status(&st), "downloadsPaused": crate::vpn::paused(&st), "requireVpn": st.cfg.downloads_require_vpn,
        "sources": crate::catalog::sources::status(&st).await,
        // songs you don't have are heard before their download is over (only said where there's a way to: YouTube
        // Music at once, a Soulseek download or a torrent as it arrives)
        "instant": if st.cfg.youtube_music || st.cfg.slskd_url.is_some() || crate::catalog::torrent::set_up(&st.cfg) {
            use crate::catalog::{instant, torrent};
            let (p, soulseek, torrents) = (instant::problem(&st), instant::soulseek(&st), torrent::ready(&st));
            let problem = match p {
                Some(_) if soulseek || torrents => "",
                Some(_) if !st.cfg.youtube_music && st.cfg.instant_play && !torrent::set_up(&st.cfg) => "set slskd_incomplete to hear a Soulseek download while it arrives",
                Some(_) if !st.cfg.youtube_music && st.cfg.instant_play => "the VPN is down",
                Some(why) => why,
                None => "",
            };
            // (what's wrong with Prowlarr or qBittorrent, as last seen)
            json!({ "on": p.is_none(), "soulseek": soulseek, "torrents": torrents, "torrentProblem": torrent::problem(&st).filter(|_| torrents), "problem": problem })
        } else {
            Value::Null
        },
        "services": { "slskd": set(&st.cfg.slskd_url), "youtube music": st.cfg.youtube_music, "tidal": st.cfg.tidal_downloads, "lidarr": set(&st.cfg.lidarr_url), "torrents": crate::catalog::torrent::set_up(&st.cfg), "audiomuse": set(&st.cfg.audiomuse_url),
                      "jam": set(&st.cfg.jam_public_url), "catalog": st.cfg.catalog, "lyrics": st.cfg.lyrics_online, "covers": st.cfg.covers_fetch },
    }))
    .into_response()
}

async fn scan(State(st): State<Shared>, h: HeaderMap) -> Response {
    need_admin!(st, h, true);
    let s = st.clone();
    tokio::spawn(async move {
        let _ = library::scan_next(&s.db, &s.libs, &s.scan, false).await;
    });
    Json(json!({ "ok": true })).into_response()
}

#[derive(Deserialize)]
struct Gone {
    /// how many the admin was told
    songs: usize,
}

/// The songs of a music folder that seem gone (most of it at once) were deleted: the next scan lets them go.
async fn songs_gone(State(st): State<Shared>, h: HeaderMap, Path(id): Path<i64>, Json(b): Json<Gone>) -> Response {
    let u = need_admin!(st, h, true);
    if !st.libs.iter().any(|(l, lib)| *l == id && library::is_online(lib)) {
        return err(StatusCode::CONFLICT, "That music folder isn't connected");
    }
    if !st.scan.say_gone(id, b.songs) {
        return err(StatusCode::CONFLICT, "That has changed since: look again");
    }
    tracing::info!(library = id, songs = b.songs, by = %u.name, "said to be really gone: the next scan lets them go");
    let s = st.clone();
    tokio::spawn(async move {
        let _ = library::scan_next(&s.db, &s.libs, &s.scan, false).await;
    });
    Json(json!({ "ok": true })).into_response()
}

#[derive(sqlx::FromRow, serde::Serialize)]
struct ReqRow {
    key: String,
    title: String,
    artists_json: String,
    status: String,
    searches: i64,
    trial: bool,
    rel: Option<String>,
    local_id: Option<String>,
    asked_at: i64,
    slsk_user: Option<String>,
    /// where it came from: soulseek · youtube · tidal
    source: Option<String>,
}

async fn requests(State(st): State<Shared>, h: HeaderMap) -> Response {
    need_admin!(st, h, false);
    let rows: Vec<ReqRow> = sqlx::query_as(
        "SELECT key, title, artists_json, status, searches, trial, rel, local_id, asked_at, slsk_user, source FROM request ORDER BY asked_at DESC LIMIT 500",
    )
    .fetch_all(&st.db)
    .await
    .unwrap_or_default();
    Json(rows).into_response()
}

async fn retry(State(st): State<Shared>, h: HeaderMap, Path(key): Path<String>) -> Response {
    need_admin!(st, h, true);
    requests::retry(&st, &key).await;
    Json(json!({ "ok": true })).into_response()
}

async fn cancel(State(st): State<Shared>, h: HeaderMap, Path(key): Path<String>) -> Response {
    need_admin!(st, h, true);
    requests::cancel(&st, &key).await;
    Json(json!({ "ok": true })).into_response()
}

// ───────────── picking a file by hand ─────────────

/// An action refused, as Podium answers it.
fn refused(r: requests::Refusal) -> Response {
    use requests::Refusal::*;
    let code = match &r {
        NotFound(_) => StatusCode::NOT_FOUND,
        Bad(_) => StatusCode::BAD_REQUEST,
        Conflict(_) => StatusCode::CONFLICT,
        Unavailable(_) => StatusCode::SERVICE_UNAVAILABLE,
        Upstream(_) => StatusCode::BAD_GATEWAY,
    };
    err(code, r.message())
}

async fn pick_list(State(st): State<Shared>, h: HeaderMap) -> Response {
    need_admin!(st, h, false);
    type Row = (String, String, String, String, i64, String, bool, i64, bool, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>, i64);
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT key, title, artists_json, album, duration_ms, status, found, searches, manual, slsk_user, slsk_file, rel,
                up_user, up_file, tried_json != '[]'
         FROM request WHERE local_id IS NULL AND (status IN ('retry', 'notfound', 'skipped') OR (status = 'queued' AND manual = 1))
            OR status = 'upgrading'
            OR (manual = 1 AND status = 'done' AND arrived_at > ?)
         ORDER BY asked_at DESC LIMIT 500",
    )
    .bind(now() - 7 * 86_400)
    .fetch_all(&st.db)
    .await
    .unwrap_or_default();
    // how the downloads are going, from slskd
    let live = if rows.iter().any(|r| r.5 == "queued" || r.5 == "upgrading") { requests::transfers(&st).await } else { Default::default() };
    let mut out = vec![];
    for (key, title, artists, album, ms, status, found, searches, manual, user, file, rel, up_user, up_file, tried) in rows {
        let names: Vec<String> = serde_json::from_str(&artists).unwrap_or_default();
        let group = match status.as_str() {
            s if requests::TO_PICK.contains(&s) => "pick",
            "skipped" => "skipped",
            "queued" | "upgrading" => "downloading",
            _ => "done",
        };
        let (u, f) = if status == "upgrading" { (up_user, up_file) } else { (user, file) };
        let (state, percent) = live.get(&(u.clone().unwrap_or_default(), f.clone().unwrap_or_default())).cloned().unwrap_or(("waiting".into(), 0.0));
        let note = if group == "pick" || status == "upgrading" { requests::note(&st, &key, &status, manual, tried > 0) } else { "" };
        out.push(json!({
            "key": key, "title": title, "artist": names.join(", "), "album": album, "ms": ms, "status": status,
            "group": group, "found": found, "searches": searches,
            "query": requests::pick_query(&title, &names),
            "note": note,
            "user": u, "file": f.as_deref().map(requests::file_name),
            "rel": rel, "state": state, "percent": percent.round(),
        }));
    }
    let count = |g: &str| out.iter().filter(|x| x["group"] == g).count();
    let counts = json!({ "pick": count("pick"), "downloading": count("downloading"), "done": count("done"), "skipped": count("skipped") });
    Json(json!({ "songs": out, "counts": counts, "slskd": requests::slskd(&st).is_some(), "readOnly": st.cfg.read_only })).into_response()
}

#[derive(Deserialize)]
struct PickSearch {
    q: String,
}

async fn pick_search(State(st): State<Shared>, h: HeaderMap, Path(key): Path<String>, Json(b): Json<PickSearch>) -> Response {
    need_admin!(st, h, true);
    match requests::search_files(&st, &key, &b.q).await {
        Ok(v) => Json(v).into_response(),
        Err(r) => refused(r),
    }
}

#[derive(Deserialize)]
struct PickFile {
    user: String,
    filename: String,
    size: i64,
}

async fn pick_file(State(st): State<Shared>, h: HeaderMap, Path(key): Path<String>, Json(b): Json<PickFile>) -> Response {
    need_admin!(st, h, true);
    match requests::pick_file(&st, &key, &b.user, &b.filename, b.size).await {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(r) => refused(r),
    }
}

#[derive(Deserialize)]
struct Skip {
    on: bool,
}

/// Set a song aside (no more automatic searches, out of the list to pick), or bring it back.
async fn pick_skip(State(st): State<Shared>, h: HeaderMap, Path(key): Path<String>, Json(b): Json<Skip>) -> Response {
    need_admin!(st, h, true);
    requests::set_aside(&st, &key, b.on).await;
    Json(json!({ "ok": true })).into_response()
}

#[derive(Deserialize)]
struct Match {
    song: String,
}

/// "It's this one": a song that's in the library already is what was asked for.
async fn pick_match(State(st): State<Shared>, h: HeaderMap, Path(key): Path<String>, Json(b): Json<Match>) -> Response {
    let u = need_admin!(st, h, true);
    if tags::song(&st.db, &b.song).await.ok().flatten().is_none() {
        return err(StatusCode::NOT_FOUND, "no such song");
    }
    match requests::match_song(&st, &u, &key, &b.song).await {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(r) => refused(r),
    }
}

#[derive(Deserialize)]
struct FileQ {
    name: String,
}

/// A file of the admin's own for a song that's waiting for one (the file is the body).
async fn pick_upload(
    State(st): State<Shared>,
    h: HeaderMap,
    Path(key): Path<String>,
    axum::extract::Query(q): axum::extract::Query<FileQ>,
    body: axum::body::Body,
) -> Response {
    need_admin!(st, h, true);
    match requests::upload_file(&st, &key, &q.name, body).await {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(r) => refused(r),
    }
}

// ───────────── songs' details (encore.tags) ─────────────

#[derive(Deserialize)]
struct SongQ {
    q: String,
}

/// Songs in the library by name, the best match first: to say which one a request is, or to fix one's details.
async fn song_search(State(st): State<Shared>, h: HeaderMap, axum::extract::Query(q): axum::extract::Query<SongQ>) -> Response {
    need_admin!(st, h, false);
    let mut out = vec![];
    for id in crate::search::song_ids(&st, &q.q, 25, crate::shelf::Has::All).await {
        if let Ok(Some(s)) = tags::song(&st.db, &id).await {
            out.push(json!({ "id": s.id, "tags": s.tags(), "path": s.rel_path, "duration": s.duration_ms / 1000 }));
        }
    }
    Json(json!({ "songs": out })).into_response()
}

fn tag_refused(r: tags::Refusal) -> Response {
    use tags::Refusal::*;
    match r {
        NotFound => err(StatusCode::NOT_FOUND, "no such song"),
        Bad(m) => err(StatusCode::BAD_REQUEST, &m),
        Conflict(m) => err(StatusCode::CONFLICT, &m),
        Server(e) => err(StatusCode::INTERNAL_SERVER_ERROR, &format!("{e:#}")),
    }
}

fn failed(e: anyhow::Error) -> Response {
    err(StatusCode::INTERNAL_SERVER_ERROR, &format!("{e:#}"))
}

#[derive(Deserialize)]
struct ProblemsQ {
    kind: Option<String>,
    count: Option<usize>,
    #[serde(default)]
    ignored: bool,
}

/// The songs whose details look wrong: the first 50, or as many as asked for.
async fn tag_problems(State(st): State<Shared>, h: HeaderMap, axum::extract::Query(q): axum::extract::Query<ProblemsQ>) -> Response {
    need_admin!(st, h, false);
    let kind = q.kind.as_deref().and_then(|k| tags::problems::KINDS.iter().find(|x| **x == k).copied());
    match tags::problems::list(&st, kind, q.ignored, 0, q.count.unwrap_or(50).min(500)).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => failed(e),
    }
}

async fn tag_shown(st: &Shared, id: &str) -> Response {
    match tags::song(&st.db, id).await {
        Ok(Some(s)) => match tags::shown(st, &s).await {
            Ok(v) => Json(v).into_response(),
            Err(e) => failed(e),
        },
        Ok(None) => err(StatusCode::NOT_FOUND, "no such song"),
        Err(e) => failed(e),
    }
}

async fn tag_song(State(st): State<Shared>, h: HeaderMap, Path(id): Path<String>) -> Response {
    need_admin!(st, h, false);
    tag_shown(&st, &id).await
}

#[derive(Deserialize)]
struct SuggestQ {
    q: Option<String>,
}

async fn tag_suggest(State(st): State<Shared>, h: HeaderMap, Path(id): Path<String>, axum::extract::Query(q): axum::extract::Query<SuggestQ>) -> Response {
    need_admin!(st, h, false);
    let s = match tags::song(&st.db, &id).await {
        Ok(Some(s)) => s,
        Ok(None) => return err(StatusCode::NOT_FOUND, "no such song"),
        Err(e) => return failed(e),
    };
    let query = q.q.as_deref().map(str::trim).filter(|x| !x.is_empty() && x.chars().count() <= 200);
    match tags::suggest::suggest(&st, &s, query).await {
        Ok((found, asked)) => {
            let now = s.tags();
            let list: Vec<Value> = found.iter().map(|x| tags::suggest::json_of(&now, x)).collect();
            Json(json!({ "online": st.cfg.tags_online, "sources": asked, "suggestion": list })).into_response()
        }
        Err(e) => failed(e),
    }
}

#[derive(Deserialize)]
struct TagSet {
    tags: tags::Patch,
    #[serde(default, rename = "wholeAlbum")]
    whole_album: bool,
}

/// Change a song's details: only the fields sent change.
async fn tag_set(State(st): State<Shared>, h: HeaderMap, Path(id): Path<String>, Json(b): Json<TagSet>) -> Response {
    let u = need_admin!(st, h, true);
    let patch: tags::Patch = b.tags.into_iter().filter(|(k, _)| tags::FIELDS.contains(&k.as_str())).collect();
    if patch.is_empty() {
        return err(StatusCode::BAD_REQUEST, "nothing to change");
    }
    match tags::to_its_end(async move { tags::set(&st, &u.name, &id, &patch, b.whole_album).await }).await {
        Ok(done) => {
            let note = if done.kept_here > 0 { format!("The file couldn't be written ({}), so the change is kept on the server", done.why) } else { String::new() };
            Json(json!({ "ok": true, "changed": done.ids.len(), "keptOnServer": done.kept_here, "note": note, "undo": done.songs })).into_response()
        }
        Err(r) => tag_refused(r),
    }
}

async fn tag_undo(State(st): State<Shared>, h: HeaderMap, Path(id): Path<String>) -> Response {
    let u = need_admin!(st, h, true);
    match tags::to_its_end(async move { tags::undo(&st, &u.name, &id).await }).await {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(r) => tag_refused(r),
    }
}

#[derive(Deserialize)]
struct UndoChange {
    /// `undo` of the change's answer: its songs, and what was changed in each
    songs: Vec<(String, Vec<String>)>,
}

/// Take a change back in every song it was made in (an album's).
async fn tag_undo_change(State(st): State<Shared>, h: HeaderMap, Json(b): Json<UndoChange>) -> Response {
    let u = need_admin!(st, h, true);
    let all = b.songs.len();
    match tags::to_its_end(async move { tags::undo_change(&st, &u.name, &b.songs).await }).await {
        Ok((back, why)) => {
            let note = match why {
                Some(tags::Refusal::Conflict(m) | tags::Refusal::Bad(m)) => m,
                Some(_) => "the others couldn't be found or written".into(),
                None => String::new(),
            };
            Json(json!({ "ok": true, "songs": all, "back": back, "note": note })).into_response()
        }
        Err(r) => tag_refused(r),
    }
}

/// These details are fine the way they are (or, `on: false`, look at them again).
async fn tag_ignore(State(st): State<Shared>, h: HeaderMap, Path(id): Path<String>, Json(b): Json<Skip>) -> Response {
    need_admin!(st, h, true);
    match tags::problems::ignore(&st.db, &[id.as_str()], b.on).await {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => failed(e),
    }
}

// ───────────── imports from other services ─────────────

async fn user_by_name(st: &Shared, name: &str) -> Option<String> {
    sqlx::query_scalar("SELECT id FROM user WHERE name = ?").bind(name).fetch_optional(&st.db).await.ok().flatten()
}

async fn import_list(State(st): State<Shared>, h: HeaderMap) -> Response {
    need_admin!(st, h, false);
    let names: std::collections::HashMap<String, String> =
        sqlx::query_as("SELECT id, name FROM user").fetch_all(&st.db).await.unwrap_or_default().into_iter().collect();
    let mut all = crate::import::jobs::list(&st, None).await.unwrap_or_default();
    for b in &mut all {
        b["user"] = names.get(b["userId"].as_str().unwrap_or("")).cloned().unwrap_or_default().into();
    }
    let spotify: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM setting WHERE key = 'spotify_token'").fetch_one(&st.db).await.unwrap_or(0);
    Json(json!({ "imports": all, "spotify": spotify > 0, "lastfm": st.cfg.lastfm_api_key.is_some(), "readOnly": st.cfg.read_only })).into_response()
}

#[derive(Deserialize)]
struct UploadQ {
    user: String,
    name: Option<String>,
}

async fn import_upload(
    State(st): State<Shared>,
    h: HeaderMap,
    axum::extract::Query(q): axum::extract::Query<UploadQ>,
    body: axum::body::Body,
) -> Response {
    need_admin!(st, h, true);
    let Some(uid) = user_by_name(&st, &q.user).await else { return err(StatusCode::NOT_FOUND, "no such user") };
    if let Err(e) = crate::import::jobs::room_for_another(&st, &uid).await {
        return err(StatusCode::TOO_MANY_REQUESTS, &format!("{e:#}"));
    }
    let file = match crate::import::jobs::save_upload_stream(&st, q.name.as_deref().unwrap_or("export.zip"), body).await {
        Ok(f) => f,
        Err(e) => return err(StatusCode::BAD_REQUEST, &format!("{e:#}")),
    };
    match crate::import::jobs::create(&st, &uid, json!({ "file": file, "name": q.name })).await {
        Ok(id) => Json(json!({ "id": id })).into_response(),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, &format!("{e:#}")),
    }
}

#[derive(Deserialize)]
struct OnlineB {
    user: String,
    source: String,
    #[serde(default)]
    account: String,
}

async fn import_online(State(st): State<Shared>, h: HeaderMap, Json(b): Json<OnlineB>) -> Response {
    need_admin!(st, h, true);
    let Some(uid) = user_by_name(&st, &b.user).await else { return err(StatusCode::NOT_FOUND, "no such user") };
    if !["spotify", "lastfm", "deezer", "link"].contains(&b.source.as_str()) {
        return err(StatusCode::BAD_REQUEST, "source is spotify, lastfm, deezer or link");
    }
    let input = if b.source == "link" {
        // a playlist's or album's link: said at once when it's none this server reads
        use crate::import::link::{Pasted, parse};
        let url = match parse(&b.account) {
            Ok(Pasted::Link(l)) => match l.service.ready(&st) {
                Ok(()) => l.url,
                Err(why) => return err(StatusCode::BAD_REQUEST, why),
            },
            Ok(Pasted::Short(u)) => u,
            Err(e) => return err(StatusCode::BAD_REQUEST, &format!("{e:#}")),
        };
        json!({ "link": url, "login": crate::import::jobs::spotify_login_for(&st, &uid).await })
    } else {
        json!({ "online": b.source, "user": b.account.trim() })
    };
    if let Err(e) = crate::import::jobs::room_for_another(&st, &uid).await {
        return err(StatusCode::TOO_MANY_REQUESTS, &format!("{e:#}"));
    }
    match crate::import::jobs::create(&st, &uid, input).await {
        Ok(id) => Json(json!({ "id": id })).into_response(),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, &format!("{e:#}")),
    }
}

async fn import_get(State(st): State<Shared>, h: HeaderMap, Path(id): Path<String>) -> Response {
    need_admin!(st, h, false);
    match crate::import::jobs::get(&st, &id).await {
        Ok(Some(b)) => Json(crate::import::jobs::batch_json(&b)).into_response(),
        _ => err(StatusCode::NOT_FOUND, "no such import"),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StartB {
    kinds: Vec<String>,
    #[serde(default)]
    ask_missing: usize,
}

async fn import_start(State(st): State<Shared>, h: HeaderMap, Path(id): Path<String>, Json(b): Json<StartB>) -> Response {
    need_admin!(st, h, true);
    let mut opts = crate::import::apply::Options::only(&b.kinds.join(","));
    opts.ask_missing = b.ask_missing.min(crate::import::apply::MAX_ASK);
    match crate::import::jobs::start(&st, &id, opts).await {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => err(StatusCode::CONFLICT, &format!("{e:#}")),
    }
}

async fn import_undo(State(st): State<Shared>, h: HeaderMap, Path(id): Path<String>) -> Response {
    need_admin!(st, h, true);
    match crate::import::jobs::undo(&st, &id).await {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => err(StatusCode::CONFLICT, &format!("{e:#}")),
    }
}

async fn import_discard(State(st): State<Shared>, h: HeaderMap, Path(id): Path<String>) -> Response {
    need_admin!(st, h, true);
    match crate::import::jobs::discard(&st, &id).await {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => err(StatusCode::CONFLICT, &format!("{e:#}")),
    }
}

async fn lidarr(State(st): State<Shared>, h: HeaderMap) -> Response {
    need_admin!(st, h, false);
    type Row = (i64, String, String, String, Option<String>, i64, String);
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT album_id, title, artist, status, slsk_user, searches, error FROM lidarr_grab ORDER BY status, artist",
    )
    .fetch_all(&st.db)
    .await
    .unwrap_or_default();
    Json(rows.into_iter().map(|(id, t, a, s, u, n, e)| json!({ "id": id, "title": t, "artist": a, "status": s, "user": u, "searches": n, "error": e })).collect::<Vec<_>>())
        .into_response()
}

async fn lidarr_retry(State(st): State<Shared>, h: HeaderMap, Path(id): Path<i64>) -> Response {
    need_admin!(st, h, true);
    requests::retry_album(&st, id).await;
    Json(json!({ "ok": true })).into_response()
}

async fn users(State(st): State<Shared>, h: HeaderMap) -> Response {
    need_admin!(st, h, false);
    type Row = (String, String, bool, i64, bool, String, Option<String>, Option<i64>);
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT id, name, is_admin, created_at, library_mode = 'own', display_name, avatar_path, avatar_changed_at FROM user ORDER BY name",
    )
    .fetch_all(&st.db)
    .await
    .unwrap_or_default();
    let mut out = vec![];
    for (id, n, a, c, own, shown, pic, pic_at) in rows {
        // how many songs their library lists
        let scope = crate::shelf::Scope::of(&st.db, &id, own).await;
        let songs = crate::shelf::counts(&st.db, &scope).await.map(|c| c.0).unwrap_or(0);
        let avatar = crate::profile::token(pic.as_deref(), pic_at);
        out.push(json!({ "name": n, "admin": a, "created": c, "ownLibrary": own, "songs": songs, "displayName": shown, "avatar": avatar }));
    }
    Json(out).into_response()
}

/// Someone's picture (as getAvatar sends it), for the users list.
async fn user_avatar(State(st): State<Shared>, h: HeaderMap, Path(name): Path<String>) -> Response {
    need_admin!(st, h, false);
    let row: Option<(String, Option<String>, Option<i64>)> =
        sqlx::query_as("SELECT name, avatar_path, avatar_changed_at FROM user WHERE name = ?").bind(&name).fetch_optional(&st.db).await.ok().flatten();
    let Some((name, pic, pic_at)) = row else { return err(StatusCode::NOT_FOUND, "No such user") };
    match crate::profile::picture(&st, &name, pic.as_deref(), pic_at, Some(64), &h).await {
        Ok(p) => {
            let headers = [(header::CONTENT_TYPE, p.kind.to_string()), (header::CACHE_CONTROL, "private, max-age=86400".to_string()), (header::ETAG, p.etag)];
            match p.bytes {
                Some(b) => (headers, b).into_response(),
                None => (StatusCode::NOT_MODIFIED, [headers[1].clone(), headers[2].clone()]).into_response(),
            }
        }
        Err(_) => err(StatusCode::INTERNAL_SERVER_ERROR, "Couldn't read the picture"),
    }
}

/// Back to the drawn picture (an admin may take someone's picture away, never choose one for them).
async fn remove_avatar(State(st): State<Shared>, h: HeaderMap, Path(name): Path<String>) -> Response {
    let by = need_admin!(st, h, true);
    let Ok(Some((id, name))) = sqlx::query_as::<_, (String, String)>("SELECT id, name FROM user WHERE name = ?").bind(&name).fetch_optional(&st.db).await else {
        return err(StatusCode::NOT_FOUND, "No such user");
    };
    match crate::profile::remove_picture(&st, &id, &name).await {
        Ok(()) => {
            tracing::info!(user = %name, by = %by.name, "picture taken away");
            Json(json!({ "ok": true })).into_response()
        }
        Err(_) => err(StatusCode::INTERNAL_SERVER_ERROR, "Couldn't take the picture away"),
    }
}

#[derive(Deserialize)]
struct NewUser {
    name: String,
    password: String,
    #[serde(default)]
    admin: bool,
    /// Their own library, empty to begin with (not the shared one).
    #[serde(default, rename = "ownLibrary")]
    own_library: bool,
}

async fn add_user(State(st): State<Shared>, h: HeaderMap, Json(b): Json<NewUser>) -> Response {
    need_admin!(st, h, true);
    if b.name.trim().is_empty() || b.password.len() < 6 {
        return err(StatusCode::BAD_REQUEST, "A name, and a password of at least 6 characters");
    }
    match auth::create_user_with(&st.db, &st.secrets, b.name.trim(), &b.password, b.admin, b.own_library).await {
        Ok(_) => Json(json!({ "ok": true })).into_response(),
        Err(_) => err(StatusCode::CONFLICT, "There's already a user with that name"),
    }
}

#[derive(Deserialize)]
struct LibraryKind {
    #[serde(rename = "ownLibrary")]
    own_library: bool,
    /// Going to their own library: `shared` (the default: it starts as the shared one is today) or `mine` (only
    /// what they've hearted, rated 4 or 5, or put in a playlist).
    #[serde(default)]
    start: String,
}

/// Which library an account has: the shared one, or its own.
async fn set_library(State(st): State<Shared>, h: HeaderMap, Path(name): Path<String>, Json(b): Json<LibraryKind>) -> Response {
    need_admin!(st, h, true);
    let Ok(Some(id)) = sqlx::query_scalar::<_, String>("SELECT id FROM user WHERE name = ?").bind(&name).fetch_optional(&st.db).await else {
        return err(StatusCode::NOT_FOUND, "No such user");
    };
    let start = if b.start == "mine" { crate::shelf::Start::Mine } else { crate::shelf::Start::Shared };
    match crate::shelf::set_mode(&st.db, &id, b.own_library, start).await {
        Ok(()) => {
            crate::shelf::changed(&st, &id);
            Json(json!({ "ok": true })).into_response()
        }
        Err(e) => {
            tracing::warn!("couldn't change {name}'s library: {e:#}");
            err(StatusCode::INTERNAL_SERVER_ERROR, "Couldn't change the library")
        }
    }
}

/// Songs fetched for someone's own library that nobody has in theirs any more (and no playlist holds).
async fn personal(State(st): State<Shared>, h: HeaderMap) -> Response {
    need_admin!(st, h, false);
    let rows: Vec<(String, String, String, String, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT t.id, t.title, t.artist_name, t.album_name, t.size FROM track t WHERE {} ORDER BY t.artist_name, t.album_name, t.title LIMIT 2000",
        crate::shelf::UNCLAIMED
    )))
    .fetch_all(&st.db)
    .await
    .unwrap_or_default();
    Json(rows.into_iter().map(|(id, t, a, al, size)| json!({ "id": id, "title": t, "artist": a, "album": al, "size": size })).collect::<Vec<_>>())
        .into_response()
}

#[derive(Deserialize)]
struct Songs {
    ids: Vec<String>,
}

/// Only the songs still nobody's (the page may be older than someone's heart).
async fn still_unclaimed(st: &Shared, ids: &[String]) -> Vec<String> {
    let all: std::collections::HashSet<String> = crate::shelf::unclaimed(&st.db).await.unwrap_or_default().into_iter().collect();
    ids.iter().filter(|i| all.contains(*i)).cloned().collect()
}

/// They join the shared library.
async fn personal_share(State(st): State<Shared>, h: HeaderMap, Json(b): Json<Songs>) -> Response {
    need_admin!(st, h, true);
    let ids = still_unclaimed(&st, &b.ids).await;
    match crate::shelf::share(&st.db, &ids).await {
        Ok(n) => {
            if n > 0 {
                st.live.publish("library", crate::live::Audience::Everyone, json!({}));
            }
            Json(json!({ "ok": true, "shared": n })).into_response()
        }
        Err(_) => err(StatusCode::INTERNAL_SERVER_ERROR, "Couldn't share them"),
    }
}

/// Their files are deleted for good.
async fn personal_delete(State(st): State<Shared>, h: HeaderMap, Json(b): Json<Songs>) -> Response {
    let u = need_admin!(st, h, true);
    let ids = still_unclaimed(&st, &b.ids).await;
    if ids.is_empty() {
        return Json(json!({ "ok": true, "removed": 0 })).into_response();
    }
    match crate::api::remove_for_good(&st, &u.name, &ids).await {
        Ok((removed, failed)) => Json(json!({ "ok": true, "removed": removed.len(), "failed": failed.len() })).into_response(),
        Err(e) => err(StatusCode::CONFLICT, &e.message),
    }
}

#[derive(Deserialize)]
struct Password {
    password: String,
}

async fn set_password(State(st): State<Shared>, h: HeaderMap, Path(name): Path<String>, Json(b): Json<Password>) -> Response {
    let me = need_admin!(st, h, true);
    if b.password.len() < 6 {
        return err(StatusCode::BAD_REQUEST, "At least 6 characters");
    }
    match auth::set_password(&st.db, &st.secrets, &name, &b.password).await {
        Ok(true) => {
            // your own: this page stays signed in, your other sign-ins end
            if let (Ok(Some(u)), Some(tok)) = (auth::user_by_name(&st.db, &name).await, cookie_of(&h))
                && u.id == me.id
                && let Some(s) = st.native_tokens.lock().await.get_mut(&format!("admin:{tok}"))
            {
                s.password_enc = u.password_enc;
            }
            Json(json!({ "ok": true })).into_response()
        }
        _ => err(StatusCode::NOT_FOUND, "No such user"),
    }
}

async fn api_keys(State(st): State<Shared>, h: HeaderMap, Path(name): Path<String>) -> Response {
    need_admin!(st, h, false);
    let Ok(Some(u)) = auth::user_by_name(&st.db, &name).await else { return err(StatusCode::NOT_FOUND, "No such user") };
    match auth::api_keys(&st.db, &u.id).await {
        Ok(k) => Json(k.iter().map(auth::ApiKey::json).collect::<Vec<_>>()).into_response(),
        Err(_) => err(StatusCode::INTERNAL_SERVER_ERROR, "database"),
    }
}

async fn delete_api_key(State(st): State<Shared>, h: HeaderMap, Path((name, id)): Path<(String, String)>) -> Response {
    let me = need_admin!(st, h, true);
    let Ok(Some(u)) = auth::user_by_name(&st.db, &name).await else { return err(StatusCode::NOT_FOUND, "No such user") };
    match auth::delete_api_key(&st.db, &u.id, &id).await {
        Ok(true) => {
            tracing::info!(user = %u.name, by = %me.name, "API key removed");
            Json(json!({ "ok": true })).into_response()
        }
        Ok(false) => err(StatusCode::NOT_FOUND, "No such API key"),
        Err(_) => err(StatusCode::INTERNAL_SERVER_ERROR, "database"),
    }
}

async fn new_api_key(State(st): State<Shared>, h: HeaderMap, Path(name): Path<String>) -> Response {
    need_admin!(st, h, true);
    match auth::create_api_key(&st.db, &name, "admin page").await {
        Ok(k) => Json(json!({ "key": k })).into_response(),
        Err(_) => err(StatusCode::NOT_FOUND, "No such user"),
    }
}

// ── Settings ──

/// The settings reference (docs/CONFIG.md): Podium's Settings tab lists what it lists, as it describes them.
const REFERENCE: &str = include_str!("../docs/CONFIG.md");
/// Changed with `conductor setup`, not here: they move data or music.
const NOT_HERE: &[&str] = &["data_dir", "libraries"];

struct Setting {
    section: String,
    name: String,
    default: String,
    about: String,
}

fn reference() -> Vec<Setting> {
    let mut out = vec![];
    let mut section = String::new();
    for line in REFERENCE.lines() {
        if let Some(t) = line.strip_prefix("## ") {
            section = t.trim().to_string();
        } else if let Some(row) = line.strip_prefix("| `") {
            let cells: Vec<&str> = row.splitn(3, " | ").collect();
            if let [name, default, about] = cells.as_slice() {
                let name = name.trim_end_matches('`').to_string();
                if !NOT_HERE.contains(&name.as_str()) {
                    out.push(Setting { section: section.clone(), name, default: default.trim().into(), about: about.trim_end_matches(" |").trim().into() });
                }
            }
        }
    }
    out
}

/// What kind of value a setting takes, from its default.
fn kind(s: &Setting) -> &'static str {
    if crate::config::SECRET_KEYS.contains(&s.name.as_str()) {
        "secret"
    } else if s.default == "true" || s.default == "false" {
        "bool"
    } else if s.default.parse::<f64>().is_ok() {
        "number"
    } else if s.default.starts_with('[') {
        "list"
    } else {
        "text"
    }
}

fn config_file(st: &Shared) -> std::path::PathBuf {
    st.cfg.config_path.clone().unwrap_or_else(|| st.cfg.data_dir.join("config.toml"))
}

/// Set by the environment (CONDUCTOR_<NAME>, or the old MAESTRO_<NAME>), which wins over the files. A blank one isn't
/// set, but for `jam_listen` (no Jam listener), as `Config::load` reads them.
fn from_env(name: &str) -> bool {
    ["CONDUCTOR_", "MAESTRO_"].iter().any(|p| std::env::var(format!("{p}{}", name.to_uppercase())).is_ok_and(|v| !v.trim().is_empty() || name == "jam_listen"))
}

async fn settings(State(st): State<Shared>, h: HeaderMap) -> Response {
    if let Err(r) = admin(&st, &h, false).await {
        return r;
    }
    let path = config_file(&st);
    let d = match crate::prelude::Draft::load(&path) {
        Ok(d) => d,
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, &format!("{e:#}")),
    };
    let mut sections: Vec<(String, Vec<Value>)> = vec![];
    for s in reference() {
        let k = kind(&s);
        let set = d.cfg.contains_key(&s.name) || d.secrets.contains_key(&s.name);
        // a secret's value is never sent, only whether there is one
        let value = if k == "secret" { Value::Null } else { d.cfg.get(&s.name).and_then(|v| serde_json::to_value(v).ok()).unwrap_or(Value::Null) };
        let row = json!({ "name": s.name, "default": s.default, "about": s.about, "kind": k, "set": set, "value": value, "env": from_env(&s.name) });
        match sections.iter_mut().find(|(t, _)| *t == s.section) {
            Some((_, rows)) => rows.push(row),
            None => sections.push((s.section, vec![row])),
        }
    }
    let sections: Vec<Value> = sections.into_iter().map(|(title, settings)| json!({ "title": title, "settings": settings })).collect();
    Json(json!({ "file": path.display().to_string(), "sections": sections })).into_response()
}

#[derive(Deserialize)]
struct SetSetting {
    name: String,
    /// null (or "") takes it out: the default again
    value: Option<Value>,
}

async fn set_setting(State(st): State<Shared>, h: HeaderMap, Json(b): Json<SetSetting>) -> Response {
    let u = match admin(&st, &h, true).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let Some(s) = reference().into_iter().find(|s| s.name == b.name) else {
        return err(StatusCode::BAD_REQUEST, "That isn't a setting that can be changed here (music folders and the data folder: conductor setup)");
    };
    // one save at a time, from reading the files to writing them (and putting them back): two admins saving at once
    // each kept the other's change out
    static SAVING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _saving = SAVING.lock().await;
    let path = config_file(&st);
    let (before, mut d) = match (crate::prelude::Draft::load(&path), crate::prelude::Draft::load(&path)) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(e), _) | (_, Err(e)) => return err(StatusCode::INTERNAL_SERVER_ERROR, &format!("{e:#}")),
    };
    let bad = |m: &str| err(StatusCode::BAD_REQUEST, m);
    match b.value.filter(|v| !v.is_null() && v.as_str() != Some("")) {
        None => d.unset(&s.name),
        Some(v) => match kind(&s) {
            "bool" => match v.as_bool().or_else(|| v.as_str().and_then(|t| t.parse().ok())) {
                Some(x) => d.set(&s.name, x),
                None => return bad("on or off"),
            },
            // a setting whose default has a decimal point takes one too (trial_hours 1.5, lidarr_match_ratio 0.6)
            "number" if s.default.contains('.') => {
                match v.as_f64().or_else(|| v.as_str().and_then(|t| t.trim().parse().ok())).filter(|x: &f64| x.is_finite()) {
                    Some(x) => d.set(&s.name, x),
                    None => return bad("a number"),
                }
            }
            "number" => match v.as_i64().or_else(|| v.as_str().and_then(|t| t.trim().parse().ok())) {
                Some(x) => d.set(&s.name, x),
                None => return bad("a whole number"),
            },
            "list" => {
                let items: Vec<String> = match &v {
                    Value::Array(a) => a.iter().filter_map(|x| x.as_str().map(|t| t.trim().to_string())).collect(),
                    Value::String(t) => t.split(',').map(|x| x.trim().to_string()).collect(),
                    _ => return bad("a list"),
                };
                d.set(&s.name, toml::Value::Array(items.into_iter().filter(|x| !x.is_empty()).map(toml::Value::String).collect()));
            }
            _ => match v.as_str() {
                Some(t) => d.set(&s.name, t.trim().to_string()),
                None => return bad("text"),
            },
        },
    }
    // saved, then read back as Conductor reads it at start: a value it can't take goes back to what was there
    if let Err(e) = d.save() {
        return err(StatusCode::INTERNAL_SERVER_ERROR, &format!("{e:#}"));
    }
    if let Err(e) = crate::config::Config::load(Some(path.clone())) {
        let _ = before.save();
        return bad(&format!("Conductor can't use that: {e:#}"));
    }
    tracing::info!(setting = %s.name, by = %u.name, "setting changed (used after a restart)");
    Json(json!({ "ok": true, "restart": true, "env": from_env(&s.name) })).into_response()
}
