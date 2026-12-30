//! From what was found to what changes: the plan (matched songs, what's missing, a report), what it would change in
//! Conductor (the preview), applying it as a batch, and undoing a batch.
//!
//! Liked → hearts (with the date liked when known); saved albums → starred albums; followed artists → Encore's
//! follows (they feed Release Radar and concerts); playlists → playlists in the same order (marked "Imported from
//! …"; importing again updates them); plays → plays with their times (counts, stats, year in review and the mixes
//! all use them), plays under 30 s → skips; ratings; play counts (iTunes / Apple) where there are no single plays;
//! podcasts → subscriptions when a feed is found. Plays already there (within 100 s) aren't added again, so an
//! import can be run twice. Songs you don't have can be asked for (⬇), off unless a number is given.

use std::collections::{HashMap, HashSet};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    Album, Parsed, Podcast, Song, Source,
    matching::{How, LibSong, Library},
};
use crate::{
    api::AppState,
    db::{self, Db, now, now_ms},
};

/// What to bring in.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Options {
    pub liked: bool,
    pub albums: bool,
    pub artists: bool,
    pub playlists: bool,
    pub plays: bool,
    pub ratings: bool,
    pub counts: bool,
    pub podcasts: bool,
    /// ask for (download) up to this many songs you don't have; 0: none
    pub ask_missing: usize,
    /// playlists read from a link: keep them up to date (read again every `link_sync_hours`), or stop; None: as
    /// each is set already (a new one: not kept)
    pub keep_synced: Option<bool>,
    /// an update that runs by itself: what it asks for is asked for as a sync asks (a song that couldn't be found
    /// is looked for again after a week, not each time)
    pub auto: bool,
}

/// The most songs one import asks for.
pub const MAX_ASK: usize = 2000;

impl Default for Options {
    fn default() -> Self {
        Options {
            liked: true,
            albums: true,
            artists: true,
            playlists: true,
            plays: true,
            ratings: true,
            counts: true,
            podcasts: true,
            ask_missing: 0,
            keep_synced: None,
            auto: false,
        }
    }
}

impl Options {
    /// "liked,playlists,plays" → only those.
    pub fn only(kinds: &str) -> Options {
        let has = |k: &str| kinds.split(',').any(|x| x.trim().eq_ignore_ascii_case(k));
        Options {
            liked: has("liked"),
            albums: has("albums"),
            artists: has("artists"),
            playlists: has("playlists"),
            plays: has("plays"),
            ratings: has("ratings"),
            counts: has("counts"),
            podcasts: has("podcasts"),
            ask_missing: 0,
            keep_synced: None,
            auto: false,
        }
    }
}

/// Plays of the same song this close together are the same play (one export says when it started, another when
/// it ended, to the minute).
pub const SAME_PLAY_SECS: i64 = 100;

