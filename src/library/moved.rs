//! Songs that moved: a song is known by where its file is, so a file with another name looks like one song gone and
//! another one new. When they're clearly the same song, the new file is given to the song that was there, and its
//! hearts, plays, playlists and queues stay. Only when exactly one fits: two songs that are both there stay two, and
//! nothing is guessed.

use std::collections::{HashMap, HashSet};

use anyhow::Result;

use super::{FileStat, Ids, Meta, plain_marks, track_key};
use crate::db::{self, Db};

/// A song as the library has it, or a file as it was just read (`id` is empty then).
#[derive(sqlx::FromRow, Debug, Clone, Default)]
pub(super) struct Song {
    pub id: String,
    pub library_id: i64,
    pub rel_path: String,
    size: i64,
    mtime: i64,
    duration_ms: i64,
    title: String,
    artist_name: String,
    album_name: String,
    disc: Option<i64>,
    number: Option<i64>,
    isrc: Option<String>,
    pub gone_before: bool,
    /// asked for only by accounts with their own library
    pub personal: bool,
    /// its details were fixed by hand and aren't in its file
    pub fixed_here: bool,
}

/// What two files have in common when they're one song.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum By {
    /// size, length and time: the same file, moved
    File,
    /// size, length and place in the music folder: a copy of the whole folder
    Place,
    /// size, length and tags: a copy of the file
    Copy,
    /// the same song of the same album, as long within two seconds: changed or replaced as it moved
    Details,
}

impl Song {
    pub(super) fn new(library_id: i64, f: &FileStat, m: &Meta) -> Self {
        Self {
            library_id,
            rel_path: f.rel.clone(),
            size: f.size,
            mtime: f.mtime,
            duration_ms: m.duration_ms,
            title: m.title.clone(),
            artist_name: m.artist.clone(),
            album_name: m.album.clone(),
            disc: m.disc,
            number: m.number,
            isrc: m.isrc.clone(),
            ..Self::default()
        }
    }

    fn file(&self) -> &str {
        self.rel_path.rsplit('/').next().unwrap_or(&self.rel_path)
    }

    fn named(&self) -> bool {
        !crate::tags::clean::unknown(&self.artist_name) && !self.title.is_empty()
    }

    fn key(&self, by: By) -> Option<String> {
        let same_bytes = format!("{}|{}", self.size, self.duration_ms);
        let details = || {
            let names = [&self.title, &self.artist_name, &self.album_name].map(|s| plain(s));
            // (taggers write disc 1 where nothing was said)
            format!("{}|{}|{:?}", names.join("\u{1f}"), self.disc.unwrap_or(1), self.number)
        };
        match by {
            By::File => Some(format!("{same_bytes}|{}", self.mtime)),
            By::Place => Some(format!("{same_bytes}|{}", self.rel_path)),
            By::Copy => self.named().then(|| format!("{same_bytes}|{}", details())),
            By::Details => (self.named() && self.duration_ms > 0 && !crate::tags::clean::unknown(&self.album_name)).then(details),
        }
    }

    /// Nothing says they're two songs: other titles do, unless one of them has no tags (its title is the file's name)
    /// or was fixed by hand; with only their details in common, other lengths and other recordings (ISRC) do too.
    fn could_be(&self, o: &Song, by: By) -> bool {
        let own_title = |s: &Song| s.named() && !s.fixed_here;
        if own_title(self) && own_title(o) && plain(&self.title) != plain(&o.title) {
            return false;
        }
        by != By::Details
            || ((self.duration_ms - o.duration_ms).abs() <= 2000
                && !matches!((&self.isrc, &o.isrc), (Some(a), Some(b)) if !a.eq_ignore_ascii_case(b)))
    }
}

/// A name without its capitals and the kind of quotes and dashes, which taggers change.
fn plain(s: &str) -> String {
    plain_marks(&s.trim().to_lowercase())
}

