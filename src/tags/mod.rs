//! Song details fixed by hand (`encore.tags`): a song's title, artist, album, album artist, track, disc, year and
//! genre as the library shows them, changed by an admin, with suggested fixes (`suggest`) and a list of the songs
//! whose details look wrong (`problems`).
//!
//! A change is written into the file's own tags, so every app and any other program sees it. When the file can't be
//! written (a read-only music folder, `read_only`, a format whose tags can't be written) it's kept in the database
//! and put over what the file says at every scan. Either way what the file said before is remembered, so a change
//! can be undone. A song keeps its id (ids come from the file's path), so hearts, plays and playlists stay.

pub mod clean;
pub mod problems;
pub mod suggest;
pub(crate) mod write;

use std::{collections::HashMap, path::Path};

use anyhow::{Context, Result, anyhow};
use serde_json::{Value, json};
use tracing::{info, warn};

use crate::{
    api::AppState,
    db::{Db, now, random_id, stable_id},
    library::{self, Meta},
    live::Audience,
};

/// A set of details: the fields named in `FIELDS`, each a text, a number, or null for "none".
pub type Patch = serde_json::Map<String, Value>;

/// What can be changed, in the order it's shown.
pub const FIELDS: &[&str] = &["title", "artist", "album", "albumArtist", "track", "disc", "year", "genre"];
/// The fields that belong to a song's album: with `whole_album` they go on every song of it.
pub const ALBUM_FIELDS: &[&str] = &["album", "albumArtist", "year", "genre"];
const NUMBERS: &[&str] = &["track", "disc", "year"];

/// Why a change was refused.
#[derive(Debug)]
pub enum Refusal {
    /// no such song
    NotFound,
    /// what was sent can't be used (a song without a title, a year that isn't one)
    Bad(String),
    /// it can't be done now (the drive isn't connected, a scan is running, nothing to undo)
    Conflict(String),
    Server(anyhow::Error),
}

impl From<anyhow::Error> for Refusal {
    fn from(e: anyhow::Error) -> Self {
        Refusal::Server(e)
    }
}
impl From<sqlx::Error> for Refusal {
    fn from(e: sqlx::Error) -> Self {
        Refusal::Server(e.into())
    }
}

/// A song as the library has it.
#[derive(sqlx::FromRow, Clone, Debug)]
pub struct Song {
    pub id: String,
    pub library_id: i64,
    pub rel_path: String,
    pub suffix: String,
    pub duration_ms: i64,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_id: String,
    pub album_artist: String,
    pub number: Option<i64>,
    pub disc: Option<i64>,
    pub year: Option<i64>,
    pub genre: Option<String>,
    pub isrc: Option<String>,
    pub mbid: Option<String>,
}

pub const SONG_SQL: &str = "SELECT t.id, t.library_id, t.rel_path, t.suffix, t.duration_ms, t.title, t.artist_name AS artist,
        t.album_name AS album, t.album_id, COALESCE(al.artist_name, t.artist_name) AS album_artist, t.number, t.disc, t.year,
        t.genre, t.isrc, t.mbid
    FROM track t LEFT JOIN album al ON al.id = t.album_id WHERE t.missing_since IS NULL";

impl Song {
    /// Its details as the API gives them: a field it doesn't have is left out ("[Unknown Artist]" is no artist).
    pub fn tags(&self) -> Patch {
        let mut p = Patch::new();
        let mut text = |k: &str, v: &str| {
            if !clean::unknown(v) {
                p.insert(k.into(), json!(v));
            }
        };
        text("title", &self.title);
        text("artist", &self.artist);
        text("album", &self.album);
        text("albumArtist", &self.album_artist);
        text("genre", self.genre.as_deref().unwrap_or(""));
        for (k, v) in [("track", self.number), ("disc", self.disc), ("year", self.year)] {
            if let Some(n) = v.filter(|n| *n > 0) {
                p.insert(k.into(), json!(n));
            }
        }
        p
    }

    /// The file's name without its folders and ending: what an untagged song is called.
    pub fn stem(&self) -> &str {
        let name = self.rel_path.rsplit('/').next().unwrap_or(&self.rel_path);
        name.rsplit_once('.').map_or(name, |(s, _)| s)
    }
}

pub async fn song(db: &Db, id: &str) -> Result<Option<Song>> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!("{SONG_SQL} AND t.id = ?"))).bind(id).fetch_optional(db).await?)
}