#[derive(Debug, Default, Serialize, Clone, Copy)]
#[serde(rename_all = "camelCase")]
pub struct Counts {
    pub liked: usize,
    pub albums: usize,
    pub artists: usize,
    pub playlists: usize,
    pub playlist_songs: usize,
    pub plays: usize,
    pub skips: usize,
    pub ratings: usize,
    pub counts: usize,
    pub podcasts: usize,
    /// the songs of albums asked for by their link
    pub album_songs: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Missing {
    #[serde(flatten)]
    pub song: Song,
    pub liked: bool,
    /// when it was liked, if known
    #[serde(skip)]
    pub liked_at: Option<i64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub playlists: Vec<String>,
    /// the same playlists, by their place in the plan's (two can have one name)
    #[serde(skip)]
    pub lists: Vec<usize>,
    pub plays: usize,
    /// a song of an album asked for by its link
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub of_album: bool,
}

impl Missing {
    fn weight(&self) -> usize {
        (if self.liked { 1_000_000 } else { 0 }) + self.playlists.len() * 10_000 + (if self.of_album { 5_000 } else { 0 }) + self.plays
    }
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub sources: Vec<String>,
    pub notes: Vec<String>,
    pub found: Counts,
    pub matched: Counts,
    /// different songs in the export, how many are in your library, and how they were found
    pub songs: usize,
    pub songs_matched: usize,
    pub by: HashMap<How, usize>,
    pub match_rate: f64,
    /// songs you don't have, most wanted first (the first 200)
    pub missing: Vec<Missing>,
    pub missing_total: usize,
    pub albums_missing: Vec<Album>,
    pub artists_missing: Vec<String>,
    /// what it changes (filled in by the preview or the import)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changes: Option<Changes>,
}

#[derive(Debug, Clone)]
pub struct PlanList {
    pub name: String,
    pub description: String,
    pub ids: Vec<String>,
    /// songs of it you don't have
    pub missing: Vec<Song>,
    /// where it was read from, when from a link
    pub source: Option<Source>,
    /// all of its songs in their order there
    pub order: Vec<Slot>,
}

/// One song of a playlist being imported.
#[derive(Debug, Clone, PartialEq)]
pub enum Slot {
    /// in your library: the song's id
    Have(String),
    /// not in your library: its `Song::key`
    Missing(String),
}

/// The import, matched to your library.
#[derive(Debug, Default)]
pub struct Plan {
    pub source: String,
    pub stars: Vec<(String, Option<i64>)>,
    pub album_stars: Vec<String>,
    pub follows: Vec<(String, String)>,
    pub playlists: Vec<PlanList>,
    pub plays: Vec<(String, i64)>,
    pub skips: Vec<(String, i64)>,
    pub ratings: Vec<(String, u8)>,
    pub counts: Vec<(String, i64, Option<i64>)>,
    pub podcasts: Vec<Podcast>,
    pub missing: Vec<Missing>,
    /// album and artist of each matched song (for play counts)
    pub of: HashMap<String, (String, String)>,
    pub report: Report,
}

/// Match everything once per song and work out what would be brought in. `isrcs`: ISRCs found online for songs
/// (by `Song::key`), tried when the names didn't match.
pub fn plan(p: &Parsed, lib: &Library, opts: &Options, isrcs: &HashMap<String, String>) -> Plan {
    plan_with(p, lib, opts, isrcs, &HashMap::new())
}

/// `plan`, also knowing the songs an earlier import asked for that have arrived since (`arrived`: `Song::key` →
/// the library song): a download's file needn't be named as the other service names the song.
pub fn plan_with(p: &Parsed, lib: &Library, opts: &Options, isrcs: &HashMap<String, String>, arrived: &HashMap<String, String>) -> Plan {
    let mut cache: HashMap<_, Option<(usize, How)>> = HashMap::new(); // by `Song::exact_key`
    let mut missing: HashMap<String, Missing> = HashMap::new();
    let mut out = Plan { source: p.sources.iter().cloned().collect::<Vec<_>>().join(", "), ..Default::default() };
    let r = &mut out.report;
    r.sources = p.sources.iter().cloned().collect();
    r.notes = p.notes.clone();
    let mut find = |s: &Song| -> Option<usize> {
        let hit = *cache.entry(s.exact_key()).or_insert_with(|| {
            let k = s.key();
            lib.find(s)
                .or_else(|| {
                    let isrc = isrcs.get(&k)?;
                    let mut s2 = s.clone();
                    s2.isrc = Some(isrc.clone());
                    lib.find(&s2)
                })
                .or_else(|| Some((lib.index_of(arrived.get(&k)?)?, How::Asked)))
        });
        hit.map(|(i, _)| i)
    };
    let mut want = |s: &Song, f: &dyn Fn(&mut Missing)| {
        let m = missing.entry(s.key()).or_insert_with(|| Missing { song: s.clone(), liked: false, liked_at: None, playlists: vec![], lists: vec![], plays: 0, of_album: false });
        f(m);
    };
    let note = |out: &mut Plan, i: usize| {
        let s: &LibSong = &lib.songs[i];
        out.of.entry(s.id.clone()).or_insert_with(|| (s.album_id.clone(), s.artist_id.clone()));
        s.id.clone()
    };

    out.report.found.liked = p.liked.len();
    if opts.liked {
        let mut seen = HashSet::new();
        for (s, at) in &p.liked {
            match find(s) {
                Some(i) => {
                    let id = note(&mut out, i);
                    if seen.insert(id.clone()) {
                        out.stars.push((id, *at));
                    }
                }
                None => want(s, &|m| {
                    m.liked = true;
                    m.liked_at = m.liked_at.or(*at);
                }),
            }
        }
    }
    out.report.found.albums = p.albums.len();
    if opts.albums {
        for a in &p.albums {
            match lib.album(a) {
                Some(id) if !out.album_stars.contains(&id) => out.album_stars.push(id),
                Some(_) => {}
                None => out.report.albums_missing.push(a.clone()),
            }
        }
    }
    out.report.found.artists = p.artists.len();
    if opts.artists {
        for a in &p.artists {
            match lib.artist(a) {
                Some(x) if !out.follows.iter().any(|f| f.0 == x.0) => out.follows.push(x),
                Some(_) => {}
                None => out.report.artists_missing.push(a.clone()),
            }
        }
    }
    out.report.found.playlists = p.playlists.len();
    if opts.playlists {
        for pl in &p.playlists {
            out.report.found.playlist_songs += pl.songs.len();
            let mut l = PlanList { name: pl.name.clone(), description: pl.description.clone(), ids: vec![], missing: vec![], source: pl.source.clone(), order: vec![] };
            for s in &pl.songs {
                match find(s) {
                    Some(i) => {
                        let id = note(&mut out, i);
                        if !l.ids.contains(&id) {
                            l.order.push(Slot::Have(id.clone()));
                            l.ids.push(id);
                        }
                    }
                    None => {
                        l.order.push(Slot::Missing(s.key()));
                        let (name, n) = (pl.name.clone(), out.playlists.len());
                        want(s, &|m| {
                            if !m.playlists.contains(&name) {
                                m.playlists.push(name.clone())
                            }
                            if !m.lists.contains(&n) {
                                m.lists.push(n)
                            }
                        });
                        l.missing.push(s.clone());
                    }
                }
            }
            out.playlists.push(l);
        }
    }
    out.report.found.album_songs = p.album_songs.len();
    let mut album_songs_have = 0;
    if opts.albums {
        for s in &p.album_songs {
            match find(s) {
                Some(i) => {
                    note(&mut out, i);
                    album_songs_have += 1;
                }
                None => want(s, &|m| m.of_album = true),
            }
        }
    }
    out.report.found.plays = p.plays.iter().filter(|x| !x.is_skip()).count();
    out.report.found.skips = p.plays.len() - out.report.found.plays;
    if opts.plays {
        for pl in &p.plays {
            match find(&pl.song) {
                Some(i) => {
                    let id = note(&mut out, i);
                    if pl.is_skip() { out.skips.push((id, pl.at)) } else { out.plays.push((id, pl.at)) }
                }
                None if !pl.is_skip() => want(&pl.song, &|m| m.plays += 1),
                None => {}
            }
        }
    }
    out.report.found.ratings = p.ratings.len();
    if opts.ratings {
        for (s, stars) in &p.ratings {
            if let Some(i) = find(s) {
                let id = note(&mut out, i);
                out.ratings.push((id, *stars));
            }
        }
    }
    out.report.found.counts = p.counts.len();
    if opts.counts {
        // only for songs without single plays in this import (they'd be counted twice)
        let played: HashMap<&str, i64> = out.plays.iter().fold(HashMap::new(), |mut m, (id, _)| {
            *m.entry(id.as_str()).or_insert(0) += 1;
            m
        });
        let mut adds = vec![];
        for (s, n, last) in &p.counts {
            if let Some(i) = find(s) {
                let id = lib.songs[i].id.clone();
                let extra = n - played.get(id.as_str()).copied().unwrap_or(0);
                if extra > 0 {
                    adds.push((id, extra, *last));
                }
            }
        }
        for (id, _, _) in &adds {
            if let Some(i) = lib.songs.iter().position(|s| &s.id == id) {
                note(&mut out, i);
            }
        }
        out.counts = adds;
    }
    out.report.found.podcasts = p.podcasts.len();
    if opts.podcasts {
        out.podcasts = p.podcasts.clone();
    }

    let r = &mut out.report;
    r.matched = Counts {
        liked: out.stars.len(),
        albums: out.album_stars.len(),
        artists: out.follows.len(),
        playlists: out.playlists.len(),
        playlist_songs: out.playlists.iter().map(|l| l.ids.len()).sum(),
        plays: out.plays.len(),
        skips: out.skips.len(),
        ratings: out.ratings.len(),
        counts: out.counts.len(),
        podcasts: out.podcasts.len(),
        album_songs: album_songs_have,
    };
    let mut songs: HashMap<&str, Option<How>> = HashMap::new(); // counted once each, whatever albums they're on
    for (k, hit) in &cache {
        let e = songs.entry(&k.0).or_insert(None);
        *e = e.or(hit.map(|(_, how)| how));
    }
    r.songs = songs.len();
    r.songs_matched = songs.values().filter(|v| v.is_some()).count();
    for how in songs.values().flatten() {
        *r.by.entry(*how).or_insert(0) += 1;
    }
    r.match_rate = if r.songs == 0 { 1.0 } else { (r.songs_matched as f64 / r.songs as f64 * 1000.0).round() / 1000.0 };
    let mut miss: Vec<Missing> = missing.into_values().collect();
    miss.sort_by_key(|m| std::cmp::Reverse(m.weight()));
    r.missing_total = miss.len();
    r.missing = miss.iter().take(200).cloned().collect();
    r.albums_missing.truncate(50);
    r.artists_missing.truncate(50);
    out.missing = miss;
    out
}

// ───────────── Conductor: the library, the preview, the import, undo ─────────────

pub async fn conductor_library(db: &Db) -> Result<Library> {
    type Row = (String, String, String, String, String, String, String, i64, Option<String>, Option<String>, String);
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT t.id, t.title, t.artist_name, al.artist_name, t.album_name, t.album_id, t.artist_id, t.duration_ms / 1000,
                t.isrc, t.mbid, t.rel_path
         FROM track t JOIN album al ON al.id = t.album_id WHERE t.missing_since IS NULL",
    )
    .fetch_all(db)
    .await?;
    let songs = rows
        .into_iter()
        .map(|(id, title, artist, album_artist, album, album_id, artist_id, duration_s, isrc, mbid, path)| LibSong {
            id,
            title,
            artist,
            album_artist: album_artist.split(crate::library::ARTIST_JOINER).next().unwrap_or("").to_string(),
            album,
            album_id,
            artist_id,
            duration_s,
            isrc: isrc.into_iter().flat_map(|i| i.split([';', ',', '/']).map(|x| x.trim().to_uppercase()).collect::<Vec<_>>()).filter(|i| i.len() == 12).collect(),
            mbid: mbid.filter(|m| !m.is_empty()),
            path,
        })
        .collect();
    let spotify: HashMap<String, String> =
        sqlx::query_as::<_, (String, String)>("SELECT spotify_id, track_id FROM spotify_map").fetch_all(db).await?.into_iter().collect();
    let artists: Vec<(String, String)> = sqlx::query_as("SELECT id, name FROM artist").fetch_all(db).await?;
    Ok(Library::new(songs, spotify, artists))
}

