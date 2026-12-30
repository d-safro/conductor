//! ListenBrainz: your plays are sent there (as Navidrome did; it's what its recommendations are made from), and its
//! playlists made for you become discovery playlists (what Explo did): "Weekly Exploration", "Weekly Jams",
//! "Daily Jams". Songs you have go straight in; songs you don't are downloaded into Discovery/ and join the playlist
//! as they arrive. When the next list comes, last time's songs nobody kept (heart, rate 4+, or add to another
//! playlist) are deleted, unless another discovery playlist still has them; kept ones move to Songs/.

use std::{sync::Arc, time::Duration};

use anyhow::{Result, bail};
use serde_json::Value;
use tracing::{info, warn};

use crate::{
    api::AppState,
    catalog::{self, trial},
    db::{self, now},
};

pub const FOLDER: &str = "Discovery";

fn http() -> reqwest::Client {
    reqwest::Client::builder().timeout(Duration::from_secs(30)).build().expect("http client")
}

fn title_of(kind: &str) -> &'static str {
    match kind {
        "weekly-jams" => "Weekly Jams",
        "daily-jams" => "Daily Jams",
        _ => "Weekly Exploration",
    }
}

/// The Conductor user whose plays are sent and who owns the discovery playlists.
pub async fn owner(st: &AppState) -> Option<String> {
    match &st.cfg.listenbrainz_for {
        Some(name) => {
            sqlx::query_scalar("SELECT id FROM user WHERE name = ?").bind(name).fetch_optional(&st.db).await.ok().flatten()
        }
        None => sqlx::query_scalar("SELECT id FROM user WHERE is_admin = 1 ORDER BY created_at LIMIT 1")
            .fetch_optional(&st.db)
            .await
            .ok()
            .flatten(),
    }
}

// ── discovery playlists ──

async fn lb_get(st: &AppState, path: &str) -> Result<Value> {
    let mut r = http().get(format!("{}/1/{path}", st.cfg.listenbrainz_url.trim_end_matches('/')));
    if let Some(t) = &st.cfg.listenbrainz_token {
        r = r.header("Authorization", format!("Token {t}"));
    }
    let r = r.send().await?;
    if !r.status().is_success() {
        bail!("ListenBrainz answered {}", r.status());
    }
    Ok(r.json().await?)
}

/// A song of a ListenBrainz list: title, artist, album, seconds.
type Listed = (String, String, String, i64);

/// The newest ListenBrainz playlist made for the user of this kind: (its id, its songs).
async fn newest(st: &AppState, lb_user: &str, kind: &str) -> Result<Option<(String, Vec<Listed>)>> {
    let list = lb_get(st, &format!("user/{lb_user}/playlists/createdfor?count=100")).await?;
    let want = title_of(kind).to_lowercase();
    let mut best: Option<(String, String)> = None; // (date, id)
    for p in list["playlists"].as_array().into_iter().flatten() {
        let p = &p["playlist"];
        let title = p["title"].as_str().unwrap_or("").to_lowercase();
        if !title.starts_with(&want) {
            continue;
        }
        let id = p["identifier"].as_str().unwrap_or("").rsplit('/').next().unwrap_or("").to_string();
        let date = p["date"].as_str().unwrap_or("").to_string();
        if !id.is_empty() && best.as_ref().is_none_or(|(d, _)| date > *d) {
            best = Some((date, id));
        }
    }
    let Some((_, id)) = best else { return Ok(None) };
    let pl = lb_get(st, &format!("playlist/{id}")).await?;
    let tracks = pl["playlist"]["track"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|t| {
            (
                t["title"].as_str().unwrap_or("").to_string(),
                t["creator"].as_str().unwrap_or("").to_string(),
                t["album"].as_str().unwrap_or("").to_string(),
                t["duration"].as_i64().unwrap_or(0) / 1000,
            )
        })
        .filter(|t| !t.0.is_empty())
        .collect();
    Ok(Some((id, tracks)))
}

async fn playlist_for(st: &AppState, kind: &str, owner: &str) -> Result<String> {
    let id: Option<String> =
        sqlx::query_scalar("SELECT d.playlist_id FROM discovery d JOIN playlist p ON p.id = d.playlist_id WHERE d.kind = ?")
            .bind(kind)
            .fetch_optional(&st.db)
            .await?;
    if let Some(id) = id {
        return Ok(id);
    }
    let id = db::random_id();
    sqlx::query("INSERT INTO playlist (id, owner_id, name, comment, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?)")
        .bind(&id)
        .bind(owner)
        .bind(title_of(kind))
        .bind("From ListenBrainz. Songs you don't keep (heart, rate 4+ or add to another playlist) go when the next list comes.")
        .bind(now())
        .bind(now())
        .execute(&st.db)
        .await?;
    sqlx::query("INSERT OR REPLACE INTO discovery (kind, playlist_id) VALUES (?, ?)")
        .bind(kind)
        .bind(&id)
        .execute(&st.db)
        .await?;
    Ok(id)
}