/// The edit kept for a song: (what was set, what it was before, written into the file).
async fn edit_of(db: &Db, id: &str) -> Result<Option<(Patch, Patch, bool)>> {
    let row: Option<(String, String, bool)> =
        sqlx::query_as("SELECT fields_json, before_json, in_file FROM tag_edit WHERE track_id = ?").bind(id).fetch_optional(db).await?;
    Ok(row.map(|(f, b, in_file)| (serde_json::from_str(&f).unwrap_or_default(), serde_json::from_str(&b).unwrap_or_default(), in_file)))
}

/// The details kept in the database for a library's songs whose files couldn't be written: file (its path in the
/// library) → details. The scan puts them over what each file says.
pub async fn kept_here(db: &Db, library_id: i64) -> Result<HashMap<String, Patch>> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT t.rel_path, e.fields_json FROM tag_edit e JOIN track t ON t.id = e.track_id WHERE e.in_file = 0 AND t.library_id = ?",
    )
    .bind(library_id)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().filter_map(|(rel, f)| Some((rel, serde_json::from_str(&f).ok()?))).collect())
}

/// The details kept in the database for one song, when its file couldn't be written.
pub async fn kept_for(tx: &mut sqlx::SqliteConnection, id: &str) -> Result<Option<Patch>> {
    let row: Option<String> =
        sqlx::query_scalar("SELECT fields_json FROM tag_edit WHERE track_id = ? AND in_file = 0").bind(id).fetch_optional(tx).await?;
    Ok(row.and_then(|f| serde_json::from_str(&f).ok()))
}

/// Details put over what a file's tags said, the way they'd read had they been written into it.
pub fn put_over(m: &mut Meta, p: &Patch) {
    let text = |k: &str| p.get(k).map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from));
    let num = |k: &str| p.get(k).map(|v| v.as_i64().filter(|n| *n > 0));
    if let Some(Some(t)) = text("title") {
        m.title = t;
    }
    if let Some(Some(a)) = text("artist") {
        m.artist = a;
        m.artists.clear();
    }
    if let Some(a) = text("album") {
        m.album = a.unwrap_or_else(|| clean::UNKNOWN_ALBUM.into());
        m.album_raw = m.album.clone();
    }
    if let Some(a) = text("albumArtist") {
        m.album_artist = a.unwrap_or_else(|| if m.compilation { "Various Artists".into() } else { m.artist.clone() });
        m.album_group = m.album_artist.clone();
    }
    if let Some(n) = num("track") {
        m.number = n;
    }
    if let Some(n) = num("disc") {
        m.disc = n;
    }
    if let Some(n) = num("year") {
        m.year = n;
    }
    if let Some(g) = text("genre") {
        m.genre = g.and_then(|g| library::join_genres(&[g]));
    }
}

/// What was sent, made into details that can be set: only known fields, texts trimmed (an empty one means "none"),
/// numbers as numbers (0 or nothing means "none"). A song can't be left without a title or an artist.
pub fn checked(given: &Patch) -> Result<Patch, Refusal> {
    let mut out = Patch::new();
    for (k, v) in given {
        let Some(k) = FIELDS.iter().find(|f| **f == k) else { continue };
        if NUMBERS.contains(k) {
            let n = match v {
                Value::Null => None,
                Value::Number(n) => n.as_i64(),
                Value::String(s) if s.trim().is_empty() => None,
                Value::String(s) => Some(s.trim().parse::<i64>().map_err(|_| Refusal::Bad(format!("{k} is a number")))?),
                _ => return Err(Refusal::Bad(format!("{k} is a number"))),
            };
            let n = n.filter(|n| *n != 0);
            let fits = match *k {
                "year" => n.is_none_or(|y| (1000..=2999).contains(&y)),
                _ => n.is_none_or(|x| (1..=9999).contains(&x)),
            };
            if !fits {
                return Err(Refusal::Bad(match *k {
                    "year" => "the year is four digits".into(),
                    _ => format!("{k} is a number from 1 on"),
                }));
            }
            out.insert((*k).into(), n.map_or(Value::Null, Value::from));
        } else {
            let t = match v {
                Value::Null => String::new(),
                Value::String(s) => s.split_whitespace().collect::<Vec<_>>().join(" "),
                _ => return Err(Refusal::Bad(format!("{k} is text"))),
            };
            if t.chars().count() > 500 {
                return Err(Refusal::Bad(format!("{k} is too long")));
            }
            if t.is_empty() && matches!(*k, "title" | "artist") {
                return Err(Refusal::Bad(format!("a song needs {}", if *k == "title" { "a title" } else { "an artist" })));
            }
            out.insert((*k).into(), if t.is_empty() { Value::Null } else { Value::from(t) });
        }
    }
    Ok(out)
}