/// What an import changes (or would change).
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Changes {
    pub hearts: usize,
    pub albums: usize,
    pub follows: usize,
    pub playlists_new: usize,
    pub playlists_updated: usize,
    pub plays: usize,
    pub plays_already_there: usize,
    pub skips: usize,
    pub ratings: usize,
    pub counts: usize,
    pub podcasts: usize,
    pub requests: usize,
    /// the playlists it makes or updates, one by one
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub lists: Vec<ListChange>,
}

/// One playlist an import makes or updates.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ListChange {
    /// the playlist here ("" in a preview of one that would be made)
    pub id: String,
    pub name: String,
    /// made by this import (not: updated)
    pub new: bool,
    /// songs of it in your library
    pub songs: usize,
    /// songs of it you don't have
    pub missing: usize,
}

const MARK: &str = "Imported from";

async fn plays_of(db: &Db, table: &str, col: &str, user: &str) -> Result<HashMap<String, Vec<i64>>> {
    let rows: Vec<(String, i64)> =
        sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT track_id, {col} FROM {table} WHERE user_id = ?"))).bind(user).fetch_all(db).await?;
    let mut m: HashMap<String, Vec<i64>> = HashMap::new();
    for (t, at) in rows {
        m.entry(t).or_default().push(at);
    }
    Ok(m)
}

fn seen_near(have: &mut HashMap<String, Vec<i64>>, id: &str, at: i64) -> bool {
    let v = have.entry(id.to_string()).or_default();
    if v.iter().any(|x| (x - at).abs() <= SAME_PLAY_SECS) {
        return true;
    }
    v.push(at);
    false
}

async fn followed(db: impl sqlx::SqliteExecutor<'_>, user: &str) -> Result<Vec<Value>> {
    let raw: Option<String> = sqlx::query_scalar("SELECT value_json FROM sync_kv WHERE user_id = ? AND key = 'followedArtists'")
        .bind(user)
        .fetch_optional(db)
        .await?;
    Ok(raw.and_then(|r| serde_json::from_str::<Vec<Value>>(&r).ok()).unwrap_or_default())
}

async fn set_followed(db: impl sqlx::SqliteExecutor<'_>, user: &str, list: &[Value]) -> Result<()> {
    sqlx::query(
        "INSERT INTO sync_kv (user_id, key, value_json, at, by_device) VALUES (?, 'followedArtists', ?, ?, 'conductor-import')
         ON CONFLICT(user_id, key) DO UPDATE SET value_json = excluded.value_json, at = excluded.at, by_device = excluded.by_device",
    )
    .bind(user)
    .bind(Value::from(list.to_vec()).to_string())
    .bind(now_ms())
    .execute(db)
    .await?;
    Ok(())
}

/// The services a source or an "Imported from …" names: one export of Spotify's is called another thing than the next.
fn services(source: &str) -> Vec<&'static str> {
    [("Spotify", "Spotify"), ("Apple", "Apple"), ("iTunes", "Apple"), ("YouTube", "YouTube"), ("Deezer", "Deezer"), ("TIDAL", "TIDAL"), ("M3U", "M3U"), ("CSV", "CSV")]
        .into_iter()
        .filter(|(word, _)| source.contains(word))
        .map(|(_, service)| service)
        .collect()
}

/// The playlist an earlier import from this service made for one of this name ("Road", or "Road (imported)" when you
/// had a Road already): the import's mark is the last line of its comment, under the playlist's own description.
async fn imported_playlist(db: &Db, user: &str, name: &str, source: &str, taken: &HashSet<String>) -> Result<Option<String>> {
    let named: Vec<(String, String)> = sqlx::query_as(
        "SELECT id, comment FROM playlist WHERE owner_id = ?1 AND name IN (?2, ?3) AND instr(comment, ?4) > 0 ORDER BY name != ?2, created_at, rowid",
    )
    .bind(user)
    .bind(name)
    .bind(imported_name(name))
    .bind(format!("{MARK} "))
    .fetch_all(db)
    .await?;
    let from = services(source);
    let its = |comment: &str| {
        let mark = comment.lines().last().filter(|l| l.starts_with(MARK));
        mark.map(services).is_some_and(|s| s.is_empty() || from.is_empty() || s.iter().any(|x| from.contains(x)))
    };
    Ok(named.into_iter().find(|(id, comment)| !taken.contains(id) && its(comment)).map(|(id, _)| id))
}

/// What an imported playlist is called when you have one of its name.
fn imported_name(name: &str) -> String {
    format!("{name} (imported)")
}

