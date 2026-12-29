//! Encore's own calls (OpenSubsonic-style extensions), answered the way music-lookup answered them:
//! devices and remote control, sync, signing in with your phone, listening stats, real folders, and Jam (the app's
//! side; guests use the Jam listener, `crate::jam`).

use std::collections::{HashMap, HashSet};

use chrono::{Datelike, Duration as CDuration, Local, NaiveDate, TimeZone, Timelike};
use rand::Rng;
use serde_json::{Map, Value, json};

use super::{ApiError, Ctx, Reply, empty, ok};
use crate::{
    db,
    live::{self, Device, Pair, now_ms},
};

fn bad(msg: &str) -> ApiError {
    ApiError::new(10, msg)
}

fn clean(s: Option<&str>, n: usize) -> String {
    s.unwrap_or("").chars().filter(|c| !c.is_control()).take(n).collect()
}

fn json_param(c: &Ctx, k: &str) -> Option<Value> {
    c.p.get(k).and_then(|s| serde_json::from_str(s).ok())
}

fn device_id_ok(id: &str) -> bool {
    (8..=64).contains(&id.len()) && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

const MAX_STATE: usize = 64 * 1024;

fn listing(inner: &mut live::Inner, owner: &str) -> Vec<Value> {
    let now = now_ms();
    inner.devices.retain(|_, d| now - d.seen_ms < 24 * 3600 * 1000);
    let mut v: Vec<(bool, String, Value)> = inner
        .devices
        .iter()
        .filter(|((o, _), _)| o == owner)
        .map(|((_, id), d)| (now - d.seen_ms >= live::ONLINE_SECS * 1000, d.name.to_lowercase(), d.public(id, now)))
        .collect();
    v.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    v.into_iter().map(|x| x.2).collect()
}

// ── devices ──

pub async fn device_hello(c: &Ctx) -> Result<Reply, ApiError> {
    let id = c.p.get("id").unwrap_or("");
    if !device_id_ok(id) {
        return Err(bad("bad device id"));
    }
    let state = json_param(c, "state")
        .and_then(|v| v.as_object().cloned())
        .filter(|s| Value::Object(s.clone()).to_string().len() <= MAX_STATE);
    let devices = {
        let mut g = c.st.live.lock();
        let key = (c.user.id.clone(), id.to_string());
        if !g.devices.contains_key(&key) {
            // a new device: past the limit, the one heard from longest ago makes room
            let mine: Vec<(i64, String)> =
                g.devices.iter().filter(|((o, _), _)| *o == c.user.id).map(|((_, i), d)| (d.seen_ms, i.clone())).collect();
            if mine.len() >= live::MAX_DEVICES
                && let Some((_, oldest)) = mine.into_iter().min()
            {
                g.devices.remove(&(c.user.id.clone(), oldest));
            }
        }
        let d = g.devices.entry(key).or_insert_with(|| Device {
            name: "Encore".into(),
            kind: "phone".into(),
            client: String::new(),
            state: Map::new(),
            seen_ms: 0,
            cmds: vec![],
            seq: live::first_seq(),
            given: (0, 0),
        });
        d.name = Some(clean(c.p.get("name"), 60)).filter(|s| !s.is_empty()).unwrap_or_else(|| "Encore".into());
        let kind = c.p.get("kind").unwrap_or("phone");
        d.kind = if ["phone", "computer", "tablet"].contains(&kind) { kind.into() } else { "phone".into() };
        d.client = clean(Some(&c.client), 40);
        d.seen_ms = now_ms();
        if let Some(mut s) = state {
            s.insert("at".into(), d.seen_ms.into()); // (as in device_state: a playing song's place counts on from then)
            d.state = s;
        }
        listing(&mut g, &c.user.id)
    };
    devices_changed(c, id);
    ok(json!({ "devices": { "device": devices } }))
}

pub async fn device_state(c: &Ctx) -> Result<Reply, ApiError> {
    let id = c.p.get("id").unwrap_or("");
    let Some(Value::Object(mut state)) = json_param(c, "state") else { return Err(bad("state too big")) };
    if Value::Object(state.clone()).to_string().len() > MAX_STATE {
        return Err(bad("state too big"));
    }
    {
        let mut g = c.st.live.lock();
        let Some(d) = g.devices.get_mut(&(c.user.id.clone(), id.to_string())) else { return Err(gone()) };
        state.insert("at".into(), now_ms().into()); // server time, so devices with wrong clocks still compare
        d.state = state;
        d.seen_ms = now_ms();
    }
    devices_changed(c, id);
    empty()
}

/// The account's devices changed (`id` said hello, changed what it plays, or went): long-polls and event streams.
fn devices_changed(c: &Ctx, id: &str) {
    c.st.live.publish("devices", live::Audience::User(c.user.id.clone()), json!({ "device": id }));
}

fn gone() -> ApiError {
    ApiError::new(70, "No device or code like that (it may have gone)")
}

pub async fn device_list(c: &Ctx) -> Result<Reply, ApiError> {
    let devices = listing(&mut c.st.live.lock(), &c.user.id);
    ok(json!({ "devices": { "device": devices } }))
}

pub async fn device_command(c: &Ctx) -> Result<Reply, ApiError> {
    let target = c.p.get("target").unwrap_or("");
    let Some(Value::Object(cmd)) = json_param(c, "command") else { return Err(bad("bad command")) };
    if !cmd.get("type").is_some_and(Value::is_string) {
        return Err(bad("bad command"));
    }
    if Value::Object(cmd.clone()).to_string().len() > MAX_STATE {
        return Err(bad("command too big"));
    }
    let out = {
        let mut g = c.st.live.lock();
        let Some(d) = g.devices.get_mut(&(c.user.id.clone(), target.to_string())) else { return Err(gone()) };
        // (the time, not just one more: an app that changes accounts counts across both, and this device may have been
        // here longer than the last command it did for the other)
        d.seq = live::first_seq().max(d.seq + 1);
        let mut cmd = Value::Object(cmd);
        cmd["seq"] = d.seq.into();
        cmd["sender"] = c.p.get("id").unwrap_or("").into();
        cmd["at"] = now_ms().into();
        d.cmds.push(cmd);
        let n = d.cmds.len();
        if n > 100 {
            d.cmds.drain(..n - 100);
        }
        // and not more than MAX_CMD_BYTES waiting in all: the oldest go first
        let mut total: usize = d.cmds.iter().map(|x| x.to_string().len()).sum();
        while total > live::MAX_CMD_BYTES && d.cmds.len() > 1 {
            total -= d.cmds.remove(0).to_string().len();
        }
        json!({ "seq": d.seq, "online": now_ms() - d.seen_ms < live::ONLINE_SECS * 1000 })
    };
    c.st.live.publish_command(&c.user.id, target, json!({ "device": target, "seq": out["seq"] }));
    ok(json!({ "deviceCommand": out }))
}

/// Commands newer than `ack`, and the account's devices when one changed after `since` (ms). Waits up to `wait`
/// seconds for either. Also the device's heartbeat.
pub async fn device_poll(c: &Ctx) -> Result<Reply, ApiError> {
    let id = c.p.get("id").unwrap_or("").to_string();
    let ack = c.p.int("ack").unwrap_or(0);
    let since = c.p.int("since").unwrap_or(0);
    let wait = c.p.int("wait").unwrap_or(20).clamp(0, 25) as u64;
    let owner = c.user.id.clone();
    if !c.st.live.lock().devices.contains_key(&(owner.clone(), id.clone())) {
        return Err(gone());
    }
    let out =
        c.st.live
            .wait(wait, |g, last| {
                let key = (owner.clone(), id.clone());
                let Some(d) = g.devices.get_mut(&key) else { return Some(None) };
                d.seen_ms = now_ms();
                let new = d.commands_after(ack, d.seen_ms);
                let changed = g.devices.iter().any(|((o, did), x)| *o == owner && *did != id && x.state_at() > since);
                if new.is_empty() && !changed && !last {
                    return None;
                }
                Some(Some(json!({ "commands": new, "devices": listing(g, &owner), "now": now_ms() })))
            })
            .await;
    match out {
        Some(v) => ok(json!({ "devicePoll": v })),
        None => Err(gone()),
    }
}

pub async fn device_bye(c: &Ctx) -> Result<Reply, ApiError> {
    let id = c.p.get("id").unwrap_or("").to_string();
    let had = c.st.live.lock().devices.remove(&(c.user.id.clone(), id.clone())).is_some();
    if had {
        devices_changed(c, &id);
    } else {
        c.st.live.bump();
    }
    empty()
}

// ── sync: small values, newest wins ──

const MAX_SYNC_VALUE: usize = 64 * 1024;
const MAX_SYNC_KEYS: i64 = 60;

fn sync_key_ok(k: &str) -> bool {
    (1..=64).contains(&k.len()) && k.chars().all(|c| c.is_ascii_alphanumeric() || "_.:-".contains(c))
}

pub async fn sync_get(c: &Ctx) -> Result<Reply, ApiError> {
    let rows: Vec<(String, String, i64, String)> =
        sqlx::query_as("SELECT key, value_json, at, by_device FROM sync_kv WHERE user_id = ?")
            .bind(&c.user.id)
            .fetch_all(&c.st.db)
            .await?;
    let mut values = Map::new();
    for (k, v, at, by) in rows {
        values.insert(k, json!({ "value": serde_json::from_str::<Value>(&v).unwrap_or(Value::Null), "at": at, "by": by }));
    }
    ok(json!({ "sync": { "values": values } }))
}

pub async fn sync_set(c: &Ctx) -> Result<Reply, ApiError> {
    let key = c.p.get("key").unwrap_or("");
    if !sync_key_ok(key) {
        return Err(bad("bad key"));
    }
    let value = json_param(c, "value").unwrap_or(Value::Null);
    let text = value.to_string();
    if text.len() > MAX_SYNC_VALUE {
        return Err(bad("value too big"));
    }
    let now = now_ms();
    let at = c.p.int("at").unwrap_or(now).min(now + 60_000); // a clock far in the future can't win forever
    let by = clean(c.p.get("id"), 64);
    let cur: Option<(String, i64, String)> =
        sqlx::query_as("SELECT value_json, at, by_device FROM sync_kv WHERE user_id = ? AND key = ?")
            .bind(&c.user.id)
            .bind(key)
            .fetch_optional(&c.st.db)
            .await?;
    if cur.is_none() {
        let n: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM sync_kv WHERE user_id = ?").bind(&c.user.id).fetch_one(&c.st.db).await?;
        if n >= MAX_SYNC_KEYS {
            return Err(bad("too many keys"));
        }
    }
    let changed = cur.as_ref().is_none_or(|(_, cur_at, _)| at >= *cur_at);
    let out = if changed {
        sqlx::query(
            "INSERT INTO sync_kv (user_id, key, value_json, at, by_device) VALUES (?, ?, ?, ?, ?)
             ON CONFLICT(user_id, key) DO UPDATE SET value_json = excluded.value_json, at = excluded.at, by_device = excluded.by_device",
        )
        .bind(&c.user.id)
        .bind(key)
        .bind(&text)
        .bind(at)
        .bind(&by)
        .execute(&c.st.db)
        .await?;
        // the account's other devices fetch it at once (encore.events)
        c.st.live.publish("sync", live::Audience::User(c.user.id.clone()), json!({ "key": key, "by": by, "at": at }));
        json!({ "value": value, "at": at, "by": by })
    } else {
        let (v, a, b) = cur.unwrap();
        json!({ "value": serde_json::from_str::<Value>(&v).unwrap_or(Value::Null), "at": a, "by": b })
    };
    ok(json!({ "sync": { "value": out, "changed": changed } }))
}

// ── sign in with your phone ──

fn expire_pairs(g: &mut live::Inner) {
    let now = now_ms();
    g.pairs.retain(|_, p| now - p.created_ms < live::PAIR_SECS * 1000);
}

/// No login: the new device asks for a code to show.
pub async fn pair_start(st: &super::Shared, name: Option<&str>, ip: &str) -> Result<Value, ApiError> {
    let mut g = st.live.lock();
    expire_pairs(&mut g);
    if g.pairs.len() >= live::MAX_PAIRS || g.pairs.values().filter(|p| p.ip == ip).count() >= live::MAX_PAIRS_PER_IP {
        return Err(bad("Too many sign-ins waiting. Try again in a few minutes."));
    }
    let live_codes: HashSet<String> = g.pairs.values().map(|p| p.code.clone()).collect();
    let mut rng = rand::thread_rng();
    let code = loop {
        let c = format!("{:06}", rng.gen_range(0..1_000_000));
        if !live_codes.contains(&c) {
            break c;
        }
    };
    let token = format!("{}{}", db::random_id(), &db::random_id()[..8]);
    let name = Some(clean(name, 60)).filter(|s| !s.is_empty()).unwrap_or_else(|| "a computer".into());
    g.pairs.insert(token.clone(), Pair { code: code.clone(), ip: ip.to_string(), created_ms: now_ms(), name, login: None });
    Ok(json!({ "code": code, "token": token, "expires": live::PAIR_SECS }))
}

/// No login: the new device waits for the phone (once handed over, the code is gone).
pub async fn pair_poll(st: &super::Shared, token: &str, wait: u64) -> Result<Value, ApiError> {
    let token = token.to_string();
    st.live
        .wait(wait, |g, last| {
            expire_pairs(g);
            let Some(p) = g.pairs.get(&token) else {
                return Some(Err(ApiError::new(70, "This code has run out. Ask for a new one.")));
            };
            if let Some(login) = p.login.clone() {
                g.pairs.remove(&token);
                return Some(Ok(json!({ "status": "done", "login": login })));
            }
            if last { Some(Ok(json!({ "status": "waiting" }))) } else { None }
        })
        .await
}

/// Wrong sign-in codes one account may try per 15 minutes.
const PAIR_TRIES: usize = 10;

/// The phone (signed in) hands its login to the device showing `code`.
pub async fn pair_approve(c: &Ctx) -> Result<Reply, ApiError> {
    let code: String = c.p.get("code").unwrap_or("").chars().filter(char::is_ascii_digit).collect();
    let login = json_param(c, "login").unwrap_or(Value::Null);
    let field = |k: &str| login.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    if !field("user").eq_ignore_ascii_case(&c.user.name) || field("pass").is_empty() || field("server").is_empty() {
        return Err(bad("That isn't this account's login"));
    }
    // Wrong codes are counted per account, and a right one doesn't clear the count (anyone can ask for a code and
    // approve it), so codes can't be guessed in bulk.
    if c.st.login_fails.blocked("pair", &Default::default(), &c.user.id, PAIR_TRIES) {
        return Err(ApiError::new(10, "Too many wrong codes. Try again in a few minutes."));
    }
    let name = {
        let mut g = c.st.live.lock();
        expire_pairs(&mut g);
        let Some(p) = g.pairs.values_mut().find(|p| p.code == code && p.login.is_none()) else {
            drop(g);
            c.st.login_fails.failed("pair", &Default::default(), &c.user.id, true);
            return Err(ApiError::new(70, "That code isn't right, or it has run out. Check the code on the computer."));
        };
        let mut l = Map::new();
        for k in ["server", "user", "pass", "localAddress"] {
            l.insert(k.into(), field(k).chars().take(300).collect::<String>().into());
        }
        p.login = Some(Value::Object(l));
        p.name.clone()
    };
    c.st.live.bump();
    ok(json!({ "pair": { "name": name } }))
}

// ── listening stats ──

#[derive(sqlx::FromRow, Clone)]
struct StatSong {
    id: String,
    title: String,
    artist_id: String,
    artist_name: String,
    album_id: String,
    album_name: String,
    album_artist_id: String,
    album_artist_name: String,
    duration_ms: i64,
    year: Option<i64>,
    number: Option<i64>,
    disc: Option<i64>,
    suffix: String,
    bitrate: i64,
    rel_path: String,
    starred_at: Option<i64>,
    play_count: Option<i64>,
}

const STAT_SELECT: &str =
    "SELECT t.id, t.title, t.artist_id, t.artist_name, t.album_id, t.album_name, al.artist_id AS album_artist_id,
    al.artist_name AS album_artist_name, t.duration_ms, t.year, t.number, t.disc, t.suffix, t.bitrate, t.rel_path,
    an.starred_at, an.play_count
  FROM track t JOIN album al ON al.id = t.album_id
  LEFT JOIN annotation an ON an.user_id = ? AND an.item_kind = 'track' AND an.item_id = t.id";

fn stat_song(s: &StatSong, plays: i64) -> Value {
    let mut v = json!({
        "id": s.id, "title": s.title, "artist": s.artist_name, "artistId": s.artist_id, "album": s.album_name,
        "albumId": s.album_id, "duration": s.duration_ms / 1000, "year": s.year, "track": s.number, "coverArt": s.album_id,
        "isDir": false, "type": "music", "plays": plays, "suffix": s.suffix, "bitRate": s.bitrate,
    });
    if let Some(t) = s.starred_at {
        v["starred"] = db::iso(t).into();
    }
    v
}

/// How far back the stats go: 1000 years (or as many months or weeks).
const MAX_OFFSET: i64 = 1000;

/// [start, end) of this week / month / year (offset 1 = the one before), local time, in seconds. None when the
/// offset is negative or too far back.
fn period_range(period: &str, offset: i64) -> Option<(i64, i64)> {
    period_range_from(Local::now().date_naive(), period, offset)
}

fn period_range_from(today: NaiveDate, period: &str, offset: i64) -> Option<(i64, i64)> {
    if !(0..=MAX_OFFSET).contains(&offset) {
        return None;
    }
    let (start, end): (NaiveDate, NaiveDate) = match period {
        "week" => {
            let monday = today - CDuration::days(today.weekday().num_days_from_monday() as i64);
            let s = monday.checked_sub_signed(CDuration::try_weeks(offset)?)?;
            (s, s.checked_add_signed(CDuration::weeks(1))?)
        }
        "month" => {
            // months since year 0, so going back is one subtraction
            let n = today.year() as i64 * 12 + today.month0() as i64 - offset;
            let first = |n: i64| NaiveDate::from_ymd_opt(i32::try_from(n.div_euclid(12)).ok()?, n.rem_euclid(12) as u32 + 1, 1);
            (first(n)?, first(n + 1)?)
        }
        _ => {
            let y = i32::try_from(today.year() as i64 - offset).ok()?;
            (NaiveDate::from_ymd_opt(y, 1, 1)?, NaiveDate::from_ymd_opt(y.checked_add(1)?, 1, 1)?)
        }
    };
    let ts =
        |d: NaiveDate| Local.from_local_datetime(&d.and_hms_opt(0, 0, 0).unwrap()).earliest().map(|t| t.timestamp()).unwrap_or(0);
    Some((ts(start), ts(end)))
}

fn bad_offset() -> ApiError {
    bad("offset is too far back")
}

pub async fn listening_stats(c: &Ctx) -> Result<Reply, ApiError> {
    let period = match c.p.get("period").unwrap_or("month") {
        p @ ("week" | "month" | "year" | "all") => p,
        _ => "month",
    };
    let offset = c.p.int("offset").unwrap_or(0).max(0);
    ok(json!({ "listeningStats": compute_stats(c, period, offset).await? }))
}

async fn compute_stats(c: &Ctx, period: &str, offset: i64) -> Result<Value, ApiError> {
    let uid = &c.user.id;
    let mut counted: Vec<(StatSong, i64)> = vec![];
    let mut times: Vec<(i64, StatSong)> = vec![];
    let mut range = None;
    if period == "all" {
        let rows: Vec<StatSong> =
            sqlx::query_as(sqlx::AssertSqlSafe(format!("{STAT_SELECT} WHERE an.play_count > 0"))).bind(uid).fetch_all(&c.st.db).await?;
        counted = rows.into_iter().map(|s| (s.clone(), s.play_count.unwrap_or(0))).collect();
    } else {
        let (start, end) = period_range(period, offset).ok_or_else(bad_offset)?;
        range = Some((start, end));
        let rows: Vec<(i64, String)> = sqlx::query_as(
            "SELECT played_at, track_id FROM play WHERE user_id = ? AND played_at >= ? AND played_at < ? ORDER BY played_at",
        )
        .bind(uid)
        .bind(start)
        .bind(end)
        .fetch_all(&c.st.db)
        .await?;
        let ids: HashSet<&str> = rows.iter().map(|(_, id)| id.as_str()).collect();
        let songs = songs_by_id(c, ids.into_iter().collect()).await?;
        let mut n: HashMap<&str, i64> = HashMap::new();
        for (t, id) in &rows {
            if let Some(s) = songs.get(id) {
                *n.entry(id.as_str()).or_default() += 1;
                times.push((*t, s.clone()));
            }
        }
        counted = n.into_iter().map(|(id, k)| (songs[id].clone(), k)).collect();
    }
    let plays: i64 = counted.iter().map(|(_, n)| n).sum();
    let seconds: f64 = counted.iter().map(|(s, n)| *n as f64 * s.duration_ms as f64 / 1000.0).sum();
    // top artists and albums: (plays, seconds, a song of theirs)
    let mut artists: HashMap<String, (i64, f64, StatSong)> = HashMap::new();
    let mut albums: HashMap<String, (i64, f64, StatSong)> = HashMap::new();
    for (s, n) in &counted {
        let secs = *n as f64 * s.duration_ms as f64 / 1000.0;
        for (key, table) in [(s.artist_id.clone(), &mut artists), (s.album_id.clone(), &mut albums)] {
            let e = table.entry(key).or_insert((0, 0.0, s.clone()));
            e.0 += n;
            e.1 += secs;
        }
    }
    let mut top_songs = counted.clone();
    top_songs.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.title.cmp(&b.0.title)));
    let mut top_artists: Vec<_> = artists.values().collect();
    top_artists.sort_by_key(|a| std::cmp::Reverse(a.0));
    let mut top_albums: Vec<_> = albums.values().collect();
    top_albums.sort_by_key(|a| std::cmp::Reverse(a.0));
    let mut out = json!({
        "period": period, "offset": offset, "plays": plays, "minutes": (seconds / 60.0).round() as i64,
        "songs": counted.len(), "artistCount": artists.len(), "albumCount": albums.len(),
        "song": top_songs.iter().take(50).map(|(s, n)| stat_song(s, *n)).collect::<Vec<_>>(),
        "artist": top_artists.iter().take(30).map(|(n, sec, s)| json!({ "id": s.artist_id, "name": s.artist_name, "plays": n,
            "minutes": (sec / 60.0).round() as i64, "coverArt": s.artist_id })).collect::<Vec<_>>(),
        "album": top_albums.iter().take(30).map(|(n, sec, s)| json!({ "id": s.album_id, "name": s.album_name, "artist": s.album_artist_name,
            "artistId": s.album_artist_id, "plays": n, "minutes": (sec / 60.0).round() as i64, "coverArt": s.album_id, "year": s.year })).collect::<Vec<_>>(),
    });
    if let Some((start, end)) = range {
        out["from"] = (start * 1000).into();
        out["to"] = (end * 1000).into();
        let mut days: std::collections::BTreeMap<String, f64> = Default::default();
        let mut hours = [0f64; 24];
        for (t, s) in &times {
            let Some(dt) = Local.timestamp_opt(*t, 0).single() else { continue };
            let mins = s.duration_ms as f64 / 60_000.0;
            *days.entry(dt.format("%Y-%m-%d").to_string()).or_default() += mins;
            hours[dt.hour() as usize] += mins;
        }
        out["day"] = days.into_iter().map(|(d, m)| json!({ "date": d, "minutes": m.round() as i64 })).collect::<Vec<_>>().into();
        out["hour"] = hours.iter().map(|h| h.round() as i64).collect::<Vec<_>>().into();
        let before: HashSet<String> = sqlx::query_scalar(
            "SELECT DISTINCT t.artist_id FROM play p JOIN track t ON t.id = p.track_id WHERE p.user_id = ? AND p.played_at < ?",
        )
        .bind(uid)
        .bind(start)
        .fetch_all(&c.st.db)
        .await?
        .into_iter()
        .collect();
        let heard: HashSet<&String> = times.iter().map(|(_, s)| &s.artist_id).collect();
        out["newArtists"] = heard.iter().filter(|a| !before.contains(a.as_str())).count().into();
    }
    let since: Option<i64> =
        sqlx::query_scalar("SELECT MIN(played_at) FROM play WHERE user_id = ?").bind(uid).fetch_one(&c.st.db).await?;
    out["since"] = (since.unwrap_or(0) * 1000).into();
    Ok(out)
}

