//! Jam: friends add songs to your queue from a web page. The guest side has its own listener (`jam_listen`,
//! default 127.0.0.1:4535) that serves nothing but `/jam/...`; only that port should be put on the internet
//! (e.g. Tailscale Funnel → `jam_public_url`). The app's side is in `api::encore` (jamStart / jamState / jamPoll / jamEnd).
//!
//!   GET  /jam/<token>                 the page          GET /jam/<token>/state?g=<guest>&n=<name>
//!   GET  /jam/<token>/search?q=       songs to add      GET /jam/<token>/cover/<id>?s=<size>
//!   POST /jam/<token>/add | move | remove | skip        (JSON body, becomes a command the app picks up)
//!
//! Listening along, each on their own device (when the host allows it: jamStart `listen`):
//!   GET  /jam/<token>/time            the server's clock, which the host's playhead (`state.play`) is told in
//!   GET  /jam/<token>/events          the state again, at once, whenever it changes (server-sent events)
//!   GET  /jam/<token>/stream/<id>     the playing song's file, or one of the next few (with Range)
//!   POST /jam/<token>/here            where this guest is in the song, every few seconds
//!   /jam/pl/...: collaborative playlists (`collab`)

use std::{collections::HashMap, net::SocketAddr, sync::Arc};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{ConnectInfo, Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    api::{AppState, Shared, media},
    db::{self, now_ms},
    live,
};

const PAGE: &str = include_str!("../web/jam/index.html");
const LIFETIME_MS: i64 = 12 * 3600 * 1000;
/// (its own script by hash: crate::page)
fn csp() -> &'static str {
    static C: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| crate::page::csp(PAGE, CSP));
    &C
}

const CSP: &str = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'self'; \
                   img-src 'self' https://*.dzcdn.net data:; media-src 'self' data:; base-uri 'none'; form-action 'none'; \
                   frame-ancestors 'none'";

pub fn router(st: Shared) -> Router {
    Router::new()
        .route("/jam/{token}", get(page))
        .route("/jam/{token}/state", get(state))
        .route("/jam/{token}/search", get(search))
        .route("/jam/{token}/cover/{id}", get(cover))
        .route("/jam/{token}/time", get(time))
        .route("/jam/{token}/events", get(events))
        .route("/jam/{token}/stream/{id}", get(stream))
        .route("/jam/{token}/here", post(here))
        .route("/jam/{token}/{action}", post(action))
        .merge(crate::collab::router())
        .merge(crate::api::shares::router())
        .merge(crate::brand::routes())
        .fallback(|| async { (StatusCode::NOT_FOUND, "Not found") })
        .layer(axum::middleware::map_response(|mut r: Response| async move {
            let h = r.headers_mut();
            h.insert("x-content-type-options", HeaderValue::from_static("nosniff"));
            h.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
            r
        }))
        .layer(crate::api::compression()) // the guest pages and their lists, gzipped like the rest
        .with_state(st)
}

/// Jams survive a restart (the app sends its queue again); guests and commands don't.
pub async fn load(st: &AppState) {
    let rows: Vec<(String, String, String, i64, bool, String)> =
        sqlx::query_as("SELECT token, owner_id, host_name, seen_at, listen, host_device FROM jam").fetch_all(&st.db).await.unwrap_or_default();
    let mut g = st.live.lock();
    for (token, owner_id, host_name, seen, listen, host_device) in rows {
        if now_ms() - seen < LIFETIME_MS {
            g.jams.insert(token.clone(), crate::live::Jam { token, owner_id, host_name, host_device, seen_ms: seen, listen, seq: live::first_seq(), ..Default::default() });
        }
    }
}