/// The playlist here for one being imported: the one made from the same link before (whatever it's called now);
/// else one imported under its name from the same service, unless that one came from another link. `taken`: the ones this import has made or
/// updated already (an export can have two playlists of one name).
async fn playlist_for(db: &Db, user: &str, l: &PlanList, source: &str, taken: &HashSet<String>) -> Result<Option<String>> {
    let Some(src) = &l.source else { return imported_playlist(db, user, &l.name, source, taken).await };
    let linked: Option<String> = sqlx::query_scalar(
        "SELECT s.playlist_id FROM playlist_source s JOIN playlist p ON p.id = s.playlist_id WHERE s.user_id = ? AND s.link = ? AND p.owner_id = ?",
    )
    .bind(user)
    .bind(&src.link)
    .bind(user)
    .fetch_optional(db)
    .await?;
    if let Some(pid) = linked {
        let songs: i64 = sqlx::query_scalar("SELECT songs FROM playlist_source WHERE playlist_id = ?").bind(&pid).fetch_one(db).await?;
        if let Some(why) = &src.partial
            && songs > (l.ids.len() + l.missing.len()) as i64
        {
            anyhow::bail!("{why} The playlist here has {songs} songs, so it's left as it is.");
        }
        return Ok(Some(pid));
    }
    let Some(named) = imported_playlist(db, user, &l.name, source, taken).await? else { return Ok(None) };
    let elsewhere: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM playlist_source WHERE playlist_id = ?").bind(&named).fetch_one(db).await?;
    let songs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM playlist_entry WHERE playlist_id = ?").bind(&named).fetch_one(db).await?;
    let cut = src.partial.is_some() && songs > l.ids.len() as i64;
    Ok((elsewhere == 0 && !cut).then_some(named))
}

/// What importing the plan would change for this user (nothing is written).
pub async fn preview(db: &Db, user: &str, plan: &Plan) -> Result<Changes> {
    let mut c = Changes::default();
    let starred: HashSet<(String, String)> =
        sqlx::query_as::<_, (String, String)>("SELECT item_kind, item_id FROM annotation WHERE user_id = ? AND starred_at IS NOT NULL")
            .bind(user)
            .fetch_all(db)
            .await?
            .into_iter()
            .collect();
    c.hearts = plan.stars.iter().filter(|(id, _)| !starred.contains(&("track".into(), id.clone()))).count();
    c.albums = plan.album_stars.iter().filter(|id| !starred.contains(&("album".into(), (*id).clone()))).count();
    let have: HashSet<String> = followed(db, user).await?.iter().filter_map(|f| f["id"].as_str().map(String::from)).collect();
    c.follows = plan.follows.iter().filter(|(id, _)| !have.contains(id)).count();
    let mut taken: HashSet<String> = HashSet::new();
    for l in &plan.playlists {
        let there = playlist_for(db, user, l, &plan.source, &taken).await?;
        if there.is_some() {
            c.playlists_updated += 1;
        } else {
            c.playlists_new += 1;
        }
        taken.extend(there.clone());
        c.lists.push(ListChange { new: there.is_none(), id: there.unwrap_or_default(), name: l.name.clone(), songs: l.ids.len(), missing: l.missing.len() });
    }
    let mut plays = plays_of(db, "play", "played_at", user).await?;
    for (id, at) in &plan.plays {
        if seen_near(&mut plays, id, *at) {
            c.plays_already_there += 1;
        } else {
            c.plays += 1;
        }
    }
    let mut skips = plays_of(db, "skip", "skipped_at", user).await?;
    c.skips = plan.skips.iter().filter(|(id, at)| !seen_near(&mut skips, id, *at)).count();
    let ratings: HashMap<String, i64> =
        sqlx::query_as::<_, (String, i64)>("SELECT item_id, rating FROM annotation WHERE user_id = ? AND item_kind = 'track'")
            .bind(user)
            .fetch_all(db)
            .await?
            .into_iter()
            .collect();
    c.ratings = plan.ratings.iter().filter(|(id, r)| ratings.get(id).copied().unwrap_or(0) != *r as i64).count();
    let counted: HashSet<String> = sqlx::query_scalar(
        "SELECT ch.item FROM import_change ch JOIN import_batch b ON b.id = ch.batch_id WHERE ch.kind = 'count' AND b.user_id = ? AND b.status IN ('done', 'failed')",
    )
    .bind(user)
    .fetch_all(db)
    .await?
    .into_iter()
    .collect();
    c.counts = plan.counts.iter().filter(|(id, _, _)| !counted.contains(id)).count();
    c.podcasts = if may_add_podcasts(db, user).await? { plan.podcasts.len() } else { 0 };
    Ok(c)
}

/// Podcasts are the same for everyone here, so only an admin's import adds them (as when adding one by its address).
async fn may_add_podcasts(db: &Db, user: &str) -> Result<bool> {
    Ok(sqlx::query_scalar("SELECT is_admin FROM user WHERE id = ?").bind(user).fetch_optional(db).await?.unwrap_or(false))
}

/// For the report, when there are podcasts that this user's import doesn't add.
pub async fn podcast_note(db: &Db, user: &str, plan: &Plan) -> Result<Option<String>> {
    let left_out = !plan.podcasts.is_empty() && !may_add_podcasts(db, user).await?;
    Ok(left_out.then(|| "The podcasts are left out: everyone here has the same ones, so only an admin can add them.".into()))
}

async fn record(db: impl sqlx::SqliteExecutor<'_>, batch: &str, kind: &str, item: &str, before: Option<String>) -> Result<()> {
    sqlx::query("INSERT INTO import_change (batch_id, kind, item, before) VALUES (?, ?, ?, ?)")
        .bind(batch)
        .bind(kind)
        .bind(item)
        .bind(before)
        .execute(db)
        .await?;
    Ok(())
}

async fn set_progress(db: &Db, batch: &str, p: f64) {
    let _ = sqlx::query("UPDATE import_batch SET progress = ? WHERE id = ?").bind(p).bind(batch).execute(db).await;
}

async fn star(db: &Db, batch: &str, user: &str, kind: &str, id: &str, at: Option<i64>) -> Result<bool> {
    sqlx::query("INSERT OR IGNORE INTO annotation (user_id, item_kind, item_id) VALUES (?, ?, ?)")
        .bind(user)
        .bind(kind)
        .bind(id)
        .execute(db)
        .await?;
    let done = sqlx::query("UPDATE annotation SET starred_at = ? WHERE user_id = ? AND item_kind = ? AND item_id = ? AND starred_at IS NULL")
        .bind(at.unwrap_or_else(now))
        .bind(user)
        .bind(kind)
        .bind(id)
        .execute(db)
        .await?;
    if done.rows_affected() > 0 {
        record(db, batch, if kind == "track" { "star" } else { "album_star" }, id, None).await?;
        return Ok(true);
    }
    Ok(false)
}

