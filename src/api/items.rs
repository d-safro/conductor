//! Rows from the database and how they look in the API (Subsonic "child", AlbumID3, ArtistID3).

use serde_json::{Value, json};

use super::{ApiError, Ctx};
use crate::{db::iso, shelf::Scope};

/// Songs with their album artist, this user's plays, rating and star, and whether they're in the user's library.
/// Bind the user id first.
fn track_select(scope: &Scope) -> String {
    format!(
        "SELECT t.*, al.artist_id AS album_artist_id, al.artist_name AS album_artist_name,
       an.play_count, an.last_played, an.rating, an.starred_at, {} AS in_library
  FROM track t JOIN album al ON al.id = t.album_id
  LEFT JOIN annotation an ON an.user_id = ? AND an.item_kind = 'track' AND an.item_id = t.id",
        scope.track("t")
    )
}

/// Albums, with the songs of them that are in the user's library (`lib_songs`, `lib_ms`).
fn album_select(scope: &Scope) -> String {
    let (songs, ms) = if scope.is_all() { ("al.song_count".into(), "al.duration_ms".into()) } else { scope.album_songs("al") };
    format!(
        "SELECT al.*, an.play_count, an.last_played, an.rating, an.starred_at, {songs} AS lib_songs, {ms} AS lib_ms
  FROM album al
  LEFT JOIN annotation an ON an.user_id = ? AND an.item_kind = 'album' AND an.item_id = al.id"
    )
}