enum LookedUp {
    /// your copy of it
    Mine(String),
    /// Deezer's id for it
    Deezer(String),
    Unknown,
    /// Deezer didn't answer: to be asked again
    NoAnswer,
}

/// `silent`: how many songs in a row Deezer hasn't answered about (after a few it isn't asked about the rest).
async fn look_up(st: &AppState, song: &Listed, silent: &mut u32) -> LookedUp {
    let (title, artist, album, secs) = song;
    if let Some(mine) = catalog::find(st, title, artist, album, Some(*secs).filter(|s| *s > 0)).await {
        return LookedUp::Mine(mine.id);
    }
    if *silent >= 3 {
        return LookedUp::NoAnswer;
    }
    let found = on_deezer(st, title, artist).await;
    *silent = if matches!(found, LookedUp::NoAnswer) { *silent + 1 } else { 0 };
    found
}

async fn on_deezer(st: &AppState, title: &str, artist: &str) -> LookedUp {
    let mut answered = true;
    for (path, q) in [("search/track", format!(r#"artist:"{artist}" track:"{title}""#)), ("search", format!("{artist} {title}"))] {
        let Some(hits) = st.catalog.dz.try_list(path, &[("q", &q), ("limit", "1")]).await else {
            answered = false;
            continue;
        };
        if let Some(t) = hits.first() {
            if catalog::text::same_artist(artist, t["artist"]["name"].as_str().unwrap_or("")) {
                return LookedUp::Deezer(format!("dz-t-{}", t["id"]));
            }
            break;
        }
    }
    if answered { LookedUp::Unknown } else { LookedUp::NoAnswer }
}

/// Ask for a list's song. False: Deezer doesn't answer about it (to be asked again).
async fn ask(st: &AppState, key: &str, owner: &str, pid: &str) -> Result<bool> {
    // filed into Discovery/ from the start (set afterwards, a quick download could land in Songs/ and stay)
    Ok(catalog::ask_synced(st, key, owner, false, None, Some(pid), Some(FOLDER)).await? || catalog::can_ask(st, key).await?)
}

/// The songs of a list filled earlier that Deezer couldn't be asked about then: they join it now. (The rest of the
/// playlist is left as it is by now.)
async fn ask_missed(st: &AppState, kind: &str, pid: &str, owner: &str) -> Result<()> {
    let raw: String = sqlx::query_scalar("SELECT missed_json FROM discovery WHERE kind = ?").bind(kind).fetch_one(&st.db).await?;
    let missed: Vec<Listed> = serde_json::from_str(&raw).unwrap_or_default();
    if missed.is_empty() {
        return Ok(());
    }
    let (mut still, mut silent) = (vec![], 0);
    for t in &missed {
        match look_up(st, t, &mut silent).await {
            LookedUp::Mine(id) => {
                sqlx::query(
                    "INSERT INTO playlist_entry (playlist_id, position, track_id)
                     SELECT ?1, (SELECT COALESCE(MAX(position) + 1, 0) FROM playlist_entry WHERE playlist_id = ?1), ?2
                     WHERE NOT EXISTS (SELECT 1 FROM playlist_entry WHERE playlist_id = ?1 AND track_id = ?2)",
                )
                .bind(pid)
                .bind(id)
                .execute(&st.db)
                .await?;
                st.live.playlist_changed(owner, pid, false);
            }
            LookedUp::Deezer(key) if ask(st, &key, owner, pid).await? => {}
            LookedUp::Unknown => {}
            _ => still.push(t),
        }
    }
    sqlx::query("UPDATE discovery SET missed_json = ? WHERE kind = ?")
        .bind(serde_json::to_string(&still)?)
        .bind(kind)
        .execute(&st.db)
        .await?;
    info!(playlist = title_of(kind), asked = missed.len() - still.len(), "songs Deezer couldn't be asked about before");
    Ok(())
}

/// Fill one discovery playlist from the newest ListenBrainz list (when it's a new one).
pub async fn refresh(st: &AppState, kind: &str) -> Result<()> {
    let (Some(lb_user), Some(owner)) = (st.cfg.listenbrainz_user.clone(), owner(st).await) else { return Ok(()) };
    let Some((source, tracks)) = newest(st, &lb_user, kind).await? else { return Ok(()) };
    let pid = playlist_for(st, kind, &owner).await?;
    let last: String = sqlx::query_scalar("SELECT source FROM discovery WHERE kind = ?").bind(kind).fetch_one(&st.db).await?;
    if last == source {
        return ask_missed(st, kind, &pid, &owner).await;
    }
    let mut have = vec![];
    let mut wanted = vec![];
    let (mut missed, mut silent) = (vec![], 0);
    sqlx::query("DELETE FROM request_want WHERE playlist_id = ?").bind(&pid).execute(&st.db).await?;
    for t in &tracks {
        match look_up(st, t, &mut silent).await {
            LookedUp::Mine(id) => have.push(id),
            LookedUp::Deezer(key) => wanted.push((key, t)),
            LookedUp::Unknown => {}
            LookedUp::NoAnswer => missed.push(t),
        }
    }
    // the songs you have go in first; only then are the others asked for. (Asked for first, one could arrive and
    // join the playlist before it was filled, and the filling dropped it again, or put it in the same place as
    // another song.)
    let mut tx = st.db.begin().await?;
    sqlx::query("DELETE FROM playlist_entry WHERE playlist_id = ?").bind(&pid).execute(&mut *tx).await?;
    for (i, id) in have.iter().enumerate() {
        sqlx::query("INSERT INTO playlist_entry (playlist_id, position, track_id) VALUES (?, ?, ?)")
            .bind(&pid)
            .bind(i as i64)
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query("UPDATE playlist SET updated_at = ? WHERE id = ?").bind(now()).bind(&pid).execute(&mut *tx).await?;
    tx.commit().await?;
    st.live.playlist_changed(&owner, &pid, false);
    // last time's songs you didn't keep go (unless another discovery playlist still has them); kept ones move into Songs
    clean_up(st).await?;
    let mut asked = 0;
    for (key, t) in &wanted {
        if ask(st, key, &owner, &pid).await? {
            asked += 1;
        } else {
            missed.push(t);
        }
    }
    sqlx::query("UPDATE discovery SET source = ?, filled_at = ?, missed_json = ? WHERE kind = ?")
        .bind(&source)
        .bind(now())
        .bind(serde_json::to_string(&missed)?)
        .bind(kind)
        .execute(&st.db)
        .await?;
    info!(playlist = title_of(kind), have = have.len(), asked, missed = missed.len(), "discovery playlist filled from ListenBrainz");
    Ok(())
}

/// Discovery songs that arrived: kept ones (hearted or rated 4+ by anyone, in a playlist of someone's own, not a
/// discovery one or one of Conductor's mixes) move into Songs; the rest are deleted (only ever inside Discovery/), once
/// no discovery playlist has them.
async fn clean_up(st: &AppState) -> Result<()> {
    let rows: Vec<(String, String, Option<String>)> =
        sqlx::query_as("SELECT key, local_id, rel FROM request WHERE folder = ? AND local_id IS NOT NULL")
            .bind(FOLDER)
            .fetch_all(&st.db)
            .await?;
    let mut changed = false;
    for (key, local, rel) in rows {
        let liked: i64 = sqlx::query_scalar(
            "SELECT (SELECT COUNT(*) FROM annotation WHERE item_kind = 'track' AND item_id = ? AND (starred_at IS NOT NULL OR rating >= 4))
                  + (SELECT COUNT(*) FROM playlist_entry WHERE track_id = ? AND playlist_id NOT IN (SELECT playlist_id FROM discovery)
                       AND playlist_id NOT IN (SELECT playlist_id FROM mix_playlist)
                       AND playlist_id NOT IN (SELECT value FROM setting WHERE key LIKE 'trial_playlist:%'))",
        )
        .bind(&local)
        .bind(&local)
        .fetch_one(&st.db)
        .await?;
        let listed: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM playlist_entry WHERE track_id = ? AND playlist_id IN (SELECT playlist_id FROM discovery)",
        )
        .bind(&local)
        .fetch_one(&st.db)
        .await?;
        if liked > 0 {
            let new_rel = trial::move_into_songs(st, &local, rel.as_deref().unwrap_or(""), FOLDER).await?;
            sqlx::query("UPDATE request SET folder = 'Songs', rel = ?, kept_at = ? WHERE key = ?")
                .bind(new_rel)
                .bind(now())
                .bind(&key)
                .execute(&st.db)
                .await?;
        } else if listed > 0 {
            continue; // still in this or another discovery playlist
        } else {
            trial::delete_inside(st, rel.as_deref(), FOLDER).await;
            sqlx::query("DELETE FROM request WHERE key = ?").bind(&key).execute(&st.db).await?;
        }
        changed = true;
    }
    if changed {
        crate::library::scan(&st.db, &st.libs, &st.scan, false).await?;
    }
    Ok(())
}

/// Hourly: fill discovery playlists when new lists are out. (Plays are sent by `scrobble`.)
pub async fn worker(st: Arc<AppState>) {
    if st.cfg.listenbrainz_user.is_none() && st.cfg.listenbrainz_token.is_none() {
        return;
    }
    loop {
        if !st.cfg.read_only {
            for kind in st.cfg.discovery.clone() {
                if let Err(e) = refresh(&st, &kind).await {
                    warn!(playlist = %kind, "discovery: {e:#}");
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(if st.cfg.slskd_fast_test { 1 } else { 3600 })).await;
    }
}