/// Import the plan as batch `batch` (already in import_batch) for `user`. Progress goes into the batch row.
pub async fn apply(st: &AppState, batch: &str, user: &str, plan: &Plan, opts: &Options) -> Result<Changes> {
    let db = &st.db;
    let mut c = Changes::default();
    let asking = if opts.ask_missing > 0 && !st.cfg.read_only && st.cfg.catalog { plan.missing.len().min(opts.ask_missing) } else { 0 };
    let total = (plan.stars.len() + plan.album_stars.len() + plan.playlists.len() + plan.plays.len() + plan.skips.len() + asking + 10) as f64;
    let mut done = 0f64;
    for (id, at) in &plan.stars {
        if star(db, batch, user, "track", id, *at).await? {
            c.hearts += 1;
        }
    }
    for id in &plan.album_stars {
        if star(db, batch, user, "album", id, None).await? {
            c.albums += 1;
        }
    }
    done += (plan.stars.len() + plan.album_stars.len()) as f64;
    set_progress(db, batch, done / total).await;
    if !plan.follows.is_empty() {
        let mut list = followed(db, user).await?;
        for (id, name) in &plan.follows {
            if list.iter().any(|f| f["id"].as_str() == Some(id)) {
                continue;
            }
            list.push(json!({ "id": id, "name": name, "mbid": "", "cover": "", "since": now_ms() }));
            record(db, batch, "follow", id, None).await?;
            c.follows += 1;
        }
        if c.follows > 0 {
            set_followed(db, user, &list).await?;
        }
    }
    let label = format!("{MARK} {} on {}", if plan.source.is_empty() { "another service" } else { &plan.source }, chrono::Local::now().format("%Y-%m-%d"));
    let mut list_ids: Vec<String> = vec![]; // each of the plan's playlists here
    let mut taken: HashSet<String> = HashSet::new();
    for l in &plan.playlists {
        let there = playlist_for(db, user, l, &plan.source, &taken).await?;
        let new = there.is_none();
        let id = match there {
            Some(id) => {
                let before: Vec<String> =
                    sqlx::query_scalar("SELECT track_id FROM playlist_entry WHERE playlist_id = ? ORDER BY position").bind(&id).fetch_all(db).await?;
                record(db, batch, "playlist_songs", &id, Some(Value::from(before).to_string())).await?;
                c.playlists_updated += 1;
                id
            }
            None => {
                let clash: i64 =
                    sqlx::query_scalar("SELECT COUNT(*) FROM playlist WHERE owner_id = ? AND name = ?").bind(user).bind(&l.name).fetch_one(db).await?;
                let id = db::random_id();
                let name = if clash > 0 { imported_name(&l.name) } else { l.name.clone() };
                let comment = if l.description.is_empty() { label.clone() } else { format!("{}\n{label}", l.description) };
                sqlx::query("INSERT INTO playlist (id, owner_id, name, comment, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?)")
                    .bind(&id)
                    .bind(user)
                    .bind(&name)
                    .bind(&comment)
                    .bind(now())
                    .bind(now())
                    .execute(db)
                    .await?;
                record(db, batch, "playlist", &id, None).await?;
                c.playlists_new += 1;
                id
            }
        };
        let mut tx = db.begin().await?;
        sqlx::query("DELETE FROM playlist_entry WHERE playlist_id = ?").bind(&id).execute(&mut *tx).await?;
        for (i, t) in l.ids.iter().enumerate() {
            sqlx::query("INSERT INTO playlist_entry (playlist_id, position, track_id) VALUES (?, ?, ?)").bind(&id).bind(i as i64).bind(t).execute(&mut *tx).await?;
        }
        sqlx::query("UPDATE playlist SET updated_at = ? WHERE id = ?").bind(now()).bind(&id).execute(&mut *tx).await?;
        if let Some(src) = &l.source {
            // where it came from: the same link updates this playlist from now on, and it can be kept up to date
            sqlx::query(
                "INSERT INTO playlist_source (playlist_id, user_id, link, url, service) VALUES (?, ?, ?, ?, ?)
                 ON CONFLICT(playlist_id) DO UPDATE SET link = excluded.link, url = excluded.url, service = excluded.service",
            )
            .bind(&id)
            .bind(user)
            .bind(&src.link)
            .bind(&src.url)
            .bind(&src.service)
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "UPDATE playlist_source SET title = ?, songs = ?, have = ?, synced_at = ?, error = NULL,
                    ask = CASE WHEN ? THEN ask ELSE ? END, keep_synced = COALESCE(?, keep_synced)
                 WHERE playlist_id = ?",
            )
            .bind(&l.name)
            .bind((l.ids.len() + l.missing.len()) as i64)
            .bind(l.ids.len() as i64)
            .bind(now())
            .bind(opts.auto)
            .bind(opts.ask_missing > 0)
            .bind(opts.keep_synced)
            .bind(&id)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        // shelf: the songs of an imported playlist join its owner's library
        crate::shelf::add_and_tell(st, user, &l.ids).await?;
        st.live.playlist_changed(user, &id, false);
        c.lists.push(ListChange { id: id.clone(), name: l.name.clone(), new, songs: l.ids.len(), missing: l.missing.len() });
        taken.insert(id.clone());
        list_ids.push(id);
    }
    done += plan.playlists.len() as f64;
    set_progress(db, batch, done / total).await;

    // plays: in chunks, each with its counts added up per song / album / artist (stopped after any of them, the plays
    // that are there are counted: undo takes back both)
    let client = format!("import:{batch}");
    let mut have = plays_of(db, "play", "played_at", user).await?;
    let mut noted: HashSet<(&str, String)> = HashSet::new(); // when each was last played before this, kept for undo
    for chunk in plan.plays.chunks(2000) {
        let mut bump: HashMap<(&str, String), (i64, i64)> = HashMap::new();
        let mut tx = db.begin().await?;
        for (id, at) in chunk {
            if seen_near(&mut have, id, *at) {
                c.plays_already_there += 1;
                continue;
            }
            sqlx::query("INSERT INTO play (user_id, track_id, played_at, client) VALUES (?, ?, ?, ?)")
                .bind(user)
                .bind(id)
                .bind(at)
                .bind(&client)
                .execute(&mut *tx)
                .await?;
            c.plays += 1;
            let (album, artist) = plan.of.get(id).cloned().unwrap_or_default();
            for key in [("track", id.clone()), ("album", album), ("artist", artist)] {
                if key.1.is_empty() {
                    continue;
                }
                let e = bump.entry(key).or_insert((0, 0));
                e.0 += 1;
                e.1 = e.1.max(*at);
            }
        }
        for ((kind, id), (n, last)) in bump {
            sqlx::query("INSERT OR IGNORE INTO annotation (user_id, item_kind, item_id) VALUES (?, ?, ?)").bind(user).bind(kind).bind(&id).execute(&mut *tx).await?;
            if !noted.contains(&(kind, id.clone())) {
                let before: Option<i64> = sqlx::query_scalar("SELECT last_played FROM annotation WHERE user_id = ? AND item_kind = ? AND item_id = ?")
                    .bind(user)
                    .bind(kind)
                    .bind(&id)
                    .fetch_one(&mut *tx)
                    .await?;
                record(&mut *tx, batch, "played", &format!("{kind}:{id}"), before.map(|t| t.to_string())).await?;
            }
            sqlx::query(
                "UPDATE annotation SET play_count = play_count + ?, last_played = MAX(COALESCE(last_played, 0), ?)
                 WHERE user_id = ? AND item_kind = ? AND item_id = ?",
            )
            .bind(n)
            .bind(last)
            .bind(user)
            .bind(kind)
            .bind(&id)
            .execute(&mut *tx)
            .await?;
            noted.insert((kind, id));
        }
        tx.commit().await?;
        done += chunk.len() as f64;
        set_progress(db, batch, done / total).await;
    }
    let mut skipped = plays_of(db, "skip", "skipped_at", user).await?;
    let mut tx = db.begin().await?;
    for (id, at) in &plan.skips {
        if seen_near(&mut skipped, id, *at) {
            continue;
        }
        sqlx::query("INSERT INTO skip (user_id, track_id, skipped_at, client) VALUES (?, ?, ?, ?)").bind(user).bind(id).bind(at).bind(&client).execute(&mut *tx).await?;
        c.skips += 1;
    }
    tx.commit().await?;
    done += plan.skips.len() as f64;
    set_progress(db, batch, done / total).await;

    for (id, stars) in &plan.ratings {
        let before: Option<i64> =
            sqlx::query_scalar("SELECT rating FROM annotation WHERE user_id = ? AND item_kind = 'track' AND item_id = ?").bind(user).bind(id).fetch_optional(db).await?;
        if before == Some(*stars as i64) {
            continue;
        }
        sqlx::query("INSERT OR IGNORE INTO annotation (user_id, item_kind, item_id) VALUES (?, 'track', ?)").bind(user).bind(id).execute(db).await?;
        sqlx::query("UPDATE annotation SET rating = ? WHERE user_id = ? AND item_kind = 'track' AND item_id = ?").bind(*stars as i64).bind(user).bind(id).execute(db).await?;
        record(db, batch, "rating", id, Some(before.unwrap_or(0).to_string())).await?;
        c.ratings += 1;
    }
    let counted: HashSet<String> = sqlx::query_scalar(
        "SELECT ch.item FROM import_change ch JOIN import_batch b ON b.id = ch.batch_id WHERE ch.kind = 'count' AND b.user_id = ? AND b.status IN ('done', 'failed')",
    )
    .bind(user)
    .fetch_all(db)
    .await?
    .into_iter()
    .collect();
    for (id, n, last) in &plan.counts {
        if counted.contains(id) {
            continue; // counted by an earlier import
        }
        let mut tx = db.begin().await?;
        let before: Option<(i64, Option<i64>)> = sqlx::query_as("SELECT play_count, last_played FROM annotation WHERE user_id = ? AND item_kind = 'track' AND item_id = ?")
            .bind(user)
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
        sqlx::query("INSERT OR IGNORE INTO annotation (user_id, item_kind, item_id) VALUES (?, 'track', ?)").bind(user).bind(id).execute(&mut *tx).await?;
        sqlx::query("UPDATE annotation SET play_count = play_count + ?, last_played = NULLIF(MAX(COALESCE(last_played, 0), ?), 0) WHERE user_id = ? AND item_kind = 'track' AND item_id = ?")
            .bind(n)
            .bind(last.unwrap_or(0))
            .bind(user)
            .bind(id)
            .execute(&mut *tx)
            .await?;
        record(&mut *tx, batch, "count", id, Some(json!({ "n": n, "last": before.and_then(|b| b.1), "to": last.unwrap_or(0) }).to_string())).await?;
        tx.commit().await?;
        c.counts += 1;
    }
    if !plan.podcasts.is_empty() && !st.cfg.read_only && may_add_podcasts(db, user).await? {
        for p in &plan.podcasts {
            let feed = match &p.feed {
                Some(f) => Some(f.clone()),
                None => super::online::podcast_feed(&st.cfg.itunes_url, &p.title, &p.publisher).await,
            };
            let Some(feed) = feed else { continue };
            match crate::api::podcasts::subscribe(st, &feed).await {
                Ok((id, true)) => {
                    record(db, batch, "podcast", &id, None).await?;
                    c.podcasts += 1;
                }
                Ok((_, false)) => {}
                Err(e) => tracing::warn!(show = %p.title, "podcast not added: {e:#}"),
            }
        }
    } else {
        c.podcasts = 0;
    }
    // songs you don't have, most wanted first
    let mut request_of: HashMap<String, String> = HashMap::new(); // Song::key → the request it became
    if asking > 0 {
        for (n, m) in plan.missing.iter().take(asking).enumerate() {
            if n % 10 == 9 {
                set_progress(db, batch, (done + n as f64) / total).await;
            }
            let Some(key) = super::online::deezer_key(st, &m.song).await else { continue };
            // which request this song is: when it has arrived, the next import of it finds it by this, whatever
            // its file is called
            sqlx::query("INSERT OR REPLACE INTO import_song (song_key, request_key) VALUES (?, ?)").bind(m.song.key()).bind(&key).execute(db).await?;
            request_of.insert(m.song.key(), key.clone());
            let existed: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM request WHERE key = ?").bind(&key).fetch_one(db).await?;
            let mut lists = m.lists.iter().filter_map(|n| list_ids.get(*n)).map(String::as_str);
            let pl = lists.next();
            let asked = if m.of_album && !m.liked && pl.is_none() {
                crate::catalog::ask_for_album(st, &key, user).await?
            } else if opts.auto {
                crate::catalog::ask_synced(st, &key, user, m.liked, m.liked_at, pl, None).await?
            } else if m.liked {
                crate::catalog::ask_liked(st, &key, user, m.liked_at, pl).await?
            } else {
                crate::catalog::ask(st, &key, user, false, pl, false).await?
            };
            if asked {
                // it joins each of its playlists when it arrives
                for pl in lists {
                    if opts.auto {
                        crate::catalog::ask_synced(st, &key, user, false, None, Some(pl), None).await?;
                    } else {
                        crate::catalog::ask(st, &key, user, false, Some(pl), false).await?;
                    }
                }
            }
            if asked && existed == 0 {
                record(db, batch, "request", &key, None).await?;
                c.requests += 1;
            }
        }
        st.acquire_wake.notify_one();
    }
    // each linked playlist's songs in their order there, the ones asked for among them: when one arrives it's put
    // in its place (`place_arrived`)
    for (l, id) in plan.playlists.iter().zip(&list_ids).filter(|(l, _)| l.source.is_some()) {
        let order: Vec<Value> = l
            .order
            .iter()
            .filter_map(|s| match s {
                Slot::Have(t) => Some(json!({ "t": t })),
                Slot::Missing(k) => request_of.get(k).map(|r| json!({ "r": r })),
            })
            .collect();
        sqlx::query("UPDATE playlist_source SET order_json = ? WHERE playlist_id = ?").bind(Value::from(order).to_string()).bind(id).execute(db).await?;
    }
    set_progress(db, batch, 1.0).await;
    Ok(c)
}