/// Which of the `lost` songs each of the `new` ones is, as (lost, new) places in the lists: where one of each fits,
/// or where, of several files alike, one of each has the same place or (as many lost as new) the same file name.
pub(super) fn pairs(lost: &[&Song], new: &[&Song], how: &[By]) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = vec![];
    let (mut lost_done, mut new_done) = (vec![false; lost.len()], vec![false; new.len()]);
    for by in how {
        let mut alike: HashMap<String, (Vec<usize>, Vec<usize>)> = HashMap::new();
        for (i, s) in new.iter().enumerate().filter(|(i, _)| !new_done[*i]) {
            if let Some(k) = s.key(*by) {
                alike.entry(k).or_default().1.push(i);
            }
        }
        for (i, s) in lost.iter().enumerate().filter(|(i, _)| !lost_done[*i]) {
            if let Some(a) = s.key(*by).and_then(|k| alike.get_mut(&k)) {
                a.0.push(i);
            }
        }
        for (l, n) in alike.into_values() {
            let found = match (l.len(), n.len()) {
                (0, _) => continue,
                (1, 1) => vec![(l[0], n[0])],
                _ if *by == By::Details => continue,
                (a, b) => {
                    let mut same = one_each(&l, &n, |i| lost[i].rel_path.as_str(), |i| new[i].rel_path.as_str());
                    if a == b {
                        let rest = |all: &[usize], done: Vec<usize>| -> Vec<usize> { all.iter().copied().filter(|i| !done.contains(i)).collect() };
                        let (l, n) = (rest(&l, same.iter().map(|p| p.0).collect()), rest(&n, same.iter().map(|p| p.1).collect()));
                        same.extend(one_each(&l, &n, |i| lost[i].file(), |i| new[i].file()));
                    }
                    same
                }
            };
            for (l, n) in found.into_iter().filter(|(l, n)| lost[*l].could_be(new[*n], *by)) {
                (lost_done[l], new_done[n]) = (true, true);
                out.push((l, n));
            }
        }
    }
    out
}

/// Those that say the same thing, where only one of each says it.
fn one_each<'a>(l: &[usize], n: &[usize], a: impl Fn(usize) -> &'a str, b: impl Fn(usize) -> &'a str) -> Vec<(usize, usize)> {
    let mut by: HashMap<&str, (Vec<usize>, Vec<usize>)> = HashMap::new();
    for i in l {
        by.entry(a(*i)).or_default().0.push(*i);
    }
    for i in n {
        by.entry(b(*i)).or_default().1.push(*i);
    }
    by.into_values().filter_map(|(l, n)| (l.len() == 1 && n.len() == 1).then(|| (l[0], n[0]))).collect()
}

/// The songs a new file could be: those gone before, and with `all` every song (some of them are gone now).
pub(super) async fn candidates(db: &Db, all: bool) -> Result<Vec<Song>> {
    Ok(sqlx::query_as(
        "SELECT t.id, t.library_id, t.rel_path, t.size, t.mtime, t.duration_ms, t.title, t.artist_name, t.album_name, t.disc, t.number,
            t.isrc, t.missing_since IS NOT NULL AS gone_before, t.personal,
            EXISTS (SELECT 1 FROM tag_edit e WHERE e.track_id = t.id AND e.in_file = 0) AS fixed_here
         FROM track t WHERE ? OR t.missing_since IS NOT NULL",
    )
    .bind(all)
    .fetch_all(db)
    .await?)
}

/// The songs that aren't listed and still have something kept for them (hearts, plays, playlists).
pub(super) async fn gone_with_something(db: &Db) -> Result<HashSet<String>> {
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM track WHERE missing_since IS NOT NULL
            AND (id IN (SELECT item_id FROM annotation WHERE item_kind = 'track') OR id IN (SELECT track_id FROM play)
                 OR id IN (SELECT track_id FROM playlist_entry))",
    )
    .fetch_all(db)
    .await?;
    Ok(ids.into_iter().collect())
}