/// The year (or month) in review ("Your 2026"): the stats' totals and top 5s, plus top genres, the first song,
/// the longest run of days with music, the peak hour and discoveries (first heard in the period, 10+ plays in it).
pub async fn listening_review(c: &Ctx) -> Result<Reply, ApiError> {
    let period = if c.p.get("period") == Some("month") { "month" } else { "year" };
    let offset = c.p.int("offset").unwrap_or(0).max(0);
    let mut out = compute_stats(c, period, offset).await?;
    for k in ["song", "artist", "album"] {
        if let Some(a) = out[k].as_array_mut() {
            a.truncate(5);
        }
    }
    let (start, end) = period_range(period, offset).ok_or_else(bad_offset)?;
    let rows: Vec<(i64, String)> = sqlx::query_as(
        "SELECT played_at, track_id FROM play WHERE user_id = ? AND played_at >= ? AND played_at < ? ORDER BY played_at",
    )
    .bind(&c.user.id)
    .bind(start)
    .bind(end)
    .fetch_all(&c.st.db)
    .await?;
    let songs = songs_by_id(c, rows.iter().map(|(_, id)| id.as_str()).collect::<HashSet<_>>().into_iter().collect()).await?;
    let genres_of: HashMap<String, Option<String>> = {
        let mut m = HashMap::new();
        let ids: Vec<&String> = songs.keys().collect();
        for chunk in ids.chunks(400) {
            let sql = format!("SELECT id, genre FROM track WHERE id IN ({})", vec!["?"; chunk.len()].join(","));
            let mut q = sqlx::query_as::<_, (String, Option<String>)>(sqlx::AssertSqlSafe(sql.to_string()));
            for id in chunk {
                q = q.bind(*id);
            }
            m.extend(q.fetch_all(&c.st.db).await?);
        }
        m
    };
    let rows: Vec<(i64, &StatSong)> = rows.iter().filter_map(|(t, id)| songs.get(id).map(|s| (*t, s))).collect();
    let mut genres: HashMap<String, f64> = HashMap::new();
    for (_, s) in &rows {
        for g in crate::library::split_genres(&genres_of.get(&s.id).cloned().flatten().unwrap_or_default()) {
            *genres.entry(g).or_default() += s.duration_ms as f64 / 60_000.0;
        }
    }
    let mut genres: Vec<_> = genres.into_iter().collect();
    genres.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    out["genre"] =
        genres.iter().take(5).map(|(g, m)| json!({ "name": g, "minutes": m.round() as i64 })).collect::<Vec<_>>().into();
    out["firstSong"] = rows.first().map(|(_, s)| stat_song(s, 1)).unwrap_or(Value::Null);
    // the longest run of days in a row with music
    let days: std::collections::BTreeSet<NaiveDate> =
        rows.iter().filter_map(|(t, _)| Local.timestamp_opt(*t, 0).single().map(|d| d.date_naive())).collect();
    let (mut best, mut run, mut best_from, mut run_from, mut prev) = (0, 0, None, None, None::<NaiveDate>);
    for d in &days {
        if prev.is_some_and(|p| (*d - p).num_days() == 1) {
            run += 1;
        } else {
            run = 1;
            run_from = Some(*d);
        }
        if run > best {
            best = run;
            best_from = run_from;
        }
        prev = Some(*d);
    }
    out["streak"] = json!({ "days": best, "from": best_from.map(|d| d.format("%Y-%m-%d").to_string()) });
    // the busiest hour of the day, by unrounded listening time (the first of equals)
    let mut hours = [0f64; 24];
    for (t, s) in &rows {
        if let Some(dt) = Local.timestamp_opt(*t, 0).single() {
            hours[dt.hour() as usize] += s.duration_ms as f64;
        }
    }
    out["peakHour"] = if hours.iter().any(|h| *h > 0.0) {
        let top = hours.iter().cloned().fold(0.0, f64::max);
        hours.iter().position(|h| *h == top).into()
    } else {
        Value::Null
    };
    let heard_before: HashSet<String> =
        sqlx::query_scalar("SELECT DISTINCT track_id FROM play WHERE user_id = ? AND played_at < ?")
            .bind(&c.user.id)
            .bind(start)
            .fetch_all(&c.st.db)
            .await?
            .into_iter()
            .collect();
    let mut n: HashMap<&str, i64> = HashMap::new();
    for (_, s) in &rows {
        if !heard_before.contains(&s.id) {
            *n.entry(s.id.as_str()).or_default() += 1;
        }
    }
    let mut found: Vec<(&str, i64)> = n.into_iter().filter(|(_, k)| *k >= 10).collect();
    found.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    out["discoveryCount"] = found.len().into();
    out["discoveries"] = found.iter().take(10).map(|(id, k)| stat_song(&songs[*id], *k)).collect::<Vec<_>>().into();
    ok(json!({ "listeningReview": out }))
}