// ───────────── the file's own tags ─────────────

fn open(path: &Path) -> Result<lofty::file::TaggedFile> {
    use lofty::file::TaggedFileExt as _;
    let mut tf = library::read_tagged(path, lofty::config::ParseOptions::new())??;
    if tf.primary_tag().is_none() {
        // (an MP3 with only an ID3v1 tag: what it says comes along into the new one)
        let mut tag = lofty::tag::Tag::new(tf.primary_tag_type());
        for item in tf.first_tag().map(|t| t.items().cloned().collect::<Vec<_>>()).unwrap_or_default() {
            tag.insert(item);
        }
        tf.insert_tag(tag);
    }
    Ok(tf)
}

/// Whether a tag of a file belongs to a field, and goes when the field is changed. (The scan reads "ALBUM ARTIST" and
/// its like too.)
fn is_of(field: &str, key: &lofty::prelude::ItemKey) -> bool {
    use lofty::prelude::ItemKey as K;
    match field {
        "title" => *key == K::TrackTitle,
        "artist" => *key == K::TrackArtist,
        "album" => *key == K::AlbumTitle,
        "albumArtist" => match key {
            K::Unknown(n) => ["ALBUM ARTIST", "ALBUM_ARTIST", "ALBUMARTISTS"].iter().any(|a| n.eq_ignore_ascii_case(a)),
            k => *k == K::AlbumArtist,
        },
        "genre" => *key == K::Genre,
        "track" => *key == K::TrackNumber,
        "disc" => *key == K::DiscNumber,
        "year" => matches!(key, K::Year | K::RecordingDate | K::OriginalReleaseDate),
        _ => false,
    }
}

/// The dates a year can come from, as they're named in what's remembered.
const DATES: &[(&str, lofty::prelude::ItemKey)] =
    &[("year", lofty::prelude::ItemKey::Year), ("recorded", lofty::prelude::ItemKey::RecordingDate), ("released", lofty::prelude::ItemKey::OriginalReleaseDate)];

/// Where a field's tags are remembered as the file had them (every artist and genre, the full date), beside the field.
fn as_it_was(field: &str) -> String {
    format!("{field}.tags")
}

/// A field's tags put back as they were: [what it was written as ("" the usual way), its text], one for each.
fn put_back(tag: &mut lofty::tag::Tag, field: &str, was: &[Value]) {
    use lofty::{prelude::ItemKey as K, tag::{ItemValue, TagItem}};
    tag.retain(|i| !is_of(field, i.key()));
    for v in was {
        let (Some(name), Some(text)) = (v[0].as_str(), v[1].as_str()) else { continue };
        let key = match (field, name) {
            ("title", _) => K::TrackTitle,
            ("artist", _) => K::TrackArtist,
            ("album", _) => K::AlbumTitle,
            ("albumArtist", "") => K::AlbumArtist,
            ("albumArtist", other) => K::Unknown(other.into()),
            ("genre", _) => K::Genre,
            ("track", _) => K::TrackNumber,
            ("disc", _) => K::DiscNumber,
            ("year", date) => match DATES.iter().find(|d| d.0 == date) {
                Some(d) => d.1.clone(),
                None => continue,
            },
            _ => continue,
        };
        // (unchecked: "ALBUM ARTIST" isn't a name the tag library knows, and it was in this file)
        tag.push_unchecked(TagItem::new(key, ItemValue::Text(text.into())));
    }
}