/// "Last played" of a song, album or artist without what an import did to it: `before` (None: an import from before that
/// was noted), or a play that's here still. Played later than `newest`, the latest the import brought: it stays.
async fn put_back_last_played(tx: &mut sqlx::SqliteConnection, user: &str, kind: &str, id: &str, before: Option<Option<i64>>, newest: i64) -> Result<()> {
    let col = match kind {
        "track" => "t.id",
        "album" => "t.album_id",
        _ => "t.artist_id",
    };
    let here: Option<i64> =
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT MAX(p.played_at) FROM track t JOIN play p ON p.track_id = t.id AND p.user_id = ? WHERE {col} = ?")))
            .bind(user)
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
    // not noted, and no play to tell by: the time that's there is nearer than "never", if it was played at all
    sqlx::query(
        "UPDATE annotation SET last_played = COALESCE(?1, CASE WHEN ?2 AND play_count > 0 THEN last_played END)
         WHERE user_id = ?3 AND item_kind = ?4 AND item_id = ?5 AND COALESCE(last_played, 0) <= ?6",
    )
    .bind(here.max(before.flatten()))
    .bind(before.is_none())
    .bind(user)
    .bind(kind)
    .bind(id)
    .bind(newest)
    .execute(&mut *tx)
    .await?;
    Ok(())
}