async fn songs_by_id(c: &Ctx, ids: Vec<&str>) -> Result<HashMap<String, StatSong>, ApiError> {
    let mut out = HashMap::new();
    for chunk in ids.chunks(400) {
        let marks = vec!["?"; chunk.len()].join(",");
        let sql = format!("{STAT_SELECT} WHERE t.id IN ({marks})");
        let mut q = sqlx::query_as::<_, StatSong>(sqlx::AssertSqlSafe(sql.to_string())).bind(&c.user.id);
        for id in chunk {
            q = q.bind(*id);
        }
        for s in q.fetch_all(&c.st.db).await? {
            out.insert(s.id.clone(), s);
        }
    }
    Ok(out)
}

/// The real folders on disk: what's directly in `path` ("" = the top).
pub async fn folder(c: &Ctx) -> Result<Reply, ApiError> {
    let path = c.p.get("path").unwrap_or("").trim_matches('/').to_string();
    let pre = if path.is_empty() { String::new() } else { format!("{path}/") };
    let pat = format!("{}%", pre.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
    let rows: Vec<StatSong> =
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "{STAT_SELECT} WHERE t.missing_since IS NULL AND {} AND t.rel_path LIKE ? ESCAPE '\\'",
            c.lists().track("t")
        )))
            .bind(&c.user.id)
            .bind(&pat)
            .fetch_all(&c.st.db)
            .await?;
    let mut dirs: HashMap<String, (i64, String)> = HashMap::new();
    let mut songs = vec![];
    for s in rows {
        let Some(rest) = s.rel_path.get(pre.len()..) else { continue };
        match rest.split_once('/') {
            Some((name, _)) => {
                let e = dirs.entry(name.to_string()).or_insert((0, s.album_id.clone()));
                e.0 += 1;
            }
            None => songs.push(s),
        }
    }
    songs.sort_by(|a, b| {
        (a.disc.unwrap_or(0), a.number.unwrap_or(0), &a.rel_path).cmp(&(b.disc.unwrap_or(0), b.number.unwrap_or(0), &b.rel_path))
    });
    let mut d: Vec<(String, i64, String)> = dirs.into_iter().map(|(n, (k, cov))| (n, k, cov)).collect();
    d.sort_by_key(|x| x.0.to_lowercase());
    ok(json!({ "folder": {
        "path": path,
        "dir": d.into_iter().map(|(name, count, cover)| json!({ "name": name, "path": format!("{pre}{name}"), "count": count, "coverArt": cover })).collect::<Vec<_>>(),
        "song": songs.iter().map(|s| stat_song(s, s.play_count.unwrap_or(0))).collect::<Vec<_>>(),
    } }))
}