/// The tag library can write an ID3 tag's several artists or genres in another order than they had, and the first is
/// who a song is by. Given as one text (with ID3's own separator) they stay as they are.
fn in_their_order(tag: &mut lofty::tag::Tag) {
    use lofty::{prelude::ItemKey as K, tag::{ItemValue, TagItem, TagType}};
    if tag.tag_type() != TagType::Id3v2 {
        return;
    }
    for key in [K::TrackArtist, K::AlbumArtist, K::TrackArtists, K::Genre, K::Composer, K::MusicBrainzArtistId, K::MusicBrainzReleaseArtistId] {
        let all: Vec<&str> = tag.get_strings(&key).collect();
        if all.len() > 1 {
            let one = all.join("\0");
            tag.remove_key(&key);
            tag.push(TagItem::new(key, ItemValue::Text(one)));
        }
    }
}

/// What the file's own tags say for these fields (null: nothing), to remember before they're changed; each also as it
/// was written (`as_it_was`).
fn file_tags(path: &Path, fields: &[String]) -> Result<Patch> {
    use lofty::{file::TaggedFileExt as _, prelude::*};
    let tf = library::read_tagged(path, lofty::config::ParseOptions::new().read_cover_art(false))??;
    let mut out = Patch::new();
    let tag = tf.primary_tag().or_else(|| tf.first_tag());
    for k in fields {
        let text = |key: ItemKey| tag.and_then(|t| t.get_string(&key)).map(str::trim).filter(|s| !s.is_empty()).map(Value::from);
        let v = match k.as_str() {
            "title" => text(ItemKey::TrackTitle),
            "artist" => text(ItemKey::TrackArtist),
            "album" => text(ItemKey::AlbumTitle),
            "albumArtist" => text(ItemKey::AlbumArtist),
            "genre" => text(ItemKey::Genre),
            "track" => tag.and_then(|t| t.track()).map(Value::from),
            "disc" => tag.and_then(|t| t.disk()).map(Value::from),
            "year" => tag.and_then(|t| t.year()).map(Value::from),
            _ => continue,
        };
        out.insert(k.clone(), v.unwrap_or(Value::Null));
        let was = tag.into_iter().flat_map(|t| t.items()).filter(|i| is_of(k, i.key())).filter_map(|i| {
            let name = match i.key() {
                ItemKey::Unknown(n) => n.as_str(),
                key => DATES.iter().find(|d| d.1 == *key).map_or("", |d| d.0),
            };
            Some(json!([name, i.value().text()?]))
        });
        out.insert(as_it_was(k), was.collect());
    }
    Ok(out)
}

/// Write these details into the file's tags (null takes a field out; one with its tags as they were gets those).
/// Everything else in the tag stays.
fn write_file(path: &Path, p: &Patch) -> Result<()> {
    use lofty::{file::TaggedFileExt as _, prelude::*};
    let mut tf = open(path)?;
    let tag = tf.primary_tag_mut().ok_or_else(|| anyhow!("this kind of file has no tags to write"))?;
    for (k, v) in p {
        if let Some(was) = p.get(&as_it_was(k)).and_then(Value::as_array) {
            put_back(tag, k, was);
            continue;
        }
        let text = v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from);
        let num = v.as_i64().filter(|n| *n > 0).map(|n| n as u32);
        match k.as_str() {
            "title" => match text {
                Some(t) => tag.set_title(t),
                None => tag.remove_title(),
            },
            "artist" => match text {
                Some(t) => tag.set_artist(t),
                None => tag.remove_artist(),
            },
            "album" => match text {
                Some(t) => tag.set_album(t),
                None => tag.remove_album(),
            },
            "albumArtist" => {
                // every way of writing it goes (the scan reads "ALBUM ARTIST" and its like too), then the one
                tag.retain(|i| !is_of(k, i.key()));
                if let Some(t) = text {
                    tag.insert_text(ItemKey::AlbumArtist, t);
                }
            }
            "genre" => {
                tag.remove_key(&ItemKey::Genre);
                if let Some(t) = text {
                    tag.set_genre(t);
                }
            }
            "track" => match num {
                Some(n) => tag.set_track(n),
                None => tag.remove_track(),
            },
            "disc" => match num {
                Some(n) => tag.set_disk(n),
                None => tag.remove_disk(),
            },
            "year" => {
                tag.remove_key(&ItemKey::Year);
                tag.remove_key(&ItemKey::RecordingDate);
                match num {
                    Some(n) => tag.set_year(n),
                    None => tag.remove_key(&ItemKey::OriginalReleaseDate),
                }
            }
            _ => {}
        }
    }
    in_their_order(tag);
    write::save(tag, path).with_context(|| format!("writing the tags of {}", path.display()))?;
    Ok(())
}

