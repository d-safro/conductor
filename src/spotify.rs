//! Spotify sync (what spotify-sync + music-download did, in "songs" mode): every few hours your Spotify Liked Songs
//! and chosen playlists are read, and playlists of the same names here (marked "Synced from Spotify") are filled with
//! the songs you have, in Spotify's order; Liked Songs are hearted, until they're unliked there. Songs
//! you don't have are asked for (matched on Deezer by ISRC, then by name) and join their playlists when they arrive.
//!
//! The Spotify login (a public app's client id + refresh token; no secret) and the choices (Liked Songs on/off, which
//! playlists) come from spotify.py's files through `import-music-lookup`, and are kept in the `setting` table.

use std::{
    collections::HashSet,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use tracing::{info, warn};

use crate::{
    api::AppState,
    catalog,
    db::{self, now},
};

pub const MARK: &str = "Synced from Spotify";
const LIKED: &str = "Liked Songs";

fn http() -> reqwest::Client {
    reqwest::Client::builder().timeout(Duration::from_secs(30)).build().expect("http client")
}

async fn setting(st: &AppState, key: &str) -> Option<Value> {
    let v: Option<String> =
        sqlx::query_scalar("SELECT value FROM setting WHERE key = ?").bind(key).fetch_optional(&st.db).await.ok().flatten();
    v.and_then(|s| serde_json::from_str(&s).ok())
}

async fn set_setting(st: &AppState, key: &str, v: &Value) -> Result<()> {
    sqlx::query("INSERT OR REPLACE INTO setting (key, value) VALUES (?, ?)")
        .bind(key)
        .bind(v.to_string())
        .execute(&st.db)
        .await?;
    Ok(())
}

/// spotify.py's files (token.json, settings.json, songs.json) → Conductor. Returns (login found, songs mapped).
pub async fn import_from(st_db: &db::Db, dir: &std::path::Path, lib_id: Option<i64>) -> Result<(bool, usize)> {
    let mut login = false;
    if let Ok(t) = std::fs::read_to_string(dir.join("token.json")) {
        let t: Value = serde_json::from_str(&t).context("token.json")?;
        if let (Some(c), Some(r)) = (t["client_id"].as_str(), t["refresh_token"].as_str()) {
            let v = json!({ "client_id": c, "refresh_token": r });
            sqlx::query("INSERT OR REPLACE INTO setting (key, value) VALUES ('spotify_token', ?)")
                .bind(v.to_string())
                .execute(st_db)
                .await?;
            login = true;
        }
    }
    if let Ok(s) = std::fs::read_to_string(dir.join("settings.json")) {
        let s: Value = serde_json::from_str(&s).context("settings.json")?;
        let v = json!({ "liked": s["liked"].as_bool().unwrap_or(true), "playlists": s["playlists"].clone(), "mode": s["mode"].clone() });
        sqlx::query("INSERT OR REPLACE INTO setting (key, value) VALUES ('spotify_settings', ?)")
            .bind(v.to_string())
            .execute(st_db)
            .await?;
    }
    let mut mapped = 0;
    if let (Ok(s), Some(lib)) = (std::fs::read_to_string(dir.join("songs.json")), lib_id) {
        let songs: Value = serde_json::from_str(&s).context("songs.json")?;
        for (sid, e) in songs.as_object().into_iter().flatten() {
            let Some(rel) = e["rel"].as_str() else { continue };
            let tid: Option<String> = sqlx::query_scalar("SELECT id FROM track WHERE library_id = ? AND rel_path = ?")
                .bind(lib)
                .bind(rel.replace('\\', "/"))
                .fetch_optional(st_db)
                .await?;
            if let Some(t) = tid {
                sqlx::query("INSERT OR REPLACE INTO spotify_map (spotify_id, track_id) VALUES (?, ?)")
                    .bind(sid)
                    .bind(t)
                    .execute(st_db)
                    .await?;
                mapped += 1;
            }
        }
    }
    Ok((login, mapped))
}

pub struct Client {
    api: String,
    accounts: String,
    client_id: String,
    refresh: String,
    access: String,
}

impl Client {
    async fn token(&mut self, st: &AppState) -> Result<()> {
        let form =
            [("grant_type", "refresh_token"), ("refresh_token", self.refresh.as_str()), ("client_id", self.client_id.as_str())];
        let r = http().post(format!("{}/api/token", self.accounts)).form(&form).send().await?;
        if !r.status().is_success() {
            bail!("Spotify sign-in answered {} (sign in again with spotify.py export, then import-music-lookup)", r.status());
        }
        let t: Value = r.json().await?;
        self.access = t["access_token"].as_str().unwrap_or("").to_string();
        if let Some(new) = t["refresh_token"].as_str() {
            // Spotify may hand out a new refresh token: keep it
            self.refresh = new.to_string();
            set_setting(st, "spotify_token", &json!({ "client_id": self.client_id, "refresh_token": new })).await?;
        }
        Ok(())
    }

    pub(crate) async fn get(&self, url: &str) -> Result<Value> {
        let url = if url.starts_with("http") { url.to_string() } else { format!("{}{url}", self.api) };
        for _ in 0..5 {
            let r = http().get(&url).bearer_auth(&self.access).send().await?;
            if r.status().as_u16() == 429 {
                let wait =
                    r.headers().get("retry-after").and_then(|v| v.to_str().ok()).and_then(|v| v.parse().ok()).unwrap_or(5u64);
                // (Spotify can say a day: that's not waited out in here, with the sync standing still)
                if wait > 300 {
                    bail!("Spotify says to ask again in {} minutes", wait / 60);
                }
                tokio::time::sleep(Duration::from_secs(wait + 1)).await;
                continue;
            }
            if !r.status().is_success() {
                bail!("Spotify {url}: {}", r.status());
            }
            return Ok(r.json().await?);
        }
        bail!("Spotify keeps saying slow down for {url}")
    }

    pub(crate) async fn pages(&self, url: &str) -> Result<Vec<Value>> {
        let mut out = vec![];
        let mut next = Some(url.to_string());
        while let Some(u) = next {
            let page = self.get(&u).await?;
            out.extend(page["items"].as_array().cloned().unwrap_or_default());
            next = page["next"].as_str().map(String::from);
        }
        Ok(out)
    }
}

#[derive(Debug, Clone)]
struct Song {
    id: String,
    name: String,
    artists: Vec<String>,
    album: String,
    isrc: Option<String>,
    ms: i64,
    /// When it was liked on Spotify (Liked Songs only): its heart here gets the same time, so the hearted list
    /// (newest heart first) is in Spotify's order
    liked_at: Option<i64>,
}

fn song(t: &Value) -> Option<Song> {
    if t.is_null() || t["is_local"] == true || t["type"].as_str().is_some_and(|x| x != "track") {
        return None;
    }
    Some(Song {
        id: t["id"].as_str()?.to_string(),
        name: t["name"].as_str().unwrap_or("").to_string(),
        artists: t["artists"].as_array().into_iter().flatten().filter_map(|a| a["name"].as_str().map(String::from)).collect(),
        album: t["album"]["name"].as_str().unwrap_or("").to_string(),
        isrc: t["external_ids"]["isrc"].as_str().map(String::from),
        ms: t["duration_ms"].as_i64().unwrap_or(0),
        liked_at: None,
    })
}

/// Songs liked in the same second (an album's, together) would tie, and a tie has no order: each one gets a second
/// before the one above it, so the hearts run newest first exactly as Spotify lists them. Over all of them, also the
/// ones not here yet: such a song arrives with the time it will keep.
fn untie(liked: &mut [Song]) {
    let mut above: Option<i64> = None;
    for s in liked {
        if let (Some(a), Some(p)) = (s.liked_at, above)
            && a >= p
        {
            s.liked_at = Some(p - 1);
        }
        above = s.liked_at.or(above);
    }
}

/// Is a song sync has hearted no longer in Spotify's Liked Songs? Not when a liked song is known to be it, nor when one
/// that wasn't found here just now (`lost`, their title keys) may be it.
async fn unliked(db: impl sqlx::SqliteExecutor<'_>, id: &str, liked: &HashSet<&str>, lost: &HashSet<String>) -> Result<bool> {
    let known: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT t.title, m.spotify_id FROM track t LEFT JOIN spotify_map m ON m.track_id = t.id WHERE t.id = ? AND t.missing_since IS NULL")
            .bind(id)
            .fetch_all(db)
            .await?;
    // (no row: its file is away now)
    Ok(!known.is_empty()
        && known.iter().all(|(title, sid)| !sid.as_deref().is_some_and(|s| liked.contains(s)) && !lost.contains(&catalog::text::tk(title))))
}

/// Your copy of a Spotify song: the file it became before, else title + artist (+ length).
async fn find_local(st: &AppState, s: &Song) -> Option<String> {
    let known: Option<(String, String, String, i64)> = sqlx::query_as("SELECT m.track_id, t.title, t.album_name, t.duration_ms / 1000 FROM spotify_map m JOIN track t ON t.id = m.track_id WHERE m.spotify_id = ? AND t.missing_since IS NULL")
        .bind(&s.id)
        .fetch_optional(&st.db)
        .await
        .ok()
        .flatten();
    if let Some((id, title, album, secs)) = known {
        // (an older Conductor may have kept another version here, the plain one for the live one: that's looked up again)
        let other = catalog::text::tk(&title) == catalog::text::tk(&s.name)
            && catalog::text::same_recording((&s.name, &s.album, s.ms / 1000), (&title, &album, secs)).is_none();
        if !other {
            return Some(id);
        }
    }
    let artist = s.artists.first().cloned().unwrap_or_default();
    let found = catalog::find(st, &s.name, &artist, &s.album, Some(s.ms / 1000).filter(|x| *x > 0)).await?;
    let _ = sqlx::query("INSERT OR REPLACE INTO spotify_map (spotify_id, track_id) VALUES (?, ?)")
        .bind(&s.id)
        .bind(&found.id)
        .execute(&st.db)
        .await;
    Some(found.id)
}

/// Your copy of a song asked for before, once it's here.
async fn arrived(db: impl sqlx::SqliteExecutor<'_>, key: &str) -> Option<String> {
    sqlx::query_scalar("SELECT t.id FROM request r JOIN track t ON t.id = r.local_id WHERE r.key = ? AND t.missing_since IS NULL")
        .bind(key)
        .fetch_optional(db)
        .await
        .ok()
        .flatten()
}

/// The Deezer song for a Spotify song: by ISRC, else by name.
async fn deezer_key(st: &AppState, s: &Song) -> Option<String> {
    let artist = s.artists.first().cloned().unwrap_or_default();
    if let Some(isrc) = &s.isrc {
        let t = st.catalog.dz.get(&format!("track/isrc:{isrc}"), &[]).await;
        if t["id"].as_i64().is_some_and(|i| i > 0) {
            return Some(format!("dz-t-{}", t["id"]));
        }
    }
    let q = format!(r#"artist:"{artist}" track:"{}""#, catalog::text::clean_title(&s.name));
    let hit = st.catalog.dz.list("search/track", &[("q", &q), ("limit", "25")]).await;
    catalog::same_song(&hit, &s.name, &artist, &s.album, s.ms / 1000).map(|t| format!("dz-t-{}", t["id"]))
}

async fn playlist(st: &AppState, owner: &str, name: &str) -> Result<String> {
    let existing: Option<String> = sqlx::query_scalar(
        "SELECT id FROM playlist WHERE owner_id = ? AND comment = ? AND (name = ? OR name = ?) ORDER BY created_at LIMIT 1",
    )
    .bind(owner)
    .bind(MARK)
    .bind(name)
    .bind(format!("{name} (Spotify)"))
    .fetch_optional(&st.db)
    .await?;
    if let Some(id) = existing {
        return Ok(id);
    }
    let clash: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM playlist WHERE owner_id = ? AND name = ?")
        .bind(owner)
        .bind(name)
        .fetch_one(&st.db)
        .await?;
    let id = db::random_id();
    sqlx::query("INSERT INTO playlist (id, owner_id, name, comment, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?)")
        .bind(&id)
        .bind(owner)
        .bind(if clash > 0 { format!("{name} (Spotify)") } else { name.to_string() })
        .bind(MARK)
        .bind(now())
        .bind(now())
        .execute(&st.db)
        .await?;
    Ok(id)
}

async fn signed_in(st: &AppState, tok: &Value) -> Result<Client> {
    let mut c = Client {
        api: st.cfg.spotify_api_url.trim_end_matches('/').to_string(),
        accounts: st.cfg.spotify_accounts_url.trim_end_matches('/').to_string(),
        client_id: tok["client_id"].as_str().unwrap_or("").to_string(),
        refresh: tok["refresh_token"].as_str().unwrap_or("").to_string(),
        access: String::new(),
    };
    c.token(st).await?;
    Ok(c)
}

/// The Spotify account Spotify sync is signed in to (for imports), if any.
pub async fn client(st: &AppState) -> Result<Option<Client>> {
    match setting(st, "spotify_token").await {
        Some(tok) => Ok(Some(signed_in(st, &tok).await?)),
        None => Ok(None),
    }
}

/// A song of a list being synced: here, or asked for (its request).
enum Slot {
    Here(String),
    Coming(String),
}

/// One sync. Returns (lists, songs you have, songs asked for).
pub async fn sync_once(st: &AppState) -> Result<(usize, usize, usize)> {
    sync(st, false).await
}

/// `only_liked`: Liked Songs, and not the playlists.
async fn sync(st: &AppState, only_liked: bool) -> Result<(usize, usize, usize)> {
    let Some(tok) = setting(st, "spotify_token").await else { return Ok((0, 0, 0)) };
    let choices = setting(st, "spotify_settings").await.unwrap_or(json!({ "liked": true, "playlists": [] }));
    let Some(owner) = crate::listenbrainz::owner(st).await else { return Ok((0, 0, 0)) };
    let c = signed_in(st, &tok).await?;
    let wanted: Vec<String> =
        choices["playlists"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect();
    let mut lists: Vec<(String, Vec<Song>)> = vec![];
    let mut whole = true; // every liked song could be read
    if choices["liked"].as_bool().unwrap_or(true) {
        // newest liked at the top, each with when it was liked
        let items = c.pages("/me/tracks?limit=50").await?;
        whole = !items.is_empty() && items.iter().all(|i| i["track"].is_object());
        let mut liked: Vec<Song> = items
            .iter()
            .filter_map(|i| song(&i["track"]).map(|s| Song { liked_at: i["added_at"].as_str().and_then(db::parse_iso), ..s }))
            .collect();
        untie(&mut liked);
        lists.push((LIKED.into(), liked));
    }
    let theirs = if only_liked { vec![] } else { c.pages("/me/playlists?limit=50").await? };
    for p in theirs {
        let name = p["name"].as_str().unwrap_or("").to_string();
        if !wanted.contains(&name) {
            continue;
        }
        let id = p["id"].as_str().unwrap_or("");
        let items = match c.pages(&format!("/playlists/{id}/items?limit=100")).await {
            Ok(i) => i,
            Err(_) => match c.pages(&format!("/playlists/{id}/tracks?limit=100")).await {
                Ok(i) => i,
                Err(e) => {
                    warn!(playlist = %name, "Spotify playlist not read, left as it is: {e:#}");
                    continue;
                }
            },
        };
        lists.push((
            name,
            items.iter().filter_map(|i| song(if i["item"].is_object() { &i["item"] } else { &i["track"] })).collect(),
        ));
    }
    let (mut have_n, mut asked_n) = (0, 0);
    for (name, songs) in &lists {
        let pid = playlist(st, &owner, name).await?;
        let mut slots: Vec<(Slot, &Song)> = vec![];
        let mut lost: HashSet<String> = HashSet::new(); // the titles of those not here
        let failed = st.catalog.dz.failures();
        for s in songs {
            match find_local(st, s).await {
                Some(t) => slots.push((Slot::Here(t), s)),
                None => {
                    lost.insert(catalog::text::tk(&s.name)); // (until it turns out to be here)
                    if st.cfg.read_only {
                        continue;
                    }
                    let Some(key) = deezer_key(st, s).await else { continue };
                    // here already, but its own tags call it another version (whoever shared it tagged it): it's
                    // the one that came for this song, and stays in the list
                    if let Some(t) = arrived(&st.db, &key).await {
                        // (found by itself from now on, without Deezer)
                        sqlx::query("INSERT OR REPLACE INTO spotify_map (spotify_id, track_id) VALUES (?, ?)").bind(&s.id).bind(&t).execute(&st.db).await?;
                        slots.push((Slot::Here(t), s));
                    } else if catalog::ask_synced(st, &key, &owner, name == LIKED, s.liked_at, Some(&pid), None).await? {
                        slots.push((Slot::Coming(key), s));
                    }
                }
            }
        }
        let mut tx = st.db.begin().await?;
        sqlx::query("DELETE FROM playlist_entry WHERE playlist_id = ?").bind(&pid).execute(&mut *tx).await?;
        // looking them all up takes minutes: a song asked for that has arrived by now has its place too
        // (from here on nothing else writes: one that arrives next is added after this)
        let mut ids: Vec<String> = vec![];
        let mut liked_at: Vec<Option<i64>> = vec![]; // beside ids
        for (slot, s) in slots {
            let here = match slot {
                Slot::Here(t) => Some(t),
                Slot::Coming(key) => arrived(&mut *tx, &key).await,
            };
            match here {
                Some(t) if !ids.contains(&t) => {
                    ids.push(t);
                    liked_at.push(s.liked_at);
                }
                Some(_) => {}
                None => asked_n += 1,
            }
        }
        have_n += ids.len();
        for (i, id) in ids.iter().enumerate() {
            sqlx::query("INSERT INTO playlist_entry (playlist_id, position, track_id) VALUES (?, ?, ?)")
                .bind(&pid)
                .bind(i as i64)
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }
        sqlx::query("UPDATE playlist SET updated_at = ? WHERE id = ?").bind(now()).bind(&pid).execute(&mut *tx).await?;
        // shelf: the songs of a synced playlist are in its owner's library
        for id in &ids {
            sqlx::query(
                "INSERT OR IGNORE INTO user_track (user_id, track_id, added_at)
                 SELECT u.id, t.id, ?3 FROM track t JOIN user u ON u.id = ?1
                  WHERE t.id = ?2 AND t.missing_since IS NULL AND (u.library_mode = 'own' OR t.personal = 1)",
            )
            .bind(&owner)
            .bind(id)
            .bind(now())
            .execute(&mut *tx)
            .await?;
        }
        if name == LIKED {
            let given: HashSet<String> =
                sqlx::query_scalar("SELECT track_id FROM spotify_heart WHERE user_id = ?").bind(&owner).fetch_all(&mut *tx).await?.into_iter().collect();
            let hearted: HashSet<String> =
                sqlx::query_scalar("SELECT item_id FROM annotation WHERE user_id = ? AND item_kind = 'track' AND starred_at IS NOT NULL")
                    .bind(&owner)
                    .fetch_all(&mut *tx)
                    .await?
                    .into_iter()
                    .collect();
            for (id, at) in ids.iter().zip(&liked_at) {
                if given.contains(id) && !hearted.contains(id) {
                    continue; // hearted by a sync before, and taken off here since: it stays off
                }
                sqlx::query("INSERT OR IGNORE INTO spotify_heart (user_id, track_id) VALUES (?, ?)").bind(&owner).bind(id).execute(&mut *tx).await?;
                sqlx::query("INSERT OR IGNORE INTO annotation (user_id, item_kind, item_id) VALUES (?, 'track', ?)")
                    .bind(&owner)
                    .bind(id)
                    .execute(&mut *tx)
                    .await?;
                // Spotify's time when it says one (every sync: a song that arrived since, hearted then, moves to
                // its place), else the heart it has, else now
                sqlx::query("UPDATE annotation SET starred_at = COALESCE(?, starred_at, ?) WHERE user_id = ? AND item_kind = 'track' AND item_id = ?")
                    .bind(*at)
                    .bind(now())
                    .bind(&owner)
                    .bind(id)
                    .execute(&mut *tx)
                    .await?;
            }
            // no longer liked on Spotify: its heart goes here too, and liked there again it's a new one (not one whose
            // file is only away now, nor when Deezer or Spotify didn't answer in full: it may only not have been found).
            // A heart sync didn't give is yours, and stays
            let sure = whole && st.catalog.dz.failures() == failed;
            let liked: HashSet<&str> = songs.iter().map(|s| s.id.as_str()).collect();
            let mut off = 0;
            for id in given.iter().filter(|id| sure && !ids.contains(id)) {
                if !unliked(&mut *tx, id, &liked, &lost).await? {
                    continue;
                }
                sqlx::query("DELETE FROM spotify_heart WHERE user_id = ? AND track_id = ?").bind(&owner).bind(id).execute(&mut *tx).await?;
                off += sqlx::query("UPDATE annotation SET starred_at = NULL WHERE user_id = ? AND item_kind = 'track' AND item_id = ? AND starred_at IS NOT NULL")
                    .bind(&owner)
                    .bind(id)
                    .execute(&mut *tx)
                    .await?
                    .rows_affected();
            }
            if off > 0 {
                info!(songs = off, "no longer liked on Spotify: their hearts are taken off here");
            }
        }
        tx.commit().await?;
        st.live.playlist_changed(&owner, &pid, false);
        info!(playlist = %name, have = ids.len(), of = songs.len(), "Spotify playlist synced");
    }
    Ok((lists.len(), have_n, asked_n))
}

/// The top of Liked Songs (how many there are, the newest ones): another one than before when a song was liked, or one
/// was unliked. None: nothing to sync them for.
async fn liked_top(st: &AppState, login: &mut Option<(Client, Instant)>) -> Result<Option<Value>> {
    let choices = setting(st, "spotify_settings").await;
    if choices.is_some_and(|c| c["liked"] == false) || crate::listenbrainz::owner(st).await.is_none() {
        return Ok(None);
    }
    // (an access token is good for an hour)
    if login.as_ref().is_none_or(|(_, since)| since.elapsed() > Duration::from_secs(45 * 60)) {
        *login = client(st).await?.map(|c| (c, Instant::now()));
    }
    let Some((c, _)) = login else { return Ok(None) };
    let page = c.get("/me/tracks?limit=50").await?;
    let ids: Vec<&Value> = page["items"].as_array().into_iter().flatten().map(|i| &i["track"]["id"]).collect();
    Ok(Some(json!([page["total"], ids])))
}

/// What the worker knows between its rounds.
#[derive(Default)]
pub struct Rounds {
    login: Option<(Client, Instant)>,
    /// when everything was last synced
    full: Option<Instant>,
    /// the top of Liked Songs when they were last synced
    top: Option<Value>,
}

/// One round: everything when it's time for it, else your Liked Songs when they changed on Spotify. Returns what was
/// synced, if anything.
pub async fn round(st: &AppState, r: &mut Rounds) -> Result<Option<(usize, usize, usize)>> {
    let every = if st.cfg.slskd_fast_test { 2 } else { st.cfg.spotify_interval_hours.max(1) * 3600 };
    let due = r.full.is_none_or(|t| t.elapsed() >= Duration::from_secs(every));
    if st.cfg.spotify_check_minutes == 0 && !due {
        return Ok(None);
    }
    // read before the sync: what's liked while it runs is another top than this one
    let top = if st.cfg.spotify_check_minutes == 0 { None } else { liked_top(st, &mut r.login).await? };
    if !due && (top.is_none() || top == r.top) {
        return Ok(None);
    }
    let done = sync(st, !due).await?;
    r.top = top;
    if due {
        r.full = Some(Instant::now());
    }
    Ok(Some(done))
}

/// Every `spotify_interval_hours`, and for Liked Songs soon after they change (`spotify_check_minutes`).
pub async fn worker(st: Arc<AppState>) {
    if !st.cfg.spotify_sync {
        return;
    }
    let fast = st.cfg.slskd_fast_test;
    tokio::time::sleep(Duration::from_secs(if fast { 0 } else { 300 })).await;
    let mut rounds = Rounds::default();
    loop {
        let mut wait = match st.cfg.spotify_check_minutes {
            0 => 600,
            m => m * 60,
        };
        match round(&st, &mut rounds).await {
            Ok(None | Some((0, _, _))) => {}
            Ok(Some((lists, have, asked))) => info!(lists, have, asked, "Spotify sync done"),
            Err(e) => {
                warn!("Spotify sync: {e:#} (trying again in an hour)");
                rounds.login = None;
                wait = wait.max(3600);
            }
        }
        tokio::time::sleep(Duration::from_secs(if fast { 2 } else { wait })).await;
    }
}