// ── Jam: the app's side ──

fn jam_gone() -> ApiError {
    ApiError::new(70, "This Jam has ended")
}

/// What stands for the device of an app that doesn't say which one it is (an older Encore).
const SOME_DEVICE: &str = "-";

/// The device a call about a Jam comes from.
fn jam_device(c: &Ctx) -> &str {
    c.p.get("id").filter(|id| device_id_ok(id)).unwrap_or(SOME_DEVICE)
}

/// The user's Jam `token`, if it's on the device that asks. One whose device isn't known (started by an app that didn't
/// say, or before the server kept it) is on the first that says which it is.
fn jam_on<'a>(g: &'a mut live::Inner, c: &Ctx, token: &str) -> Option<&'a mut live::Jam> {
    crate::jam::end_forgotten(g);
    let device = jam_device(c);
    let j = g.jams.get_mut(token).filter(|j| j.owner_id == c.user.id)?;
    if j.host_device.is_empty() && device != SOME_DEVICE {
        j.host_device = device.into();
    }
    (j.host_device == device || j.host_device.is_empty()).then_some(j)
}

pub async fn jam_start(c: &Ctx) -> Result<Reply, ApiError> {
    let Some(base) = c.st.cfg.jam_public_url.clone().filter(|u| !u.is_empty()) else {
        return Err(ApiError::new(0, "Jam isn't set up on the server yet (jam_public_url)"));
    };
    let host = Some(clean(c.p.get("name"), 40)).filter(|s| !s.is_empty()).unwrap_or_else(|| c.user.name.clone());
    // guests hear the music on their own devices: the host's choice, said when starting (or again, to change it)
    let listen = c.p.bool("listen");
    let device = jam_device(c);
    let (token, listen, moved) = {
        let mut g = c.st.live.lock();
        crate::jam::end_forgotten(&mut g);
        if let Some(t) = c.p.get("token") {
            // about the Jam this device has, not a new start: it isn't taken back from the device it went on on
            jam_on(&mut g, c, t).ok_or_else(jam_gone)?;
        }
        // an app that doesn't say which device it is asks just this also when it's opened again with an Ensemble it once
        // had: it doesn't take one from a device that has it on
        let on = |j: &live::Jam| !["", SOME_DEVICE].contains(&j.host_device.as_str()) && now_ms() - j.seen_ms < live::JAM_ONLINE_SECS * 1000;
        if device == SOME_DEVICE && g.jams.values().any(|j| j.owner_id == c.user.id && on(j)) {
            return Err(ApiError::new(0, "Your Ensemble is on on another of your devices. End it there first, or update Encore here."));
        }
        let existing = g.jams.values().find(|j| j.owner_id == c.user.id).map(|j| j.token.clone()); // one Jam per account
        let token = existing.unwrap_or_else(|| format!("{}{}", db::random_id(), &db::random_id()[..8]));
        let j = g.jams.entry(token.clone()).or_insert_with(|| live::Jam {
            token: token.clone(),
            owner_id: c.user.id.clone(),
            host_name: host.clone(),
            host_device: Some(device).filter(|d| *d != SOME_DEVICE).unwrap_or("").into(),
            seq: live::first_seq(),
            ..Default::default()
        });
        // started on another device: it goes on there, with the same link, and is over on the one before (which hears
        // so when it next says or asks something). What friends did was for that one's queue.
        let moved = j.host_device != device && !(j.host_device.is_empty() && device == SOME_DEVICE);
        if moved {
            j.host_device = device.into();
            j.cmds.clear();
            if let Some(p) = j.state.get_mut("play").and_then(Value::as_object_mut) {
                p.insert("n".into(), 0.into()); // (its playheads count from 1: see said_earlier)
            }
        }
        j.seen_ms = now_ms();
        if let Some(l) = listen.filter(|l| *l != j.listen) {
            j.listen = l;
            j.rev += 1;
        }
        (token, j.listen, moved)
    };
    if moved {
        crate::jam::jam_changed(&c.st, &c.user.id);
    }
    c.st.live.bump(); // (guests already on the page hear that they may listen, or no longer)
    crate::jam::save(&c.st).await;
    ok(json!({ "jam": { "token": token, "url": format!("{}/jam/{token}", base.trim_end_matches('/')), "listen": listen, "now": now_ms() } }))
}