// ───────────── changing a song ─────────────

/// What a change did.
#[derive(Debug, Default)]
pub struct Changed {
    /// the songs changed
    pub ids: Vec<String>,
    /// each of them with the fields changed in it: what `undo_change` takes back
    pub songs: Vec<(String, Vec<String>)>,
    /// songs whose files couldn't be written: their change is kept in the database
    pub kept_here: usize,
    /// why the first of those couldn't be written
    pub why: String,
}

fn place(st: &AppState, s: &Song) -> Result<std::path::PathBuf, Refusal> {
    let lib = st.libs.iter().find(|(id, _)| *id == s.library_id).map(|(_, l)| l.clone());
    let Some(lib) = lib.filter(library::is_online) else {
        return Err(Refusal::Conflict(format!("The music drive with \"{}\" isn't connected", s.title)));
    };
    let path = library::track_path(&st.libs, s.library_id, &s.rel_path).ok_or(Refusal::NotFound)?;
    if !path.starts_with(&lib.path) || !path.is_file() {
        return Err(Refusal::NotFound);
    }
    Ok(path)
}

fn root(st: &AppState, library_id: i64) -> Option<std::path::PathBuf> {
    st.libs.iter().find(|(id, _)| *id == library_id).map(|(_, l)| l.path.clone())
}

/// One song's change: written into its file when that can be, else kept in the database; then the library reads
/// the song again. True when it's in the file.
async fn change_one(st: &AppState, by: &str, s: &Song, path: &Path, patch: &Patch, why: &mut String) -> Result<bool> {
    let earlier = edit_of(&st.db, &s.id).await?;
    let (mut fields, mut before, was_in_file) = earlier.unwrap_or_default();
    let fresh: Vec<String> = patch.keys().filter(|k| !before.contains_key(*k)).cloned().collect();
    if !fresh.is_empty() {
        let p = path.to_path_buf();
        let asked = fresh.clone();
        let said = tokio::task::spawn_blocking(move || file_tags(&p, &asked)).await?;
        // (a file that can't be read: what the library showed is the best there is)
        let said = said.unwrap_or_else(|_| {
            let shown = s.tags();
            fresh.iter().map(|k| (k.clone(), shown.get(k).cloned().unwrap_or(Value::Null))).collect()
        });
        before.extend(said);
    }
    fields.extend(patch.clone());
    // what goes into the file: this change, and anything kept in the database until now
    let to_write = if was_in_file { patch.clone() } else { fields.clone() };
    let mut in_file = false;
    if st.cfg.read_only {
        if why.is_empty() {
            *why = "the server is read-only".into();
        }
    } else {
        let p = path.to_path_buf();
        match tokio::task::spawn_blocking(move || write_file(&p, &to_write)).await? {
            Ok(()) => in_file = true,
            Err(e) => {
                warn!(file = %path.display(), "a song's details couldn't be written into its file (kept in the database): {e:#}");
                if why.is_empty() {
                    *why = format!("{:#}", e.root_cause());
                }
            }
        }
    }
    sqlx::query(
        "INSERT INTO tag_edit (track_id, fields_json, before_json, in_file, user_id, at) VALUES (?, ?, ?, ?, ?, ?)
         ON CONFLICT(track_id) DO UPDATE SET fields_json = excluded.fields_json, before_json = excluded.before_json,
            in_file = excluded.in_file, user_id = excluded.user_id, at = excluded.at",
    )
    .bind(&s.id)
    .bind(Value::Object(fields.clone()).to_string())
    .bind(Value::Object(before).to_string())
    .bind(in_file)
    .bind(by)
    .bind(now())
    .execute(&st.db)
    .await?;
    let root = root(st, s.library_id).ok_or_else(|| anyhow!("no such library"))?;
    library::reread_file(&st.db, s.library_id, &root, &s.rel_path, (!in_file).then_some(&fields)).await?;
    Ok(in_file)
}

/// After songs changed: the counts, the search's names, the catalog's index, and every app hears of it.
async fn settle(st: &AppState, ids: &[String]) -> Result<()> {
    library::refresh_counts(&st.db).await?;
    st.catalog.generation.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    st.search.stale();
    if !ids.is_empty() {
        st.live.publish("songsChanged", Audience::Everyone, json!({ "ids": ids }));
    }
    Ok(())
}