pub async fn save(st: &AppState) {
    let rows: Vec<(String, String, String, i64, bool, String)> = {
        let mut g = st.live.lock();
        end_forgotten(&mut g);
        g.jams.values().map(|j| (j.token.clone(), j.owner_id.clone(), j.host_name.clone(), j.seen_ms, j.listen, j.host_device.clone())).collect()
    };
    let Ok(mut tx) = st.db.begin().await else { return };
    let _ = sqlx::query("DELETE FROM jam").execute(&mut *tx).await;
    for (t, o, h, s, l, d) in rows {
        let _ = sqlx::query("INSERT INTO jam (token, owner_id, host_name, created_at, seen_at, listen, host_device) VALUES (?, ?, ?, ?, ?, ?, ?)")
            .bind(t)
            .bind(o)
            .bind(h)
            .bind(db::now())
            .bind(s)
            .bind(l)
            .bind(d)
            .execute(&mut *tx)
            .await;
    }
    let _ = tx.commit().await;
}

fn token_ok(t: &str) -> bool {
    (20..=64).contains(&t.len()) && t.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn id_ok(t: &str) -> bool {
    (1..=64).contains(&t.len()) && t.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn err(code: StatusCode, msg: &str) -> Response {
    (code, [(header::CACHE_CONTROL, "no-store")], Json(json!({ "error": msg }))).into_response()
}

/// Ends the Jams whose host's app wasn't heard from for `LIFETIME_MS` (it went away without End).
pub(crate) fn end_forgotten(g: &mut live::Inner) {
    let n = now_ms();
    g.jams.retain(|_, j| n - j.seen_ms < LIFETIME_MS);
}

/// Is there such a Jam? (and touch nothing else)
fn exists(st: &AppState, token: &str) -> bool {
    let mut g = st.live.lock();
    end_forgotten(&mut g);
    token_ok(token) && g.jams.contains_key(token)
}

/// Who's asking, for the rate limits. X-Forwarded-For counts only when the connection comes from a proxy on this
/// computer (Tailscale Funnel, Caddy…) or one named in `trusted_proxies`, and then only its last address: the one that
/// proxy added. The ones before it are whatever the guest sent, so a guest could otherwise be someone new on every
/// request. Behind any other proxy (on another computer; in Docker, also one on this computer) the header isn't
/// believed: everyone has the proxy's address, and shares its limits.
pub fn client_ip(cfg: &crate::config::Config, h: &HeaderMap, peer: SocketAddr) -> String {
    let own = peer.ip().to_canonical();
    if !cfg.is_proxy(own) {
        return own.to_string();
    }
    forwarded_for(h).map(String::from).unwrap_or_else(|| own.to_string())
}

/// The last address in X-Forwarded-For, whoever wrote it.
fn forwarded_for(h: &HeaderMap) -> Option<&str> {
    h.get_all("x-forwarded-for")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .rfind(|s| !s.is_empty())
}

/// Who is signing in, for the limit on wrong passwords (`auth::Throttle`): their address, and what tells their
/// device from others at that address. That includes X-Forwarded-For even where it isn't believed: it gives nobody an
/// address, it only keeps devices behind such a proxy apart once each has signed in.
pub fn asker(cfg: &crate::config::Config, h: &HeaderMap, peer: SocketAddr) -> crate::auth::Asker {
    let agent = h.get(header::USER_AGENT).map(|v| v.as_bytes()).unwrap_or_default();
    let device = format!("{}\n{}\n{}", peer.ip().to_canonical(), forwarded_for(h).unwrap_or(""), String::from_utf8_lossy(agent));
    crate::auth::Asker::new(client_ip(cfg, h, peer), &device)
}

/// Something happened in the Jam of `owner` (a guest's command, a new guest): the host's jamPoll and event stream.
pub(crate) fn jam_changed(st: &AppState, owner: &str) {
    st.live.publish("jam", live::Audience::User(owner.to_string()), json!({}));
}

/// At most `n` requests a minute from one address to one Jam (one that's refused doesn't count).
fn limited(st: &AppState, token: &str, ip: &str, n: usize) -> bool {
    let now = now_ms();
    let mut g = st.live.lock();
    let Some(j) = g.jams.get_mut(token) else { return false };
    let over = over_limit(j.hits.entry(ip.to_string()).or_default(), now, n);
    trim_hits(&mut j.hits, now, 500);
    over
}

/// Searches and changes a minute from one address, all friends there together: behind a proxy in Docker, or on one
/// Wi-Fi, a whole party has the same one. Each friend has a smaller share of it, by the id their page gives itself (a
/// page that gives none shares one with the others that don't).
pub(crate) const PER_ADDRESS: usize = 300;

/// Counts a request among those of the last minute, unless there were `n` already.
pub(crate) fn over_limit(hits: &mut Vec<i64>, now: i64, n: usize) -> bool {
    hits.retain(|t| now - t < 60_000);
    if hits.len() >= n {
        return true;
    }
    hits.push(now);
    false
}

/// Who a friend is for the limits: their address, and the id their page gives itself.
pub(crate) fn friend_at(ip: &str, guest: &str) -> String {
    format!("{ip} guest {}", guest.chars().take(40).collect::<String>())
}

/// Keeps a table of requests a minute to about `cap` entries: past it, those not heard from in a minute go, then
/// the ones heard from longest ago (so many made-up addresses can't fill the memory).
pub(crate) fn trim_hits<K: Clone + Eq + std::hash::Hash>(m: &mut HashMap<K, Vec<i64>>, now: i64, cap: usize) {
    if m.len() <= cap {
        return;
    }
    m.retain(|_, v| v.last().is_some_and(|t| now - t < 60_000));
    if m.len() > cap {
        let mut by_age: Vec<(i64, K)> = m.iter().map(|(k, v)| (v.last().copied().unwrap_or(0), k.clone())).collect();
        by_age.sort_by_key(|x| x.0);
        let extra = m.len() - cap / 2;
        for (_, k) in by_age.into_iter().take(extra) {
            m.remove(&k);
        }
    }
}

/// Guests one Jam keeps count of.
const MAX_GUESTS: usize = 1000;

async fn page(State(st): State<Shared>, Path(token): Path<String>) -> Response {
    if !token_ok(&token) {
        return (StatusCode::NOT_FOUND, "Not found").into_response();
    }
    let headers = [
        (header::CONTENT_TYPE, "text/html; charset=utf-8"),
        (header::CACHE_CONTROL, "no-store"),
        (header::CONTENT_SECURITY_POLICY, csp()),
    ];
    if exists(&st, &token) {
        (StatusCode::OK, headers, PAGE).into_response()
    } else {
        (StatusCode::GONE, headers, PAGE.replace("<!--ENDED-->", r#"<meta name="jam-ended" content="1">"#)).into_response()
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct StateQ {
    g: String,
    n: String,
}

async fn state(
    State(st): State<Shared>,
    Path(token): Path<String>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    h: HeaderMap,
    Query(q): Query<StateQ>,
) -> Response {
    if !exists(&st, &token) {
        return err(StatusCode::GONE, "This Jam has ended");
    }
    // the page asks every 2.5 s; generous, for a party of guests behind one address
    if limited(&st, &token, &format!("{} state", client_ip(&st.cfg, &h, peer)), 600) {
        return err(StatusCode::TOO_MANY_REQUESTS, "Slow down a little");
    }
    let now = now_ms();
    let mut g = st.live.lock();
    let Some(j) = g.jams.get_mut(&token) else { return err(StatusCode::GONE, "This Jam has ended") };
    let new = j.see_guest(&q.g, &q.n, now, MAX_GUESTS);
    let (owner, out) = (j.owner_id.clone(), j.public(now, Some(q.g.as_str()).filter(|g| !g.is_empty())));
    drop(g);
    if new {
        jam_changed(&st, &owner); // a new guest: the host's app shows how many
    }
    (StatusCode::OK, [(header::CACHE_CONTROL, "no-store")], Json(out)).into_response()
}

// ── Listening along ──

/// The server's clock (ms). A guest asks a few times and keeps the answer that came back fastest: the playhead's
/// time (`state.play.at`) is this clock's, so the guest's own clock needn't be right.
async fn time(State(st): State<Shared>, Path(token): Path<String>, ConnectInfo(peer): ConnectInfo<SocketAddr>, h: HeaderMap) -> Response {
    if !exists(&st, &token) {
        return err(StatusCode::GONE, "This Jam has ended");
    }
    if limited(&st, &token, &format!("{} time", client_ip(&st.cfg, &h, peer)), 600) {
        return err(StatusCode::TOO_MANY_REQUESTS, "Slow down a little");
    }
    (StatusCode::OK, [(header::CACHE_CONTROL, "no-store")], Json(json!({ "now": now_ms() }))).into_response()
}

/// Live streams one Jam keeps open, and all Jams together (the apps' own streams have their limits in `live`).
const MAX_JAM_STREAMS: usize = 300;
const MAX_ALL_JAM_STREAMS: usize = 1500;
static ALL_JAM_STREAMS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
/// How often an open stream looks at the people without anything having changed (someone left quietly).
const PEOPLE_EVERY: std::time::Duration = std::time::Duration::from_secs(5);

/// An open live stream, counted until it's dropped.
struct JamStream(Arc<std::sync::atomic::AtomicUsize>);

impl Drop for JamStream {
    fn drop(&mut self) {
        use std::sync::atomic::Ordering::Relaxed;
        self.0.fetch_sub(1, Relaxed);
        ALL_JAM_STREAMS.fetch_sub(1, Relaxed);
    }
}

fn sse(out: &mut String, kind: &str, data: &Value) {
    out.push_str("event: ");
    out.push_str(kind);
    out.push_str("\ndata: ");
    out.push_str(&data.to_string()); // (one line: JSON as serde writes it has no newlines)
    out.push_str("\n\n");
}

/// The Jam's state as `/state` gives it, sent again whenever it changes: a pause or a seek reaches someone who
/// listens along at once, not at their next question. `ended` when the Jam is over. A guest who doesn't read what
/// they're sent is dropped, not kept for.
async fn events(
    State(st): State<Shared>,
    Path(token): Path<String>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    h: HeaderMap,
    Query(q): Query<StateQ>,
) -> Response {
    use std::sync::atomic::Ordering::Relaxed;
    if !exists(&st, &token) {
        return err(StatusCode::GONE, "This Jam has ended");
    }
    // (a stream that drops comes back after a few seconds: this is how often one address may open one)
    if limited(&st, &token, &format!("{} events", client_ip(&st.cfg, &h, peer)), 60) {
        return err(StatusCode::TOO_MANY_REQUESTS, "Slow down a little");
    }
    let counter = {
        let g = st.live.lock();
        let Some(j) = g.jams.get(&token) else { return err(StatusCode::GONE, "This Jam has ended") };
        j.streams_open.clone()
    };
    let (here, everywhere) = (counter.fetch_add(1, Relaxed), ALL_JAM_STREAMS.fetch_add(1, Relaxed));
    let ticket = JamStream(counter); // (counted until it's dropped, also when it's turned away just below)
    if here >= MAX_JAM_STREAMS || everywhere >= MAX_ALL_JAM_STREAMS {
        return err(StatusCode::TOO_MANY_REQUESTS, "Too many people are listening live");
    }
    let (tx, rx) = tokio::sync::mpsc::channel::<Bytes>(16);
    let _ = tx.try_send(Bytes::from_static(b"retry: 3000\n\n")); // at once: the page (and any proxy) knows it's open
    let guest: String = q.g.chars().take(40).collect();
    tokio::spawn(async move {
        let _ticket = ticket;
        let mut tick = st.live.subscribe();
        let (mut sent_rev, mut sent_people) = (u64::MAX, String::new());
        let mut next_alive = tokio::time::Instant::now() + st.live.keepalive();
        loop {
            let now = now_ms();
            let news = {
                let mut g = st.live.lock();
                end_forgotten(&mut g);
                match g.jams.get_mut(&token) {
                    None => None,
                    Some(j) => {
                        if let Some(me) = j.guests.get_mut(&guest) {
                            me.seen_ms = now; // here for as long as the stream is open
                        }
                        let people = j.people_mark(now);
                        let changed = j.rev != sent_rev || people != sent_people;
                        (sent_rev, sent_people) = (j.rev, people);
                        Some(changed.then(|| j.public(now, Some(guest.as_str()).filter(|g| !g.is_empty()))))
                    }
                }
            };
            let mut out = String::new();
            match news {
                None => {
                    sse(&mut out, "ended", &json!({}));
                    let _ = tx.try_send(Bytes::from(out));
                    return;
                }
                Some(Some(state)) => sse(&mut out, "state", &state),
                Some(None) => {}
            }
            if tokio::time::Instant::now() >= next_alive {
                out.push_str(": keep-alive\n\n");
                next_alive = tokio::time::Instant::now() + st.live.keepalive();
            }
            if !out.is_empty() && tx.try_send(Bytes::from(out)).is_err() {
                return; // gone, or too far behind to be worth keeping what's sent
            }
            let wake = (tokio::time::Instant::now() + PEOPLE_EVERY).min(next_alive);
            tokio::select! {
                r = tick.changed() => if r.is_err() { return },
                _ = tokio::time::sleep_until(wake) => {}
                _ = tx.closed() => return,
            }
        }
    });
    let body = axum::body::Body::from_stream(futures_util::stream::unfold(rx, |mut rx| async move {
        let b = rx.recv().await?;
        Some((Ok::<Bytes, std::convert::Infallible>(b), rx))
    }));
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/event-stream; charset=utf-8"),
            (header::CACHE_CONTROL, "no-cache, no-store, no-transform"),
            (header::HeaderName::from_static("x-accel-buffering"), "no"), // nginx: don't hold it back
        ],
        body,
    )
        .into_response()
}

/// The file of a song guests may hear now: the playing one, the next few (loaded ahead, so a change of song is on
/// time) and the last few that played. Any other song of the library isn't there for a guest, whatever its id.
async fn stream(
    State(st): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path((token, id)): Path<(String, String)>,
    req: axum::extract::Request,
) -> Response {
    if !token_ok(&token) || !id_ok(&id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    if !exists(&st, &token) {
        return err(StatusCode::GONE, "This Jam has ended");
    }
    let allowed = st.live.lock().jams.get(&token).map(|j| (j.listen, j.may_stream(&id)));
    match allowed {
        None => return err(StatusCode::GONE, "This Jam has ended"),
        Some((false, _)) => return err(StatusCode::FORBIDDEN, "The host hasn't turned on listening along"),
        Some((true, false)) => return StatusCode::NOT_FOUND.into_response(),
        Some((true, true)) => {}
    }
    // a player asks for a song in a few pieces (seeking, loading the next one ahead), and in Docker every guest has
    // one address (the proxy's, see client_ip): generous, but not a firehose
    if limited(&st, &token, &format!("{} stream", client_ip(&st.cfg, req.headers(), peer)), 600) {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    }
    let row: Option<(i64, String, String)> =
        sqlx::query_as("SELECT library_id, rel_path, content_type FROM track WHERE id = ? AND missing_since IS NULL")
            .bind(&id)
            .fetch_optional(&st.db)
            .await
            .ok()
            .flatten();
    let Some((lib, rel, content_type)) = row else { return StatusCode::NOT_FOUND.into_response() };
    let Some(path) = crate::library::track_path(&st.libs, lib, &rel).filter(|p| p.is_file()) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut fwd = axum::http::Request::builder().uri("/");
    for k in [header::RANGE, header::IF_RANGE] {
        if let Some(v) = req.headers().get(&k) {
            fwd = fwd.header(&k, v);
        }
    }
    let Ok(fwd) = fwd.body(axum::body::Body::empty()) else { return StatusCode::BAD_REQUEST.into_response() };
    use tower::ServiceExt;
    let resp = match tower_http::services::ServeFile::new(path).oneshot(fwd).await {
        Ok(r) => r,
        Err(never) => match never {},
    };
    let (mut parts, body) = resp.into_parts();
    if parts.status.is_success()
        && let Ok(v) = content_type.parse()
    {
        parts.headers.insert(header::CONTENT_TYPE, v);
    }
    // kept by the guest's own browser for the length of a Jam (the next song is loaded before it plays), by nobody else
    parts.headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=3600"));
    Response::from_parts(parts, axum::body::Body::new(body))
}

/// Where a guest who listens along is: the song, the position and the server's time it was that, whether it's
/// playing, buffering or paused, and how far from the host they measured themselves. The host and the other guests
/// see it (`people`). Said every few seconds; not said for 15 s, the guest is only "here".
async fn here(
    State(st): State<Shared>,
    Path(token): Path<String>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    h: HeaderMap,
    body: Bytes,
) -> Response {
    if !exists(&st, &token) {
        return err(StatusCode::GONE, "This Jam has ended");
    }
    if limited(&st, &token, &format!("{} here", client_ip(&st.cfg, &h, peer)), 600) {
        return err(StatusCode::TOO_MANY_REQUESTS, "Slow down a little");
    }
    if body.len() > 2048 {
        return err(StatusCode::PAYLOAD_TOO_LARGE, "Too big");
    }
    let Ok(Value::Object(b)) = serde_json::from_slice::<Value>(&body) else { return err(StatusCode::BAD_REQUEST, "Bad request") };
    let text = |k: &str, n: usize| b.get(k).and_then(Value::as_str).unwrap_or("").chars().take(n).collect::<String>();
    let num = |k: &str| b.get(k).and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)));
    let (guest, name, song) = (text("g", 40), text("n", 30), text("id", 64));
    if guest.is_empty() {
        return err(StatusCode::BAD_REQUEST, "Bad request");
    }
    let now = now_ms();
    let state = match b.get("state").and_then(Value::as_str) {
        Some(s @ ("playing" | "buffering" | "paused")) if id_ok(&song) => Some(s.to_string()),
        Some("off") | None => None, // stopped listening: only here
        _ => return err(StatusCode::BAD_REQUEST, "Bad request"),
    };
    let hearing = state.map(|state| live::Hearing {
        song,
        position_ms: num("positionMs").unwrap_or(0).clamp(0, 24 * 3600 * 1000),
        // (their idea of the server's clock: a moment either side of ours, never far)
        at_ms: num("at").unwrap_or(now).clamp(now - 10_000, now + 1000),
        state,
        diff_ms: num("diffMs").unwrap_or(0).clamp(-3_600_000, 3_600_000),
        said_ms: now,
    });
    let (owner, changed, new) = {
        let mut g = st.live.lock();
        let Some(j) = g.jams.get_mut(&token) else { return err(StatusCode::GONE, "This Jam has ended") };
        let new = j.see_guest(&guest, &name, now, MAX_GUESTS);
        let mut changed = false;
        if let Some(me) = j.guests.get_mut(&guest) {
            let before = me.hearing_at(now).cloned();
            // worth telling the others: started or stopped, another song or state, or not where they'd be by now
            changed = match (&before, &hearing) {
                (None, None) => false,
                (Some(a), Some(b)) => a.song != b.song || a.state != b.state || (a.position_at(now) - b.position_at(now)).abs() > 1500,
                _ => true,
            };
            me.hearing = hearing;
            if changed {
                j.people_changed();
            }
        }
        (j.owner_id.clone(), changed, new)
    };
    if changed || new {
        jam_changed(&st, &owner); // the host's app shows who is where (and every wait wakes: the guests' streams)
    }
    Json(json!({ "ok": true, "now": now })).into_response()
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct SearchQ {
    q: String,
    /// the asking friend's guest id
    g: String,
}

async fn search(
    State(st): State<Shared>,
    Path(token): Path<String>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    h: HeaderMap,
    Query(q): Query<SearchQ>,
) -> Response {
    if !exists(&st, &token) {
        return err(StatusCode::GONE, "This Jam has ended");
    }
    let ip = client_ip(&st.cfg, &h, peer);
    if limited(&st, &token, &ip, PER_ADDRESS) || limited(&st, &token, &friend_at(&ip, &q.g), 40) {
        return err(StatusCode::TOO_MANY_REQUESTS, "Slow down a little");
    }
    let text: String = q.q.trim().chars().take(100).collect();
    if text.chars().count() < 2 {
        return Json(json!({ "songs": [] })).into_response();
    }
    let owner = st.live.lock().jams.get(&token).map(|j| j.owner_id.clone()).unwrap_or_default();
    let songs = find_songs(&st, &owner, &text, 20).await;
    if let Some(j) = st.live.lock().jams.get_mut(&token) {
        j.covers.extend(songs.iter().filter_map(|s| s["cover"].as_str().map(String::from)));
    }
    (StatusCode::OK, [(header::CACHE_CONTROL, "no-store")], Json(json!({ "songs": songs }))).into_response()
}

/// Library songs that match what a guest typed, best first (for the guest pages): misspelt words and missing
/// accents are forgiven, as in the apps' search (`crate::search`).
/// `host`: whose library the guests search (the Jam's host, the playlist's owner).
pub async fn find_songs(st: &AppState, host: &str, text: &str, limit: i64) -> Vec<Value> {
    let mine = crate::shelf::Scope::of_user(&st.db, host).await.has(&st.db, crate::shelf::Kind::Song).await;
    let ids = crate::search::song_ids(st, text, limit.max(0) as usize, mine).await;
    if ids.is_empty() {
        return vec![];
    }
    let sql = format!(
        "SELECT t.id, t.title, t.artist_name, t.album_name, t.album_id, t.duration_ms FROM track t
         WHERE t.missing_since IS NULL AND t.id IN ({})",
        vec!["?"; ids.len()].join(",")
    );
    let mut qq = sqlx::query_as::<_, (String, String, String, String, String, i64)>(sqlx::AssertSqlSafe(sql));
    for id in &ids {
        qq = qq.bind(id);
    }
    let mut rows = qq.fetch_all(&st.db).await.unwrap_or_default();
    rows.sort_by_key(|r| ids.iter().position(|id| *id == r.0));
    rows.into_iter()
        .map(|(id, title, artist, album, cover, d)| {
            json!({ "id": id, "title": title, "artist": artist, "album": album, "cover": cover, "duration": d / 1000, "lookup": false })
        })
        .collect()
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct CoverQ {
    s: Option<String>,
}

async fn cover(State(st): State<Shared>, Path((token, id)): Path<(String, String)>, Query(q): Query<CoverQ>) -> Response {
    let allowed = exists(&st, &token) && st.live.lock().jams.get(&token).is_some_and(|j| j.covers.contains(&id));
    if !allowed || id.len() > 80 || !id.chars().all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c)) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let size = q.s.and_then(|s| s.parse::<u32>().ok()).filter(|s| *s <= 600).unwrap_or(300);
    match media::cover_for(&st, &id, Some(size)).await {
        Ok(Some(b)) => {
            (StatusCode::OK, [(header::CONTENT_TYPE, "image/jpeg"), (header::CACHE_CONTROL, "private, max-age=86400")], b)
                .into_response()
        }
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn action(
    State(st): State<Shared>,
    Path((token, kind)): Path<(String, String)>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    h: HeaderMap,
    body: Bytes,
) -> Response {
    if !["add", "move", "remove", "skip"].contains(&kind.as_str()) {
        return StatusCode::NOT_FOUND.into_response();
    }
    if !exists(&st, &token) {
        return err(StatusCode::GONE, "This Jam has ended");
    }
    let ip = client_ip(&st.cfg, &h, peer);
    if limited(&st, &token, &ip, PER_ADDRESS) {
        return err(StatusCode::TOO_MANY_REQUESTS, "Slow down a little");
    }
    if body.len() > 8192 {
        return err(StatusCode::PAYLOAD_TOO_LARGE, "Too big");
    }
    let Ok(Value::Object(b)) = serde_json::from_slice::<Value>(if body.is_empty() { b"{}" } else { &body }) else {
        return err(StatusCode::BAD_REQUEST, "Bad request");
    };
    if limited(&st, &token, &friend_at(&ip, b.get("g").and_then(Value::as_str).unwrap_or("")), 60) {
        return err(StatusCode::TOO_MANY_REQUESTS, "Slow down a little");
    }
    let by: String =
        b.get("by").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or("A guest").chars().take(30).collect();
    let sid = b.get("id").map(|v| match v {
        Value::String(s) => s.clone(),
        o => o.to_string(),
    });
    let cmd = match kind.as_str() {
        "add" => {
            let Some(id) = sid.filter(|s| id_ok(s)) else { return err(StatusCode::BAD_REQUEST, "Unknown song") };
            let known: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM track WHERE id = ? AND missing_since IS NULL")
                .bind(&id)
                .fetch_one(&st.db)
                .await
                .unwrap_or(0);
            if known == 0 {
                return err(StatusCode::BAD_REQUEST, "Unknown song");
            }
            json!({ "type": "add", "id": id, "by": by })
        }
        "move" | "remove" => {
            let num = |k: &str| b.get(k).and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())));
            let Some(a) = num("from").or_else(|| num("index")) else { return err(StatusCode::BAD_REQUEST, "Bad request") };
            let to = num("to").unwrap_or(a);
            let Some(id) = sid.filter(|s| id_ok(s)) else { return err(StatusCode::BAD_REQUEST, "Bad request") };
            if !(0..100_000).contains(&a) || !(0..100_000).contains(&to) {
                return err(StatusCode::BAD_REQUEST, "Bad request");
            }
            json!({ "type": kind, "id": id, "from": a, "to": to, "by": by })
        }
        _ => {
            let mut g = st.live.lock();
            let Some(j) = g.jams.get_mut(&token) else { return err(StatusCode::GONE, "This Jam has ended") };
            if now_ms() - j.last_skip_ms < 2000 {
                return Json(json!({ "ok": true })).into_response(); // two people tapping at once: one skip
            }
            j.last_skip_ms = now_ms();
            json!({ "type": "skip", "id": sid.unwrap_or_default().chars().take(64).collect::<String>(), "by": by })
        }
    };
    let owner = {
        let mut g = st.live.lock();
        let Some(j) = g.jams.get_mut(&token) else { return err(StatusCode::GONE, "This Jam has ended") };
        j.push(cmd);
        j.owner_id.clone()
    };
    jam_changed(&st, &owner);
    Json(json!({ "ok": true })).into_response()
}

/// Serve the guest listener until the program stops.
pub async fn serve(st: Arc<AppState>, addr: SocketAddr) -> anyhow::Result<()> {
    let listener = tokio::net::TcpListener::bind(addr).await?;
    tracing::info!(%addr, "Jam guest page listening");
    axum::serve(listener, router(st).into_make_service_with_connect_info::<SocketAddr>()).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{client_ip, trim_hits};
    use axum::http::HeaderMap;

    #[test]
    fn rate_tables_stay_small() {
        let now = 1_000_000;
        let mut m: std::collections::HashMap<String, Vec<i64>> = Default::default();
        for i in 0..5000 {
            m.insert(format!("a{i}"), vec![now - 1000 + i / 10]);
            trim_hits(&mut m, now, 500);
            assert!(m.len() <= 501);
        }
        assert!(m.contains_key("a4999"), "the latest stay");
        assert!(!m.contains_key("a0"), "the oldest go");
    }

    #[test]
    fn who_is_asking() {
        let local: std::net::SocketAddr = "127.0.0.1:5000".parse().unwrap();
        let far: std::net::SocketAddr = "198.51.100.7:5000".parse().unwrap();
        let cfg = crate::config::Config { trusted_proxies: vec!["172.30.0.1".into()], ..Default::default() };
        let mut h = HeaderMap::new();
        assert_eq!(client_ip(&cfg, &h, far), "198.51.100.7");
        assert_eq!(client_ip(&cfg, &h, local), "127.0.0.1");
        // the guest's own header, then what the proxy here added
        h.insert("x-forwarded-for", "1.2.3.4, 203.0.113.5".parse().unwrap());
        assert_eq!(client_ip(&cfg, &h, local), "203.0.113.5", "the proxy's address, not the one the guest made up");
        assert_eq!(client_ip(&cfg, &h, far), "198.51.100.7", "not through a proxy here: the header is the guest's own");
        // Docker's gateway, named in the settings
        let gateway: std::net::SocketAddr = "[::ffff:172.30.0.1]:5000".parse().unwrap();
        assert_eq!(client_ip(&cfg, &h, gateway), "203.0.113.5");
        assert_eq!(client_ip(&Default::default(), &h, gateway), "172.30.0.1", "not named: not believed");
        h.append("x-forwarded-for", "203.0.113.6".parse().unwrap());
        assert_eq!(client_ip(&cfg, &h, local), "203.0.113.6");
    }
}