pub async fn jam_end(c: &Ctx) -> Result<Reply, ApiError> {
    let token = c.p.get("token").unwrap_or("").to_string();
    {
        let mut g = c.st.live.lock();
        // (from a device it's no longer on, it's over there already)
        let device = jam_device(c);
        let here = |j: &live::Jam| device == SOME_DEVICE || j.host_device.is_empty() || j.host_device == device;
        if g.jams.get(&token).is_some_and(|j| j.owner_id == c.user.id && here(j)) {
            g.jams.remove(&token);
        }
    }
    c.st.live.bump();
    crate::jam::save(&c.st).await;
    ok(json!({ "jam": {} }))
}

/// The server's clock (ms): the host's app asks a few times, keeps the answer that came back fastest, and tells
/// its playhead (`state.play.at` in jamState) in this clock, as the guests read it.
pub async fn jam_time(_c: &Ctx) -> Result<Reply, ApiError> {
    ok(json!({ "jam": { "now": now_ms() } }))
}

/// Whether the host's app said `new` before `cur`, the state it's to replace: two sent at once can arrive the other way
/// round. Told by both the playhead's number (`n`) and its time: an app that was opened again counts from 1 again, and
/// one that knows the server's clock better by now may say a time a little earlier.
fn said_earlier(new: &Map<String, Value>, cur: &Map<String, Value>) -> bool {
    let play = |s: &Map<String, Value>, k: &str| s.get("play").and_then(|p| p.get(k)).and_then(Value::as_i64);
    let before = |k: &str| matches!((play(new, k), play(cur, k)), (Some(a), Some(b)) if a < b);
    before("n") && before("at")
}