async fn album_of(db: &Db, song: &str) -> Result<Option<String>> {
    Ok(sqlx::query_scalar("SELECT album_id FROM track WHERE id = ?").bind(song).fetch_optional(db).await?)
}

/// What an album's id is made from.
async fn album_key_of(db: &Db, album: &str) -> Result<Option<String>> {
    let row: Option<(String, String)> = sqlx::query_as("SELECT name, artist_name FROM album WHERE id = ?").bind(album).fetch_optional(db).await?;
    Ok(row.map(|(name, artist)| library::album_key(&artist, &name)))
}

/// The id for a name that the album `renamed` had: an album that has it later is another one.
fn freed_id(key: &str, renamed: &str) -> String {
    stable_id("album", &format!("{key}\u{1f}{renamed}"))
}

/// A song went back to the name its album had before it was renamed (undone, or typed in): once the last of them has,
/// it's the album it was, with its id.
async fn album_is_back(st: &AppState, was_in: &str, song: &str) -> Result<()> {
    let Some(new) = album_of(&st.db, song).await?.filter(|n| n != was_in) else { return Ok(()) };
    if album_key_of(&st.db, &new).await?.is_none_or(|k| freed_id(&k, was_in) != new) {
        return Ok(());
    }
    // (someone hearted or rated the songs that were back already: that album stays)
    let (there, kept): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM track WHERE album_id = ?1 AND missing_since IS NULL),
                (SELECT COUNT(*) FROM annotation WHERE item_kind = 'album' AND item_id = ?1)",
    )
    .bind(&new)
    .fetch_one(&st.db)
    .await?;
    if kept > 0 { Ok(()) } else { keep_album_id(st, was_in, &new, there).await }
}

/// An album whose every song was moved to a new name (`moved` of them, to the album `new`) keeps its id (and so its
/// heart, rating and plays): the new name is tied to the old id, as ids carried over from another server are, and
/// the old name to an id of its own. Not when the new name is an album that was already there (then the songs have
/// joined it).
async fn keep_album_id(st: &AppState, old: &str, new: &str, moved: i64) -> Result<()> {
    if new == old {
        return Ok(());
    }
    let (there, left): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM track WHERE album_id = ?1 AND missing_since IS NULL),
                (SELECT COUNT(*) FROM track WHERE album_id = ?2 AND missing_since IS NULL)",
    )
    .bind(new)
    .bind(old)
    .fetch_one(&st.db)
    .await?;
    if there != moved || left != 0 {
        return Ok(());
    }
    let Some(key) = album_key_of(&st.db, new).await? else { return Ok(()) };
    let mut ties = vec![(key.clone(), old.to_string())];
    if let Some(freed) = album_key_of(&st.db, old).await?.filter(|k| *k != key) {
        let id = freed_id(&freed, old);
        let used: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM track WHERE album_id = ?").bind(&id).fetch_one(&st.db).await?;
        ties.push((freed, if used == 0 { id } else { random_id() }));
    }
    let mut tx = st.db.begin().await?;
    for (key, id) in ties {
        sqlx::query("INSERT OR REPLACE INTO id_override (kind, key, id) VALUES ('album', ?, ?)").bind(key).bind(id).execute(&mut *tx).await?;
    }
    sqlx::query(
        "UPDATE album SET (name, sort_name, artist_id, artist_name, year, genre) =
            (SELECT name, sort_name, artist_id, artist_name, year, genre FROM album WHERE id = ?1) WHERE id = ?2",
    )
    .bind(new)
    .bind(old)
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE track SET album_id = ?1 WHERE album_id = ?2").bind(old).bind(new).execute(&mut *tx).await?;
    sqlx::query("DELETE FROM album WHERE id = ?").bind(new).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

/// Does a change to its end, also when who asked for it is gone (a request is dropped when its connection closes: an
/// album was left half changed, and split in two).
pub async fn to_its_end<T: Send + 'static>(work: impl Future<Output = Result<T, Refusal>> + Send + 'static) -> Result<T, Refusal> {
    match tokio::spawn(work).await {
        Ok(r) => r,
        Err(e) => Err(Refusal::Server(anyhow::anyhow!("a change of a song's details stopped: {e}"))),
    }
}