/// Artists, with how many of their albums are in the user's library (`lib_albums`).
fn artist_select(scope: &Scope) -> String {
    let newest = |also: &str| format!("(SELECT id FROM album a WHERE a.artist_id = ar.id AND a.song_count > 0 {also} ORDER BY a.year DESC LIMIT 1)");
    let (albums, cover) = if scope.is_all() {
        ("ar.album_count".to_string(), newest(""))
    } else {
        // a picture from an album of yours, when you have one
        (scope.artist_albums("ar"), format!("COALESCE({}, {})", newest(&format!("AND {}", scope.album("a"))), newest("")))
    };
    format!(
        "SELECT ar.*, an.rating, an.starred_at, {cover} AS cover_album, {albums} AS lib_albums
  FROM artist ar
  LEFT JOIN annotation an ON an.user_id = ? AND an.item_kind = 'artist' AND an.item_id = ar.id"
    )
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct TrackRow {
    pub id: String,
    pub library_id: i64,
    pub rel_path: String,
    pub size: i64,
    pub suffix: String,
    pub content_type: String,
    pub bitrate: i64,
    pub sample_rate: i64,
    pub bit_depth: Option<i64>,
    pub channels: i64,
    pub duration_ms: i64,
    pub title: String,
    pub sort_title: String,
    pub artist_id: String,
    pub artist_name: String,
    /// its artists when there are several (JSON: see migration 0040)
    pub artists: Option<String>,
    pub album_id: String,
    pub album_name: String,
    pub disc: Option<i64>,
    pub number: Option<i64>,
    pub year: Option<i64>,
    pub genre: Option<String>,
    pub mbid: Option<String>,
    pub created_at: i64,
    pub isrc: Option<String>,
    pub rg_track_gain: Option<f64>,
    pub rg_track_peak: Option<f64>,
    pub rg_album_gain: Option<f64>,
    pub rg_album_peak: Option<f64>,
    // sound levelling: measured where the tags have nothing (crate::loudness)
    #[sqlx(default)]
    pub lm_loudness: Option<f64>,
    #[sqlx(default)]
    pub lm_peak: Option<f64>,
    #[sqlx(default)]
    pub lm_album_loudness: Option<f64>,
    #[sqlx(default)]
    pub lm_album_peak: Option<f64>,
    pub album_artist_id: String,
    pub album_artist_name: String,
    pub play_count: Option<i64>,
    pub last_played: Option<i64>,
    pub rating: Option<i64>,
    pub starred_at: Option<i64>,
    /// in the user's library (see `crate::shelf`); a song that isn't can still be played, and added
    pub in_library: bool,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct AlbumRow {
    pub id: String,
    pub name: String,
    pub sort_name: String,
    pub artist_id: String,
    pub artist_name: String,
    pub year: Option<i64>,
    pub genre: Option<String>,
    pub mbid: Option<String>,
    pub compilation: bool,
    pub song_count: i64,
    pub duration_ms: i64,
    pub created_at: i64,
    pub play_count: Option<i64>,
    pub last_played: Option<i64>,
    pub rating: Option<i64>,
    pub starred_at: Option<i64>,
    /// the songs of it in the user's library, and their length (0: the album isn't in the library; then
    /// `song_count` and `duration_ms` are the server's)
    pub lib_songs: i64,
    pub lib_ms: i64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ArtistRow {
    pub id: String,
    pub name: String,
    pub sort_name: String,
    pub mbid: Option<String>,
    pub album_count: i64,
    pub rating: Option<i64>,
    pub starred_at: Option<i64>,
    pub cover_album: Option<String>,
    /// the albums of theirs in the user's library (0: none; then `album_count` is the server's)
    pub lib_albums: i64,
}

impl TrackRow {
    /// Its levels: the tags', and what Conductor measured (sound levelling).
    pub fn levels(&self) -> crate::loudness::Levels {
        crate::loudness::Levels {
            track_gain: self.rg_track_gain,
            track_peak: self.rg_track_peak,
            album_gain: self.rg_album_gain,
            album_peak: self.rg_album_peak,
            loudness: self.lm_loudness,
            peak: self.lm_peak,
            album_loudness: self.lm_album_loudness,
            album_peak_measured: self.lm_album_peak,
        }
    }
}

fn put(v: &mut Value, k: &str, x: impl Into<Value>) {
    v.as_object_mut().unwrap().insert(k.into(), x.into());
}

pub fn song_json(t: &TrackRow) -> Value {
    let several: Vec<Value> = t.artists.as_deref().and_then(|a| serde_json::from_str(a).ok()).unwrap_or_default();
    let (artist, artists) = if several.is_empty() {
        (t.artist_name.clone(), vec![json!({ "id": t.artist_id, "name": t.artist_name })])
    } else {
        (several.iter().filter_map(|a| a["name"].as_str()).collect::<Vec<_>>().join(crate::library::ARTIST_JOINER), several)
    };
    let mut v = json!({
        "id": t.id,
        "parent": t.album_id,
        "isDir": false,
        "title": t.title,
        "album": t.album_name,
        "artist": artist,
        "coverArt": t.album_id,
        "size": t.size,
        "contentType": t.content_type,
        "suffix": t.suffix,
        "duration": t.duration_ms / 1000,
        "bitRate": t.bitrate,
        "samplingRate": t.sample_rate,
        "channelCount": t.channels,
        "path": t.rel_path,
        "created": iso(t.created_at),
        "albumId": t.album_id,
        "artistId": t.artist_id,
        "type": "music",
        "mediaType": "song",
        "isVideo": false,
        "playCount": t.play_count.unwrap_or(0),
        "userRating": t.rating.unwrap_or(0),
        "sortName": t.sort_title,
        "musicBrainzId": t.mbid.clone().unwrap_or_default(),
        "artists": artists,
        "displayArtist": artist,
        "albumArtists": [{ "id": t.album_artist_id, "name": t.album_artist_name }],
        "displayAlbumArtist": t.album_artist_name,
        "genres": t.genre.iter().flat_map(|g| crate::library::split_genres(g)).map(|g| json!({ "name": g })).collect::<Vec<_>>(),
    });
    if let Some(n) = t.number {
        put(&mut v, "track", n);
    }
    if let Some(d) = t.disc {
        put(&mut v, "discNumber", d);
    }
    if let Some(y) = t.year {
        put(&mut v, "year", y);
    }
    if let Some(g) = t.genre.as_deref().and_then(|g| crate::library::split_genres(g).into_iter().next()) {
        put(&mut v, "genre", g); // the first; all of them are in "genres"
    }
    // the tags', else what Conductor measured (sound levelling)
    let rg = crate::loudness::replay_gain(&t.levels());
    // OpenSubsonic's fields, always there (empty or 0 when not known), as Navidrome sends them: some apps expect them
    put(&mut v, "replayGain", Value::Object(rg));
    put(&mut v, "isrc", t.isrc.iter().cloned().collect::<Vec<_>>());
    put(&mut v, "bitDepth", t.bit_depth.unwrap_or(0));
    put(&mut v, "bpm", 0);
    put(&mut v, "comment", "");
    put(&mut v, "moods", Vec::<Value>::new());
    put(&mut v, "contributors", Vec::<Value>::new());
    put(&mut v, "displayComposer", "");
    put(&mut v, "explicitStatus", "");
    if let Some(p) = t.last_played {
        put(&mut v, "played", iso(p));
    }
    if let Some(s) = t.starred_at {
        put(&mut v, "starred", iso(s));
    }
    if !t.in_library {
        put(&mut v, "inLibrary", false); // on the server, not in your library (encore.library)
    }
    v
}

pub fn album_json(a: &AlbumRow) -> Value {
    let mut v = json!({
        "id": a.id,
        "name": a.name,
        "title": a.name,
        "album": a.name,
        "isDir": true,
        "parent": a.artist_id,
        "artist": a.artist_name,
        "artistId": a.artist_id,
        "coverArt": a.id,
        "songCount": if a.lib_songs > 0 { a.lib_songs } else { a.song_count },
        "duration": if a.lib_songs > 0 { a.lib_ms } else { a.duration_ms } / 1000,
        "created": iso(a.created_at),
        "playCount": a.play_count.unwrap_or(0),
        "userRating": a.rating.unwrap_or(0),
        "musicBrainzId": a.mbid.clone().unwrap_or_default(),
        "isCompilation": a.compilation,
        "sortName": a.sort_name,
        "artists": [{ "id": a.artist_id, "name": a.artist_name }],
        "displayArtist": a.artist_name,
        "genres": a.genre.iter().flat_map(|g| crate::library::split_genres(g)).map(|g| json!({ "name": g })).collect::<Vec<_>>(),
        "mediaType": "album",
        "releaseTypes": [],
        "recordLabels": [],
        "moods": [],
        "discTitles": [],
        "explicitStatus": "",
        "version": "",
        "releaseDate": {},
        "originalReleaseDate": {},
    });
    if let Some(y) = a.year {
        put(&mut v, "year", y);
        put(&mut v, "releaseDate", json!({ "year": y }));
        put(&mut v, "originalReleaseDate", json!({ "year": y }));
    }
    if let Some(g) = a.genre.as_deref().and_then(|g| crate::library::split_genres(g).into_iter().next()) {
        put(&mut v, "genre", g);
    }
    if let Some(p) = a.last_played {
        put(&mut v, "played", iso(p));
    }
    if let Some(s) = a.starred_at {
        put(&mut v, "starred", iso(s));
    }
    if a.lib_songs == 0 {
        put(&mut v, "inLibrary", false);
    }
    v
}

pub fn artist_json(a: &ArtistRow) -> Value {
    let mut v = json!({
        "id": a.id,
        "name": a.name,
        "albumCount": if a.lib_albums > 0 { a.lib_albums } else { a.album_count },
        "userRating": a.rating.unwrap_or(0),
        "musicBrainzId": a.mbid.clone().unwrap_or_default(),
        "sortName": a.sort_name,
        "roles": if a.album_count > 0 { json!(["albumartist", "artist"]) } else { json!(["artist"]) },
    });
    if a.lib_albums == 0 && a.album_count > 0 {
        put(&mut v, "inLibrary", false);
    }
    if let Some(c) = &a.cover_album {
        put(&mut v, "coverArt", c.clone());
    }
    if let Some(s) = a.starred_at {
        put(&mut v, "starred", iso(s));
    }
    v
}

/// Songs of the user's library that match (`library=server`: of the whole server). For the songs of a playlist, a
/// queue or a list of ids, which may be anyone's, there's [`tracks_any`].
pub async fn tracks_where(c: &Ctx, cond: &str, binds: &[&str], tail: &str) -> Result<Vec<TrackRow>, ApiError> {
    let mine = c.lists().track("t");
    tracks_any(c, &format!("{mine} AND ({cond})"), binds, tail).await
}

/// Songs on the server that match, in the user's library or not (each says which: `in_library`).
pub async fn tracks_any(c: &Ctx, cond: &str, binds: &[&str], tail: &str) -> Result<Vec<TrackRow>, ApiError> {
    let sql = format!("{} WHERE t.missing_since IS NULL AND ({cond}) {tail}", track_select(&c.scope));
    let mut q = sqlx::query_as::<_, TrackRow>(sqlx::AssertSqlSafe(sql.to_string())).bind(&c.user.id);
    for b in binds {
        q = q.bind(*b);
    }
    Ok(q.fetch_all(&c.st.db).await?)
}

pub async fn track(c: &Ctx, id: &str) -> Result<TrackRow, ApiError> {
    let sql = format!("{} WHERE t.id = ?", track_select(&c.scope));
    sqlx::query_as::<_, TrackRow>(sqlx::AssertSqlSafe(sql.to_string()))
        .bind(&c.user.id)
        .bind(id)
        .fetch_optional(&c.st.db)
        .await?
        .ok_or_else(|| ApiError::not_found("Song"))
}

/// Albums with a song in the user's library that match.
pub async fn albums_where(c: &Ctx, cond: &str, binds: &[&str], tail: &str) -> Result<Vec<AlbumRow>, ApiError> {
    let mine = c.lists().album("al");
    albums_any(c, &format!("{mine} AND ({cond})"), binds, tail).await
}

/// Albums on the server that match, in the user's library or not.
pub async fn albums_any(c: &Ctx, cond: &str, binds: &[&str], tail: &str) -> Result<Vec<AlbumRow>, ApiError> {
    let sql = format!("{} WHERE al.song_count > 0 AND ({cond}) {tail}", album_select(&c.scope));
    let mut q = sqlx::query_as::<_, AlbumRow>(sqlx::AssertSqlSafe(sql.to_string())).bind(&c.user.id);
    for b in binds {
        q = q.bind(*b);
    }
    Ok(q.fetch_all(&c.st.db).await?)
}

/// Artists with an album in the user's library that match.
pub async fn artists_where(c: &Ctx, cond: &str, binds: &[&str], tail: &str) -> Result<Vec<ArtistRow>, ApiError> {
    let mine = c.lists().artist("ar");
    artists_any(c, &format!("{mine} AND ({cond})"), binds, tail).await
}

/// Artists on the server that match, in the user's library or not.
pub async fn artists_any(c: &Ctx, cond: &str, binds: &[&str], tail: &str) -> Result<Vec<ArtistRow>, ApiError> {
    let sql = format!("{} WHERE ({cond}) {tail}", artist_select(&c.scope));
    let mut q = sqlx::query_as::<_, ArtistRow>(sqlx::AssertSqlSafe(sql.to_string())).bind(&c.user.id);
    for b in binds {
        q = q.bind(*b);
    }
    Ok(q.fetch_all(&c.st.db).await?)
}

/// Of these song ids, the ones in the user's library, in their order (all of them when the library is the server's).
pub async fn only_mine(c: &Ctx, ids: Vec<String>) -> Vec<String> {
    let lists = c.lists();
    if lists.is_all() {
        return ids;
    }
    let mine = lists.has(&c.st.db, crate::shelf::Kind::Song).await;
    ids.into_iter().filter(|id| mine.has(id)).collect()
}

/// How many songs to ask a "sounds like" for so that `n` of them are in the user's library: `n` when the library is
/// the server's, more when it's a part of it.
pub fn wider(c: &Ctx, n: usize) -> usize {
    if c.lists().is_all() { n } else { (n * 10).clamp(n, 3000) }
}

/// Which kind of item an id is.
pub async fn kind_of(c: &Ctx, id: &str) -> Result<Option<&'static str>, ApiError> {
    for (kind, table) in [("track", "track"), ("album", "album"), ("artist", "artist")] {
        let n: i64 =
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table} WHERE id = ?"))).bind(id).fetch_one(&c.st.db).await?;
        if n > 0 {
            return Ok(Some(kind));
        }
    }
    Ok(None)
}