pub async fn jam_state(c: &Ctx) -> Result<Reply, ApiError> {
    let token = c.p.get("token").unwrap_or("");
    let mut state = json_param(c, "state").and_then(|v| v.as_object().cloned()).unwrap_or_default();
    let now = now_ms();
    // the playhead: a position and the server's time it was that. A time ahead of the clock would have every guest
    // play behind the host, so it's no later than now.
    if let Some(play) = state.get_mut("play").and_then(Value::as_object_mut) {
        let at = play.get("at").and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64))).unwrap_or(now);
        play.insert("at".into(), at.min(now + 250).into());
    }
    let save = {
        let mut g = c.st.live.lock();
        let Some(j) = jam_on(&mut g, c, token) else { return Err(jam_gone()) };
        j.seen_ms = now;
        if said_earlier(&state, &j.state) {
            return ok(json!({ "jam": { "now": now } }));
        }
        let mut songs: Vec<&Value> = vec![];
        if let Some(n) = state.get("now") {
            songs.push(n);
        }
        if let Some(Value::Array(q)) = state.get("queue") {
            songs.extend(q.iter());
        }
        for s in songs {
            if let Some(cv) = s.get("cover").and_then(Value::as_str) {
                j.covers.insert(cv.to_string());
            }
        }
        if j.covers.len() > 6000 {
            j.covers.clear();
        }
        // said again with every state, so a server that restarted (and kept the Jam, not this) knows
        let listen = state.get("listen").and_then(Value::as_bool).unwrap_or(j.listen);
        let save = listen != j.listen || now - j.saved_ms >= crate::jam::SAVE_EVERY_MS;
        j.listen = listen;
        j.state = state;
        j.allow_streams();
        j.rev += 1;
        save
    };
    c.st.live.bump(); // the guests' live streams send it on at once
    if save {
        crate::jam::save(&c.st).await;
    }
    ok(json!({ "jam": { "now": now } }))
}

