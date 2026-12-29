//! AudioMuse-AI (optional; its analysis is an AI app, off unless set up): sound-alike songs and paths
//! between two sounds, and the read-only recommendation calls Encore makes at `/rest/audiomuse/<endpoint>`.
//! AudioMuse knows songs by the ids the server gave them (Navidrome's, kept by the import), so its answers map
//! straight onto the library. When it isn't set up or doesn't answer, Conductor's own analysis answers
//! (crate::audio, `audio_analysis`); when that hasn't analysed the song either, these say "not available" and apps
//! fall back.
//!
//! AudioMuse's API (as documented for its Jellyfin plugin): similar_tracks?item_id=&n=&eliminate_duplicates= → a list
//! of {item_id, title, author, distance}; find_path?start_song_id=&end_song_id=&max_steps= → {path: [...], total_distance}.

use std::sync::atomic::Ordering::Relaxed;

use axum::{
    body::{Body, to_bytes},
    extract::{Path, Request, State},
    http::{Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};

use super::{ApiError, Ctx, Reply, Shared, items, ok};
use crate::{auth::Credentials, db::now};

/// The recommendation calls an app may use (method, path under AudioMuse's /api/).
const ALLOWED: &[(&str, &str)] = &[
    ("GET", "similar_tracks"),
    ("GET", "sonic_fingerprint/generate"),
    ("GET", "similar_artists"),
    ("GET", "search_tracks"),
    ("GET", "find_path"),
    ("GET", "mood_centroids"),
    ("GET", "lyrics/axes"),
    ("POST", "alchemy"),
    ("POST", "clap/search"),
    ("POST", "lyrics/search/text"),
    ("POST", "lyrics/search/axes"),
    ("GET", "clap/top_queries"),
];
const AUTH_KEYS: &[&str] = &["u", "p", "t", "s", "apiKey", "c", "v", "f"];

fn client() -> reqwest::Client {
    reqwest::Client::builder().timeout(std::time::Duration::from_secs(120)).build().expect("http client")
}

fn json_err(code: StatusCode, msg: &str) -> Response {
    (code, [(header::CONTENT_TYPE, "application/json")], json!({ "error": msg }).to_string()).into_response()
}

/// `/rest/audiomuse/<endpoint>`: forwarded for a signed-in user, with AudioMuse's own token.
pub async fn passthrough(State(st): State<Shared>, Path(endpoint): Path<String>, req: Request) -> Response {
    let endpoint = endpoint.trim_matches('/').to_string();
    let method = req.method().clone();
    if !ALLOWED.contains(&(method.as_str(), endpoint.as_str())) {
        return json_err(StatusCode::NOT_FOUND, "not available");
    }
    let pairs: Vec<(String, String)> =
        req.uri().query().map(|q| form_urlencoded::parse(q.as_bytes()).into_owned().collect()).unwrap_or_default();
    let get = |k: &str| pairs.iter().find(|(a, _)| a == k).map(|(_, v)| v.as_str());
    let Some(base) = st.cfg.audiomuse_url.clone() else {
        return json_err(StatusCode::NOT_FOUND, "AudioMuse-AI isn't set up on this server");
    };
    let from = super::request_from(&st, &req);
    let creds = Credentials { u: get("u"), p: get("p"), t: get("t"), s: get("s"), api_key: get("apiKey") };
    match super::app_login(&st, &from, creds).await {
        Ok(_) => {}
        Err(None) => return json_err(StatusCode::TOO_MANY_REQUESTS, "Too many wrong passwords. Try again in a few minutes."),
        Err(Some(_)) => return json_err(StatusCode::UNAUTHORIZED, "wrong login"),
    }
    let rest: Vec<(String, String)> = pairs.iter().filter(|(k, _)| !AUTH_KEYS.contains(&k.as_str())).cloned().collect();
    let body =
        if method == Method::POST { to_bytes(req.into_body(), 1 << 20).await.unwrap_or_default() } else { Default::default() };
    let mut r = client()
        .request(method.clone(), format!("{}/api/{endpoint}", base.trim_end_matches('/')))
        .query(&rest)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(t) = &st.cfg.audiomuse_token {
        r = r.bearer_auth(t);
    }
    if method == Method::POST {
        r = r.body(body);
    }
    match r.send().await {
        Ok(resp) => {
            let code = StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
            let bytes = resp.bytes().await.unwrap_or_default();
            (code, [(header::CONTENT_TYPE, "application/json")], Body::from(bytes)).into_response()
        }
        Err(e) => json_err(StatusCode::BAD_GATEWAY, &format!("AudioMuse-AI isn't answering ({e})")),
    }
}

fn not_available() -> ApiError {
    ApiError {
        http: StatusCode::OK,
        ..ApiError::not_found("Sound-alike songs (this song hasn't been analysed yet)")
    }
}

/// How long AudioMuse gets to answer (a path takes it longer) before Conductor's own analysis does: an app gives up
/// after 20 to 30 s, and may make two of these calls in that time.
const WAIT_S: u64 = 8;
const PATH_WAIT_S: u64 = 20;
/// AudioMuse didn't answer in time: it isn't asked again for this long, so it holds up one song, not each of them.
const REST_S: i64 = 120;

/// AudioMuse's answer to one of these lookups (None when it isn't set up, or doesn't answer in time).
async fn ask(st: &super::AppState, endpoint: &str, q: &[(&str, String)]) -> Option<Value> {
    let base = st.cfg.audiomuse_url.clone()?;
    if now() < st.audiomuse_rests_until.load(Relaxed) {
        return None;
    }
    let is_path = endpoint == "find_path";
    let mut r = client()
        .get(format!("{}/api/{endpoint}", base.trim_end_matches('/')))
        .query(q)
        .timeout(std::time::Duration::from_secs(if is_path { PATH_WAIT_S } else { WAIT_S }));
    if let Some(t) = &st.cfg.audiomuse_token {
        r = r.bearer_auth(t);
    }
    let answer = async { r.send().await?.error_for_status()?.json().await };
    answer
        .await
        .inspect_err(|e: &reqwest::Error| {
            if e.is_timeout() && !is_path {
                tracing::warn!("AudioMuse-AI didn't answer within {WAIT_S} s; not asked again for {REST_S} s");
                st.audiomuse_rests_until.store(now() + REST_S, Relaxed);
            }
        })
        .ok()
}

/// Library songs that sound like this one: AudioMuse's, else from Conductor's own analysis (mostly the sound). None
/// when neither knows the song.
pub async fn similar_ids(st: &super::AppState, id: &str, n: usize) -> Option<Vec<String>> {
    either(st, id, n, crate::audio::SOUNDS_LIKE).await
}

/// The same for songs that go with this one (song radio): AudioMuse's, else the sound blended with which artists go
/// with which (crate::similar).
pub async fn similar_songs(st: &super::AppState, id: &str, n: usize) -> Option<Vec<String>> {
    either(st, id, n, crate::audio::GOES_WITH).await
}

async fn either(st: &super::AppState, id: &str, n: usize, sound: f32) -> Option<Vec<String>> {
    if let Some(ids) = audiomuse_ids(st, id, n).await.filter(|v| !v.is_empty()) {
        return Some(ids);
    }
    let found = crate::audio::sounds_like(st, id, n, sound).await?;
    Some(found.into_iter().map(|(id, _)| id).collect())
}

/// Library songs that sound like this one, by AudioMuse (None when it isn't set up or answering).
async fn audiomuse_ids(st: &super::AppState, id: &str, n: usize) -> Option<Vec<String>> {
    let v = ask(st, "similar_tracks", &[("item_id", id.to_string()), ("n", n.to_string()), ("eliminate_duplicates", "true".into())]).await?;
    Some(songs_in(&v).into_iter().map(|(id, _)| id).collect())
}

/// The list of songs in an AudioMuse answer (a list, or one under a usual key), as (id, distance).
fn songs_in(v: &Value) -> Vec<(String, Option<f64>)> {
    let list = match v {
        Value::Array(a) => a.clone(),
        Value::Object(o) => ["tracks", "path", "results", "similar_tracks", "items"]
            .iter()
            .find_map(|k| o.get(*k).and_then(Value::as_array).cloned())
            .unwrap_or_default(),
        _ => vec![],
    };
    list.iter()
        .filter_map(|x| {
            let id = x
                .get("item_id")
                .or(x.get("id"))
                .and_then(|i| i.as_str().map(String::from).or_else(|| i.as_i64().map(|n| n.to_string())))?;
            Some((id, x.get("distance").and_then(Value::as_f64)))
        })
        .collect()
}

/// The songs found, as the API shows them: the ones in the user's library.
async fn entries(c: &Ctx, found: Vec<(String, Option<f64>)>, skip: &[&str]) -> Vec<Value> {
    let mut out = vec![];
    for (id, dist) in found {
        if skip.contains(&id.as_str()) {
            continue;
        }
        if let Ok(t) = items::track(c, &id).await
            && (t.in_library || c.lists().is_all())
        {
            let mut e = json!({ "entry": items::song_json(&t) });
            if let Some(d) = dist {
                e["similarity"] = json!((1.0 - d).clamp(0.0, 1.0));
            }
            out.push(e);
        }
    }
    out
}

/// getSonicSimilarTracks?id=&count= → {"sonicMatch": [{"entry": song, "similarity": 0.9}, …]}: AudioMuse's, else
/// Conductor's own (crate::audio).
pub async fn similar(c: &Ctx) -> Result<Reply, ApiError> {
    let id = c.p.req("id")?.to_string();
    let count = c.p.int("count").unwrap_or(50).clamp(1, 500);
    let wider = items::wider(c, count as usize);
    if let Some(v) =
        ask(&c.st, "similar_tracks", &[("item_id", id.clone()), ("n", wider.to_string()), ("eliminate_duplicates", "true".into())]).await
    {
        let mut list = entries(c, songs_in(&v), &[&id]).await;
        list.truncate(count as usize);
        if !list.is_empty() {
            return ok(json!({ "sonicMatch": list }));
        }
    }
    let found = crate::audio::sounds_like(&c.st, &id, wider, crate::audio::SOUNDS_LIKE)
        .await
        .ok_or_else(not_available)?;
    let mut list = entries(c, found.into_iter().map(|(x, s)| (x, Some(1.0 - s as f64))).collect(), &[&id]).await;
    list.truncate(count as usize);
    if list.is_empty() {
        return Err(not_available());
    }
    ok(json!({ "sonicMatch": list }))
}

/// findSonicPath?startSongId=&endSongId=&count= → {"sonicPath": [{"entry": song}, …]}: AudioMuse's, else Conductor's
/// own (crate::audio).
pub async fn path(c: &Ctx) -> Result<Reply, ApiError> {
    let (a, b) = (c.p.req("startSongId")?.to_string(), c.p.req("endSongId")?.to_string());
    let count = c.p.int("count").unwrap_or(25).clamp(2, 200);
    if let Some(v) =
        ask(&c.st, "find_path", &[("start_song_id", a.clone()), ("end_song_id", b.clone()), ("max_steps", count.to_string())]).await
    {
        let list = entries(c, songs_in(&v), &[]).await;
        if !list.is_empty() {
            return ok(json!({ "sonicPath": list }));
        }
    }
    let found = crate::audio::path(&c.st, &a, &b, count as usize).await.ok_or_else(not_available)?;
    ok(json!({ "sonicPath": entries(c, found.into_iter().map(|x| (x, None)).collect(), &[]).await }))
}