/// The song is at another place from now on. A file that comes to where it was is a song of its own.
pub(super) async fn follow(tx: &mut sqlx::SqliteConnection, ids: &mut Ids, s: &Song, lib_id: i64, rel: &str) -> Result<()> {
    sqlx::query("UPDATE track SET library_id = ?, rel_path = ? WHERE id = ?").bind(lib_id).bind(rel).bind(&s.id).execute(&mut *tx).await?;
    for (key, id) in [(track_key(s.library_id, &s.rel_path), db::random_id()), (track_key(lib_id, rel), s.id.clone())] {
        sqlx::query("INSERT OR REPLACE INTO id_override (kind, key, id) VALUES ('track', ?, ?)").bind(&key).bind(&id).execute(&mut *tx).await?;
        ids.over.insert(("track".into(), key), id);
    }
    // (a song Conductor filed: a better copy is looked for, and a trial ended, where it is now)
    if s.library_id == lib_id {
        sqlx::query("UPDATE request SET rel = ? WHERE local_id = ? AND rel = ?").bind(rel).bind(&s.id).bind(&s.rel_path).execute(&mut *tx).await?;
    }
    Ok(())
}

/// What's kept for a song goes to another one: its hearts, plays, playlists and queues. (`from` is a copy in a folder
/// that isn't a library any more.)
pub(super) async fn hand_over(tx: &mut sqlx::SqliteConnection, from: &str, to: &str) -> Result<()> {
    sqlx::query(
        "INSERT INTO annotation (user_id, item_kind, item_id, play_count, last_played, rating, starred_at)
         SELECT user_id, item_kind, ?2, play_count, last_played, rating, starred_at FROM annotation WHERE item_kind = 'track' AND item_id = ?1
         ON CONFLICT(user_id, item_kind, item_id) DO UPDATE SET play_count = play_count + excluded.play_count,
            last_played = COALESCE(MAX(last_played, excluded.last_played), last_played, excluded.last_played),
            rating = CASE WHEN rating = 0 THEN excluded.rating ELSE rating END,
            starred_at = COALESCE(MIN(starred_at, excluded.starred_at), starred_at, excluded.starred_at)",
    )
    .bind(from)
    .bind(to)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM annotation WHERE item_kind = 'track' AND item_id = ?").bind(from).execute(&mut *tx).await?;
    for (table, col) in [
        ("play", "track_id"),
        ("skip", "track_id"),
        ("playlist_entry", "track_id"),
        ("playlist_share_add", "track_id"),
        ("spotify_map", "track_id"),
        ("request", "local_id"),
        ("album_song", "local_id"),
        // (one a song, or one a song and user: what the other one has of its own stays)
        ("user_track", "track_id"),
        ("spotify_heart", "track_id"),
        ("bookmark", "item_id"),
        ("tag_edit", "track_id"),
        ("tag_ignore", "track_id"),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!("UPDATE OR IGNORE {table} SET {col} = ?2 WHERE {col} = ?1")))
            .bind(from)
            .bind(to)
            .execute(&mut *tx)
            .await?;
    }
    // lists kept as JSON
    for (table, col) in [("play_queue", "track_ids"), ("share", "track_ids"), ("playlist_source", "order_json")] {
        sqlx::query(sqlx::AssertSqlSafe(format!("UPDATE {table} SET {col} = replace({col}, ?1, ?2) WHERE instr({col}, ?1) > 0")))
            .bind(format!("\"{from}\""))
            .bind(format!("\"{to}\""))
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query("UPDATE play_queue SET current = ?2 WHERE current = ?1").bind(from).bind(to).execute(&mut *tx).await?;
    // (a fix that isn't in the file is put over its tags when it's next read)
    sqlx::query("UPDATE track SET mtime = -1 WHERE id = ?1 AND EXISTS (SELECT 1 FROM tag_edit WHERE track_id = ?1 AND in_file = 0)")
        .bind(to)
        .execute(&mut *tx)
        .await?;
    Ok(())
}