pub async fn jam_poll(c: &Ctx) -> Result<Reply, ApiError> {
    let token = c.p.get("token").unwrap_or("").to_string();
    let ack = c.p.int("ack").unwrap_or(0);
    let wait = c.p.int("wait").unwrap_or(20).clamp(0, 25) as u64;
    // the people as the app last had them (`peopleRev` of an earlier answer): the wait ends when they change too
    let people = c.p.int("people");
    let out =
        c.st.live
            .wait(wait, |g, last| {
                let Some(j) = jam_on(g, c, &token) else { return Some(None) };
                let now = now_ms();
                j.seen_ms = now;
                let new = j.commands_after(ack);
                let people_news = people.is_some_and(|p| p != j.people_rev as i64);
                if new.is_empty() && !people_news && !last {
                    return None;
                }
                Some(Some(json!({ "commands": new, "guests": j.guest_count(now), "listen": j.listen, "now": now,
                                  "people": j.people(now, None), "peopleRev": j.people_rev })))
            })
            .await;
    match out {
        Some(v) => ok(json!({ "jam": v })),
        None => Err(jam_gone()),
    }
}

/// A scrobble is a play for the stats, unless the same song was logged by this user in the last 30 seconds.
pub async fn is_duplicate_play(c: &Ctx, track: &str, at: i64) -> Result<bool, ApiError> {
    let n: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM play WHERE user_id = ? AND track_id = ? AND played_at > ? AND played_at <= ?")
            .bind(&c.user.id)
            .bind(track)
            .bind(at - 30)
            .bind(at + 30)
            .fetch_one(&c.st.db)
            .await?;
    Ok(n > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn periods_far_back_are_refused_not_a_hang_or_panic() {
        let today = NaiveDate::from_ymd_opt(2026, 3, 18).unwrap();
        for p in ["week", "month", "year"] {
            assert!(period_range_from(today, p, i64::MAX).is_none(), "{p}");
            assert!(period_range_from(today, p, 300_000).is_none(), "{p}");
            assert!(period_range_from(today, p, 1_000_000_000_000_000).is_none(), "{p}");
            assert!(period_range_from(today, p, -1).is_none(), "{p}");
            assert!(period_range_from(today, p, MAX_OFFSET).is_some(), "{p}");
        }
        let day = |y, m, d| {
            let t = NaiveDate::from_ymd_opt(y, m, d).unwrap().and_hms_opt(0, 0, 0).unwrap();
            Local.from_local_datetime(&t).earliest().unwrap().timestamp()
        };
        assert_eq!(period_range_from(today, "month", 0), Some((day(2026, 3, 1), day(2026, 4, 1))));
        assert_eq!(period_range_from(today, "month", 3), Some((day(2025, 12, 1), day(2026, 1, 1))));
        assert_eq!(period_range_from(today, "month", 14), Some((day(2025, 1, 1), day(2025, 2, 1))));
        assert_eq!(period_range_from(today, "year", 1), Some((day(2025, 1, 1), day(2026, 1, 1))));
        assert_eq!(period_range_from(today, "week", 1), Some((day(2026, 3, 9), day(2026, 3, 16))));
    }
}