/// Change a song's details (`given`: only the fields to change). With `whole_album`, its album's name, album
/// artist, year and genre go on every song of the album, so the album stays together.
pub async fn set(st: &AppState, by: &str, id: &str, given: &Patch, whole_album: bool) -> Result<Changed, Refusal> {
    let Some(s) = song(&st.db, id).await? else { return Err(Refusal::NotFound) };
    let mut patch = checked(given)?;
    let shown = s.tags();
    // a song whose album artist was its artist: the album artist follows a new artist name
    if let Some(a) = patch.get("artist").cloned()
        && !patch.contains_key("albumArtist")
        && s.album_artist == s.artist
    {
        patch.insert("albumArtist".into(), a);
    }
    let for_album: Patch = patch.iter().filter(|(k, _)| ALBUM_FIELDS.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect();
    // nothing new for this song: only what differs is written
    let differs = clean::changes(&shown, &patch);
    patch.retain(|k, _| differs.contains(&k.as_str()));
    let mut targets: Vec<(Song, Patch)> = vec![];
    if !patch.is_empty() {
        targets.push((s.clone(), patch));
    }
    if whole_album && !for_album.is_empty() {
        let others: Vec<Song> = sqlx::query_as(sqlx::AssertSqlSafe(format!("{SONG_SQL} AND t.album_id = ? AND t.id != ? ORDER BY t.disc, t.number")))
            .bind(&s.album_id)
            .bind(&s.id)
            .fetch_all(&st.db)
            .await?;
        for o in others {
            let now = o.tags();
            let mut p = for_album.clone();
            let differs = clean::changes(&now, &p);
            p.retain(|k, _| differs.contains(&k.as_str()));
            if !p.is_empty() {
                targets.push((o, p));
            }
        }
    }
    let mut out = Changed::default();
    if targets.is_empty() {
        return Ok(out);
    }
    // every file first: nothing is changed unless all of them can be reached
    let mut files = vec![];
    for (t, _) in &targets {
        files.push(place(st, t)?);
    }
    let Some(_hold) = library::hold_scans(&st.scan).await else {
        return Err(Refusal::Conflict("The library is being scanned: try again when it's done".into()));
    };
    for ((t, p), path) in targets.iter().zip(&files) {
        match change_one(st, by, t, path, p, &mut out.why).await {
            Ok(in_file) => {
                out.ids.push(t.id.clone());
                out.songs.push((t.id.clone(), p.keys().cloned().collect()));
                out.kept_here += (!in_file) as usize;
                let what = Value::Object(p.clone()).to_string();
                info!(song = %format!("{} - {}", t.artist, t.title), file = %t.rel_path, by = %by, in_file, "details changed: {what}");
            }
            Err(e) => warn!(file = %t.rel_path, "a song's details couldn't be changed: {e:#}"),
        }
    }
    if whole_album && out.ids.len() == targets.len() && targets.first().is_some_and(|(t, _)| t.id == s.id) {
        // (only when this song moved too, and with every other song of the album)
        let all: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM track WHERE album_id = ? AND missing_since IS NULL").bind(&s.album_id).fetch_one(&st.db).await?;
        if all == 0
            && let Some(new) = album_of(&st.db, &s.id).await?
            && let Err(e) = keep_album_id(st, &s.album_id, &new, out.ids.len() as i64).await
        {
            warn!(album = %s.album, "a renamed album didn't keep its id: {e:#}");
        }
    } else if !whole_album && !out.ids.is_empty() {
        album_is_back(st, &s.album_id, &s.id).await?;
    }
    settle(st, &out.ids).await?;
    if out.ids.is_empty() {
        return Err(Refusal::Server(anyhow!("no song could be changed")));
    }
    Ok(out)
}

/// Take a song's change back: its details are what the file said before the first one.
pub async fn undo(st: &AppState, by: &str, id: &str) -> Result<(), Refusal> {
    undo_fields(st, by, id, None).await
}

/// Take one change back in every song it was made in (`Changed::songs`), only what it changed there: other details
/// fixed in them before stay. How many songs went back, and why the first of the others didn't.
pub async fn undo_change(st: &AppState, by: &str, songs: &[(String, Vec<String>)]) -> Result<(usize, Option<Refusal>), Refusal> {
    let (mut back, mut why) = (0, None);
    for (id, fields) in songs {
        match undo_fields(st, by, id, Some(fields)).await {
            Ok(()) => back += 1,
            Err(e) => why = why.or(Some(e)),
        }
    }
    match why {
        Some(e) if back == 0 => Err(e),
        why => Ok((back, why)),
    }
}

/// `only`: these fields; else everything that was changed here.
async fn undo_fields(st: &AppState, by: &str, id: &str, only: Option<&[String]>) -> Result<(), Refusal> {
    let Some(s) = song(&st.db, id).await? else { return Err(Refusal::NotFound) };
    let (mut fields, mut kept, in_file) = edit_of(&st.db, id).await?.unwrap_or_default();
    let mut before = std::mem::take(&mut kept);
    if let Some(only) = only {
        (before, kept) = before.into_iter().partition(|(k, _)| only.iter().any(|f| k == f || *k == as_it_was(f)));
        fields.retain(|k, _| !only.contains(k));
    }
    if before.is_empty() {
        return Err(Refusal::Conflict("This song's details weren't changed here: there's nothing to undo".into()));
    }
    let path = place(st, &s)?;
    let Some(_hold) = library::hold_scans(&st.scan).await else {
        return Err(Refusal::Conflict("The library is being scanned: try again when it's done".into()));
    };
    if in_file {
        if st.cfg.read_only {
            return Err(Refusal::Conflict("The server is read-only now: the file can't be changed back".into()));
        }
        let p = path.clone();
        let wrote = tokio::task::spawn_blocking(move || write_file(&p, &before)).await.map_err(|e| Refusal::Server(e.into()))?;
        if let Err(e) = wrote {
            return Err(Refusal::Conflict(format!("The file couldn't be changed back: {:#}", e.root_cause())));
        }
    }
    if kept.is_empty() {
        sqlx::query("DELETE FROM tag_edit WHERE track_id = ?").bind(id).execute(&st.db).await?;
    } else {
        sqlx::query("UPDATE tag_edit SET fields_json = ?, before_json = ? WHERE track_id = ?")
            .bind(Value::Object(fields.clone()).to_string())
            .bind(Value::Object(kept.clone()).to_string())
            .bind(id)
            .execute(&st.db)
            .await?;
    }
    let root = root(st, s.library_id).ok_or(Refusal::NotFound)?;
    library::reread_file(&st.db, s.library_id, &root, &s.rel_path, (!in_file && !kept.is_empty()).then_some(&fields)).await?;
    album_is_back(st, &s.album_id, &s.id).await?;
    info!(song = %format!("{} - {}", s.artist, s.title), file = %s.rel_path, by = %by, "details changed back");
    settle(st, std::slice::from_ref(&s.id)).await?;
    Ok(())
}

/// A song's details as `getSongTags` gives them: what they are, where the file is, whether they were changed here
/// (and what they were before), and what looks wrong with them.
pub async fn shown(st: &AppState, s: &Song) -> Result<Value> {
    let edit = edit_of(&st.db, &s.id).await?;
    let lib = st.libs.iter().find(|(id, _)| *id == s.library_id).map(|(_, l)| l.clone());
    let online = lib.as_ref().is_some_and(library::is_online);
    let album_songs: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM track WHERE album_id = ? AND missing_since IS NULL").bind(&s.album_id).fetch_one(&st.db).await?;
    let ignored: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tag_ignore WHERE track_id = ?").bind(&s.id).fetch_one(&st.db).await?;
    let spell = problems::Spelling::load(&st.db).await?;
    let mut v = json!({
        "id": s.id, "tags": s.tags(), "path": s.rel_path, "library": lib.map(|l| l.name).unwrap_or_default(),
        "suffix": s.suffix, "duration": s.duration_ms / 1000, "coverArt": s.id, "albumId": s.album_id, "albumSongs": album_songs,
        "edited": edit.is_some(), "inFile": edit.as_ref().is_some_and(|e| e.2), "canUndo": edit.is_some() && online,
        "canEdit": online, "writesFiles": !st.cfg.read_only,
        "problems": problems::kinds(s, &spell), "ignored": ignored > 0,
    });
    if let Some((_, before, _)) = edit {
        // (as tags are given: a field that had nothing is left out)
        let before: Patch = before.into_iter().filter(|(k, v)| FIELDS.contains(&k.as_str()) && !v.is_null()).collect();
        v["before"] = Value::Object(before);
    }
    Ok(v)
}