/// Put back what a batch changed. Plays you've played since stay; hearts, follows, playlists, ratings and counts
/// it added go; playlists it updated get their songs back (unless they were deleted since); songs it asked for that
/// haven't arrived are cancelled, unless someone else wants them too. All or nothing: a batch is never left half
/// undone.
pub async fn undo(st: &AppState, batch: &str) -> Result<()> {
    let db = &st.db;
    let user: String = sqlx::query_scalar("SELECT user_id FROM import_batch WHERE id = ?").bind(batch).fetch_one(db).await?;
    let client = format!("import:{batch}");
    let mut tx = db.begin().await?;
    let changes: Vec<(String, String, Option<String>)> =
        sqlx::query_as("SELECT kind, item, before FROM import_change WHERE batch_id = ? ORDER BY rowid DESC").bind(batch).fetch_all(&mut *tx).await?;
    // play counts brought in as a number, then the plays: the other way round from how they came. "Last played" is what
    // it was before the import, or a play here since
    for (_, item, before) in changes.iter().filter(|c| c.0 == "count") {
        let b: Value = before.as_deref().and_then(|b| serde_json::from_str(b).ok()).unwrap_or_default();
        sqlx::query("UPDATE annotation SET play_count = MAX(0, play_count - ?) WHERE user_id = ? AND item_kind = 'track' AND item_id = ?")
            .bind(b["n"].as_i64().unwrap_or(0))
            .bind(&user)
            .bind(item)
            .execute(&mut *tx)
            .await?;
        put_back_last_played(&mut tx, &user, "track", item, Some(b["last"].as_i64()), b["to"].as_i64().unwrap_or(i64::MAX)).await?;
    }
    // plays: counts back down, then the plays go
    for (kind, col) in [("track", "p.track_id"), ("album", "t.album_id"), ("artist", "t.artist_id")] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE annotation SET play_count = MAX(0, play_count - (SELECT COUNT(*) FROM play p JOIN track t ON t.id = p.track_id
                 WHERE p.client = ?1 AND p.user_id = annotation.user_id AND {col} = annotation.item_id))
             WHERE user_id = ?2 AND item_kind = '{kind}'
               AND item_id IN (SELECT {col} FROM play p JOIN track t ON t.id = p.track_id WHERE p.client = ?1)"
        )))
        .bind(&client)
        .bind(&user)
        .execute(&mut *tx)
        .await?;
    }
    let mut touched: Vec<(&str, String, i64)> = vec![]; // each with the newest play the import brought it
    for (kind, col) in [("track", "p.track_id"), ("album", "t.album_id"), ("artist", "t.artist_id")] {
        let rows: Vec<(String, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {col}, MAX(p.played_at) FROM play p LEFT JOIN track t ON t.id = p.track_id WHERE p.client = ? AND {col} IS NOT NULL GROUP BY 1"
        )))
        .bind(&client)
        .fetch_all(&mut *tx)
        .await?;
        touched.extend(rows.into_iter().map(|(id, at)| (kind, id, at)));
    }
    sqlx::query("DELETE FROM play WHERE client = ?").bind(&client).execute(&mut *tx).await?;
    let played: HashMap<&str, Option<i64>> =
        changes.iter().filter(|c| c.0 == "played").map(|(_, item, before)| (item.as_str(), before.as_deref().and_then(|b| b.parse().ok()))).collect();
    for (kind, id, newest) in &touched {
        put_back_last_played(&mut tx, &user, kind, id, played.get(format!("{kind}:{id}").as_str()).copied(), *newest).await?;
    }
    sqlx::query("DELETE FROM skip WHERE client = ?").bind(&client).execute(&mut *tx).await?;
    // the playlists it made or filled (songs it asked for were to go into them)
    let lists: HashSet<&str> = changes.iter().filter(|c| c.0 == "playlist" || c.0 == "playlist_songs").map(|c| c.1.as_str()).collect();
    let mut unfollow = HashSet::new();
    let mut podcasts = vec![];
    // songs it asked for that slskd is downloading
    let mut coming = vec![];
    // the playlists this put back or deleted, for the owner's apps once it's all undone
    let mut changed_lists: Vec<(String, bool)> = vec![];
    for (kind, item, before) in &changes {
        match kind.as_str() {
            "star" | "album_star" => {
                let k = if kind == "star" { "track" } else { "album" };
                sqlx::query("UPDATE annotation SET starred_at = NULL WHERE user_id = ? AND item_kind = ? AND item_id = ?").bind(&user).bind(k).bind(item).execute(&mut *tx).await?;
            }
            "follow" => {
                unfollow.insert(item.clone());
            }
            "playlist" => {
                sqlx::query("DELETE FROM playlist WHERE id = ? AND owner_id = ?").bind(item).bind(&user).execute(&mut *tx).await?;
                changed_lists.push((item.clone(), true));
            }
            "playlist_songs" => {
                let there: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM playlist WHERE id = ?").bind(item).fetch_one(&mut *tx).await?;
                if there == 0 {
                    continue; // deleted since: nothing to put back
                }
                let ids: Vec<String> = before.as_deref().and_then(|b| serde_json::from_str(b).ok()).unwrap_or_default();
                sqlx::query("DELETE FROM playlist_entry WHERE playlist_id = ?").bind(item).execute(&mut *tx).await?;
                for (i, t) in ids.iter().enumerate() {
                    sqlx::query("INSERT INTO playlist_entry (playlist_id, position, track_id) VALUES (?, ?, ?)").bind(item).bind(i as i64).bind(t).execute(&mut *tx).await?;
                }
                changed_lists.push((item.clone(), false));
            }
            "rating" => {
                let b: i64 = before.as_deref().and_then(|b| b.parse().ok()).unwrap_or(0);
                sqlx::query("UPDATE annotation SET rating = ? WHERE user_id = ? AND item_kind = 'track' AND item_id = ?").bind(b).bind(&user).bind(item).execute(&mut *tx).await?;
            }
            "request" => {
                // only what this import wanted goes; the song stays asked for if anyone else wants it now
                let arrived: Option<Option<String>> =
                    sqlx::query_scalar("SELECT local_id FROM request WHERE key = ?").bind(item).fetch_optional(&mut *tx).await?;
                if arrived.is_none_or(|l| l.is_some()) {
                    continue;
                }
                let wants: Vec<(String, String)> =
                    sqlx::query_as("SELECT user_id, playlist_id FROM request_want WHERE key = ?").bind(item).fetch_all(&mut *tx).await?;
                for (u, pl) in &wants {
                    if *u == user && (pl.is_empty() || lists.contains(pl.as_str())) {
                        sqlx::query("DELETE FROM request_want WHERE key = ? AND user_id = ? AND playlist_id = ?").bind(item).bind(u).bind(pl).execute(&mut *tx).await?;
                    }
                }
                let from = crate::catalog::acquire::on_its_way(&mut *tx, item).await;
                let gone = sqlx::query("DELETE FROM request WHERE key = ? AND local_id IS NULL AND NOT EXISTS (SELECT 1 FROM request_want WHERE key = ?)")
                    .bind(item)
                    .bind(item)
                    .execute(&mut *tx)
                    .await?;
                coming.extend(from.filter(|_| gone.rows_affected() > 0));
            }
            "podcast" => podcasts.push(item.clone()),
            _ => {}
        }
    }
    if !unfollow.is_empty() {
        let list: Vec<Value> = followed(&mut *tx, &user).await?.into_iter().filter(|f| !f["id"].as_str().is_some_and(|i| unfollow.contains(i))).collect();
        set_followed(&mut *tx, &user, &list).await?;
    }
    sqlx::query("DELETE FROM import_change WHERE batch_id = ?").bind(batch).execute(&mut *tx).await?;
    sqlx::query("UPDATE import_batch SET status = 'undone', done_at = ? WHERE id = ?").bind(now()).bind(batch).execute(&mut *tx).await?;
    tx.commit().await?;
    crate::catalog::acquire::stop(st, coming);
    for (id, deleted) in &changed_lists {
        st.live.playlist_changed(&user, id, *deleted);
    }
    // shows (and their saved files) last, once the rest is undone
    for id in podcasts {
        let _ = crate::api::podcasts::unsubscribe(st, &id).await;
    }
    Ok(())
}

/// A song asked for into a linked playlist has arrived (and was added at its end): put the playlist in the order it
/// has on its service. Songs added here by hand stay, after the linked ones. `key`, `local`: the request that
/// arrived and the song it became.
pub async fn place_arrived(st: &AppState, pid: &str, key: &str, local: &str) -> Result<()> {
    let db = &st.db;
    let order: Option<String> = sqlx::query_scalar("SELECT order_json FROM playlist_source WHERE playlist_id = ?").bind(pid).fetch_optional(db).await?;
    let order: Vec<Value> = order.and_then(|o| serde_json::from_str(&o).ok()).unwrap_or_default();
    if !order.iter().any(|e| e["r"].as_str() == Some(key)) {
        return Ok(());
    }
    let mut arrived: HashMap<String, String> =
        sqlx::query_as::<_, (String, String)>("SELECT key, local_id FROM request WHERE local_id IS NOT NULL").fetch_all(db).await?.into_iter().collect();
    arrived.insert(key.to_string(), local.to_string());
    let mut tx = db.begin().await?;
    let current: Vec<String> = sqlx::query_scalar("SELECT track_id FROM playlist_entry WHERE playlist_id = ? ORDER BY position").bind(pid).fetch_all(&mut *tx).await?;
    let there: HashSet<&str> = current.iter().map(String::as_str).collect();
    let mut placed: Vec<&str> = vec![];
    let mut used: HashSet<&str> = HashSet::new();
    for e in &order {
        let id = e["t"].as_str().or_else(|| e["r"].as_str().and_then(|r| arrived.get(r)).map(String::as_str));
        if let Some(id) = id.filter(|id| there.contains(id))
            && used.insert(id)
        {
            placed.push(id);
        }
    }
    placed.extend(current.iter().map(String::as_str).filter(|id| used.insert(id)));
    if placed.iter().copied().eq(current.iter().map(String::as_str)) {
        return Ok(());
    }
    sqlx::query("DELETE FROM playlist_entry WHERE playlist_id = ?").bind(pid).execute(&mut *tx).await?;
    for (i, t) in placed.iter().enumerate() {
        sqlx::query("INSERT INTO playlist_entry (playlist_id, position, track_id) VALUES (?, ?, ?)").bind(pid).bind(i as i64).bind(t).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(())
}
