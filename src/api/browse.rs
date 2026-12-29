//! Browsing and searching: artists, albums, songs, lists, genres, starred, scan status.

use std::{collections::BTreeMap, sync::atomic::Ordering};

use serde_json::{Value, json};

use super::{
    ApiError, Ctx, Reply,
    items::{self, album_json, artist_json, song_json},
    ok,
};
use crate::{
    db::iso,
    library,
    shelf::{Has, Kind},
};

fn clamp(v: Option<i64>, default: i64, max: i64) -> i64 {
    v.unwrap_or(default).clamp(0, max)
}

pub async fn music_folders(c: &Ctx) -> Result<Reply, ApiError> {
    let f: Vec<Value> = c.st.libs.iter().map(|(id, l)| json!({ "id": id, "name": l.name })).collect();
    ok(json!({ "musicFolders": { "musicFolder": f } }))
}

/// The music folders an app picked (`musicFolderId`, once or more), or all of them. A folder that isn't there is
/// "not found" (code 70), as in Navidrome, rather than a list of everything that looks like the folder's.
pub(crate) struct Folders(Option<String>);

impl Folders {
    pub(crate) fn of(c: &Ctx) -> Result<Self, ApiError> {
        let asked: Vec<&str> = c.p.all("musicFolderId").into_iter().map(str::trim).filter(|v| !v.is_empty()).collect();
        if asked.is_empty() {
            return Ok(Self(None));
        }
        let mut ids = vec![];
        for a in asked {
            match a.parse::<i64>().ok().filter(|id| c.st.libs.iter().any(|(l, _)| l == id)) {
                Some(id) => ids.push(id.to_string()),
                None => return Err(ApiError::new(70, format!("Music folder {a} not found"))),
            }
        }
        // (numbers checked against the folders: safe in the SQL)
        Ok(Self(Some(ids.join(","))))
    }

    /// A song (`t`) in the folders.
    pub(crate) fn tracks(&self) -> String {
        match &self.0 {
            None => "1".into(),
            Some(ids) => format!("t.library_id IN ({ids})"),
        }
    }

    /// An album (`al`) with a song in the folders.
    pub(crate) fn albums(&self) -> String {
        match &self.0 {
            None => "1".into(),
            Some(ids) => format!(
                "EXISTS (SELECT 1 FROM track f WHERE f.album_id = al.id AND f.missing_since IS NULL AND f.library_id IN ({ids}))"
            ),
        }
    }

    /// An artist (`ar`) with an album or a song in the folders.
    pub(crate) fn artists(&self) -> String {
        match &self.0 {
            None => "1".into(),
            Some(ids) => format!(
                "(EXISTS (SELECT 1 FROM album fa JOIN track f ON f.album_id = fa.id
                   WHERE fa.artist_id = ar.id AND f.missing_since IS NULL AND f.library_id IN ({ids}))
                  OR EXISTS (SELECT 1 FROM track f WHERE f.artist_id = ar.id AND f.missing_since IS NULL AND f.library_id IN ({ids})))"
            ),
        }
    }

    pub(crate) fn all(&self) -> bool {
        self.0.is_none()
    }

    /// The picked folders' numbers (None: all of them), as a list and as they go into SQL.
    pub(crate) fn ids(&self) -> Option<Vec<i64>> {
        self.0.as_ref().map(|ids| ids.split(',').filter_map(|i| i.parse().ok()).collect())
    }
    pub(crate) fn csv(&self) -> Option<&str> {
        self.0.as_deref()
    }
}

fn index_letter(sort: &str) -> String {
    match sort.chars().next() {
        Some(ch) if ch.is_alphabetic() => ch.to_uppercase().collect(),
        _ => "#".into(),
    }
}

pub async fn artists(c: &Ctx, old_style: bool) -> Result<Reply, ApiError> {
    let folders = Folders::of(c)?;
    let rows = items::artists_where(c, &format!("ar.album_count > 0 AND {}", folders.artists()), &[], "ORDER BY ar.sort_name").await?;
    let mut groups: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for a in &rows {
        groups.entry(index_letter(&a.sort_name)).or_default().push(artist_json(a));
    }
    let index: Vec<Value> = groups.into_iter().map(|(name, artist)| json!({ "name": name, "artist": artist })).collect();
    let last = c.st.scan.last_scan.load(Ordering::Relaxed) * 1000;
    if old_style {
        ok(json!({ "indexes": { "lastModified": last, "ignoredArticles": "The An A", "index": index } }))
    } else {
        ok(json!({ "artists": { "lastModified": last, "ignoredArticles": "The An A", "index": index } }))
    }
}

pub async fn artist(c: &Ctx) -> Result<Reply, ApiError> {
    let id = c.p.req("id")?;
    let a =
        items::artists_any(c, "ar.id = ?", &[id], "").await?.into_iter().next().ok_or_else(|| ApiError::not_found("Artist"))?;
    let albums = artist_albums(c, id).await?;
    let mut v = artist_json(&a);
    v["album"] = albums.iter().map(album_json).collect();
    ok(json!({ "artist": v }))
}

pub async fn album(c: &Ctx) -> Result<Reply, ApiError> {
    let id = c.p.req("id")?;
    let a =
        items::albums_any(c, "al.id = ?", &[id], "").await?.into_iter().next().ok_or_else(|| ApiError::not_found("Album"))?;
    let songs = album_songs(c, id, "ORDER BY COALESCE(t.disc, 1), t.number, t.sort_title").await?;
    let mut v = album_json(&a);
    v["songCount"] = songs.len().into();
    v["duration"] = (songs.iter().map(|t| t.duration_ms).sum::<i64>() / 1000).into();
    v["song"] = songs.iter().map(song_json).collect();
    ok(json!({ "album": v }))
}

/// An artist's albums: the ones in your library; when none is (you came from a search, a playlist…), all of them
/// (`library=server`: always all, each saying whether it's in your library).
async fn artist_albums(c: &Ctx, id: &str) -> Result<Vec<items::AlbumRow>, ApiError> {
    let order = "ORDER BY al.year, al.sort_name";
    let mine = items::albums_where(c, "al.artist_id = ?", &[id], order).await?;
    if mine.is_empty() { items::albums_any(c, "al.artist_id = ?", &[id], order).await } else { Ok(mine) }
}

/// An album's songs: the ones in your library; when none is, all of them (`library=server`: always all).
async fn album_songs(c: &Ctx, id: &str, order: &str) -> Result<Vec<items::TrackRow>, ApiError> {
    let mine = items::tracks_where(c, "t.album_id = ?", &[id], order).await?;
    if mine.is_empty() { items::tracks_any(c, "t.album_id = ?", &[id], order).await } else { Ok(mine) }
}

pub async fn song(c: &Ctx) -> Result<Reply, ApiError> {
    let t = items::track(c, c.p.req("id")?).await?;
    ok(json!({ "song": song_json(&t) }))
}

/// Folder-style browsing on top of artists and albums (for older apps).
pub async fn directory(c: &Ctx) -> Result<Reply, ApiError> {
    let id = c.p.req("id")?;
    match items::kind_of(c, id).await? {
        Some("artist") => {
            let a = items::artists_any(c, "ar.id = ?", &[id], "")
                .await?
                .into_iter()
                .next()
                .ok_or_else(|| ApiError::not_found("Artist"))?;
            let albums = artist_albums(c, id).await?;
            let mut d = json!({ "id": a.id, "name": a.name, "albumCount": albums.len(), "userRating": a.rating.unwrap_or(0),
                "child": albums.iter().map(album_json).collect::<Vec<_>>() });
            if let Some(s) = a.starred_at {
                d["starred"] = iso(s).into();
            }
            ok(json!({ "directory": d }))
        }
        Some("album") => {
            let a = items::albums_any(c, "al.id = ?", &[id], "")
                .await?
                .into_iter()
                .next()
                .ok_or_else(|| ApiError::not_found("Album"))?;
            let songs = album_songs(c, id, "ORDER BY COALESCE(t.disc, 1), t.number").await?;
            let mut d = json!({ "id": a.id, "name": a.name, "parent": a.artist_id, "songCount": songs.len(),
                "playCount": a.play_count.unwrap_or(0), "userRating": a.rating.unwrap_or(0),
                "child": songs.iter().map(song_json).collect::<Vec<_>>() });
            if let Some(p) = a.last_played {
                d["played"] = iso(p).into();
            }
            if let Some(s) = a.starred_at {
                d["starred"] = iso(s).into();
            }
            ok(json!({ "directory": d }))
        }
        _ => Err(ApiError::not_found("Directory")),
    }
}

pub async fn album_list(c: &Ctx, id3: bool) -> Result<Reply, ApiError> {
    let ty = c.p.req("type")?;
    let size = clamp(c.p.int("size"), 10, 500);
    let offset = c.p.int("offset").unwrap_or(0).max(0);
    let (from, to) = (c.p.int("fromYear").unwrap_or(0), c.p.int("toYear").unwrap_or(9999));
    let years = (from.to_string(), to.to_string());
    let genre_cond;
    let (cond, binds, order): (&str, Vec<&str>, &str) = match ty {
        "random" => ("1", vec![], "RANDOM()"),
        "newest" => ("1", vec![], "al.created_at DESC, al.id"),
        "frequent" => ("an.play_count > 0", vec![], "an.play_count DESC"),
        "recent" => ("an.last_played IS NOT NULL", vec![], "an.last_played DESC"),
        "starred" => ("an.starred_at IS NOT NULL", vec![], "an.starred_at DESC"),
        "highest" => ("an.rating > 0", vec![], "an.rating DESC"),
        "alphabeticalByName" => ("1", vec![], "al.sort_name"),
        "alphabeticalByArtist" => ("1", vec![], "al.artist_name COLLATE NOCASE, al.year"),
        "byYear" => {
            let (lo, hi) = if from > to { (&years.1, &years.0) } else { (&years.0, &years.1) };
            ("al.year BETWEEN ? AND ?", vec![lo.as_str(), hi.as_str()], if from > to { "al.year DESC" } else { "al.year ASC" })
        }
        "byGenre" => {
            genre_cond = format!("al.id IN (SELECT t.album_id FROM track t WHERE {})", crate::library::has_genre_sql("t.genre"));
            (genre_cond.as_str(), vec![c.p.req("genre")?], "al.sort_name")
        }
        other => return Err(ApiError::new(0, format!("Unknown list type: {other}"))),
    };
    let cond = format!("{cond} AND {}", Folders::of(c)?.albums());
    let rows = items::albums_where(c, &cond, &binds, &format!("ORDER BY {order} LIMIT {size} OFFSET {offset}")).await?;
    let list: Vec<Value> = rows.iter().map(album_json).collect();
    if id3 { ok(json!({ "albumList2": { "album": list } })) } else { ok(json!({ "albumList": { "album": list } })) }
}

pub async fn random_songs(c: &Ctx) -> Result<Reply, ApiError> {
    let size = clamp(c.p.int("size"), 10, 500);
    let mut cond = vec![Folders::of(c)?.tracks()];
    let mut binds: Vec<String> = vec![];
    if let Some(g) = c.p.get("genre").filter(|g| !g.is_empty()) {
        cond.push(crate::library::has_genre_sql("t.genre"));
        binds.push(g.into());
    }
    if let Some(y) = c.p.int("fromYear") {
        cond.push("t.year >= ?".into());
        binds.push(y.to_string());
    }
    if let Some(y) = c.p.int("toYear") {
        cond.push("t.year <= ?".into());
        binds.push(y.to_string());
    }
    let b: Vec<&str> = binds.iter().map(String::as_str).collect();
    let rows = items::tracks_where(c, &cond.join(" AND "), &b, &format!("ORDER BY RANDOM() LIMIT {size}")).await?;
    ok(json!({ "randomSongs": { "song": rows.iter().map(song_json).collect::<Vec<_>>() } }))
}

pub async fn songs_by_genre(c: &Ctx) -> Result<Reply, ApiError> {
    let g = c.p.req("genre")?;
    let count = clamp(c.p.int("count"), 10, 500);
    let offset = c.p.int("offset").unwrap_or(0).max(0);
    let rows = items::tracks_where(
        c,
        &format!("{} AND {}", crate::library::has_genre_sql("t.genre"), Folders::of(c)?.tracks()),
        &[g],
        &format!("ORDER BY t.album_name, COALESCE(t.disc, 1), t.number LIMIT {count} OFFSET {offset}"),
    )
    .await?;
    ok(json!({ "songsByGenre": { "song": rows.iter().map(song_json).collect::<Vec<_>>() } }))
}

pub async fn genres(c: &Ctx) -> Result<Reply, ApiError> {
    // each genre of a song counts ("Pop; Rock" is in Pop and in Rock); counted per genre value and album in SQL,
    // then split (a few thousand rows, not one per song)
    // (Navidrome counts in the folders an app picked, too)
    let in_folders = Folders::of(c)?.tracks();
    let mine = c.lists().track("t");
    let rows: Vec<(String, String, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT genre, album_id, COUNT(*) FROM track t WHERE genre IS NOT NULL AND genre != '' AND missing_since IS NULL
         AND {in_folders} AND {mine} GROUP BY genre, album_id"
    )))
    .fetch_all(&c.st.db)
    .await?;
    let mut by: std::collections::BTreeMap<String, (String, i64, std::collections::HashSet<String>)> = Default::default();
    for (g, album, n) in rows {
        for name in crate::library::split_genres(&g) {
            let e = by.entry(name.to_lowercase()).or_insert_with(|| (name.clone(), 0, Default::default()));
            e.1 += n;
            e.2.insert(album.clone());
        }
    }
    let g: Vec<Value> = by.into_values().map(|(n, s, a)| json!({ "value": n, "songCount": s, "albumCount": a.len() })).collect();
    ok(json!({ "genres": { "genre": g } }))
}

/// search3 / search2. An empty query (or `""`) lists everything, in name order, a page at a time (how apps copy the
/// library). Anything else is matched by `crate::search`: misspelt words, missing accents and signs are forgiven,
/// the best match comes first, and `artist:` `album:` `title:` `genre:` `year:` `lyrics:` narrow it. When no
/// song's names match as typed, the songs whose lyrics have the words are given too, after the near names (not
/// with `lyrics=false`: Encore asks for those itself, with `searchLyrics`).
pub async fn search(c: &Ctx, version: u8) -> Result<Reply, ApiError> {
    let typed = c.p.get("query").unwrap_or("").trim();
    let q = crate::search::Query::parse(typed);
    let folders = Folders::of(c)?;
    let body = if typed.trim_matches('"').trim().is_empty() {
        everything(c, &folders).await?
    } else if q.is_empty() {
        json!({ "artist": [], "album": [], "song": [] }) // only signs were typed: nothing is called that
    } else {
        matching(c, &q, &folders).await?
    };
    if version == 3 { ok(json!({ "searchResult3": body })) } else { ok(json!({ "searchResult2": body })) }
}

fn page(c: &Ctx, kind: &str, default: i64) -> (usize, usize) {
    let count = clamp(c.p.int(&format!("{kind}Count")), default, 500);
    (count as usize, c.p.int(&format!("{kind}Offset")).unwrap_or(0).max(0) as usize)
}

/// The whole library, in name order.
async fn everything(c: &Ctx, folders: &Folders) -> Result<Value, ApiError> {
    let limits = |kind: &str| {
        let (count, offset) = page(c, kind, 20);
        format!("LIMIT {count} OFFSET {offset}")
    };
    let artists = items::artists_where(
        c,
        &format!("ar.album_count > 0 AND {}", folders.artists()),
        &[],
        &format!("ORDER BY ar.sort_name, ar.id {}", limits("artist")),
    )
    .await?;
    let albums = items::albums_where(c, &folders.albums(), &[], &format!("ORDER BY al.sort_name, al.id {}", limits("album"))).await?;
    // the page's ids first (from the name-order index), then only those songs in full: apps that fetch the whole
    // library 500 at a time would otherwise sort every song for every page (1 s a page at 100,000 songs; now ~10 ms)
    let songs = items::tracks_any(
        c,
        &format!(
            "t.id IN (SELECT t.id FROM track t WHERE t.missing_since IS NULL AND {} AND {} ORDER BY t.sort_title, t.id {})",
            folders.tracks(),
            c.lists().track("t"),
            limits("song")
        ),
        &[],
        "ORDER BY t.sort_title, t.id",
    )
    .await?;
    Ok(json!({
        "artist": artists.iter().map(artist_json).collect::<Vec<_>>(),
        "album": albums.iter().map(album_json).collect::<Vec<_>>(),
        "song": songs.iter().map(song_json).collect::<Vec<_>>(),
    }))
}

/// `(?,?,…)` for `n` values.
fn marks(n: usize) -> String {
    format!("({})", vec!["?"; n].join(","))
}

/// The rows with these ids, in the ids' order (`fetch`: the rows of up to 500 ids, in any order).
async fn in_order<T, F>(ids: &[String], id_of: impl Fn(&T) -> &str, fetch: impl Fn(Vec<String>) -> F) -> Result<Vec<T>, ApiError>
where
    F: Future<Output = Result<Vec<T>, ApiError>>,
{
    let mut rows = std::collections::HashMap::new();
    for chunk in ids.chunks(500) {
        for r in fetch(chunk.to_vec()).await? {
            rows.insert(id_of(&r).to_string(), r);
        }
    }
    Ok(ids.iter().filter_map(|id| rows.remove(id)).collect())
}

pub(crate) async fn songs_in_order(c: &Ctx, ids: &[String]) -> Result<Vec<items::TrackRow>, ApiError> {
    in_order(ids, |t: &items::TrackRow| &t.id, |chunk| async move {
        let ids: Vec<&str> = chunk.iter().map(String::as_str).collect();
        items::tracks_any(c, &format!("t.id IN {}", marks(ids.len())), &ids, "").await
    })
    .await
}

/// What matches `q`, best first.
async fn matching(c: &Ctx, q: &crate::search::Query, folders: &Folders) -> Result<Value, ApiError> {
    let (song_page, album_page, artist_page) = (page(c, "song", 20), page(c, "album", 20), page(c, "artist", 20));
    // `lyrics:` asks for songs by their words: no albums or artists then
    let by_lyrics = q.lyrics.is_some();
    let want = crate::search::Want {
        songs: song_page.0 > 0,
        albums: album_page.0 > 0 && !by_lyrics,
        artists: artist_page.0 > 0 && !by_lyrics,
        libs: folders.ids(),
    };
    // what you play most comes first among songs that match as well as each other
    let plays: std::collections::HashMap<String, i64> = if want.songs && q.has_names() {
        sqlx::query_as("SELECT item_id, play_count FROM annotation WHERE user_id = ? AND item_kind = 'track' AND play_count > 0")
            .bind(&c.user.id)
            .fetch_all(&c.st.db)
            .await?
            .into_iter()
            .collect()
    } else {
        Default::default()
    };
    let names = crate::search::names(&c.st).await;
    let (found, names) = {
        let (q, want) = (q.clone(), want.clone());
        tokio::task::spawn_blocking(move || (names.find(&q, &want, &plays), names)).await.map_err(|e| ApiError::from(anyhow::anyhow!(e)))?
    };
    let cut = |list: &[u32], (count, offset): (usize, usize)| list.iter().skip(offset).take(count).copied().collect::<Vec<u32>>();
    // what's in your library comes first; then what else the server has (marked `inLibrary: false`: it plays, and
    // hearting it or adding it to a playlist puts it in your library)
    let lists = c.lists();
    let (my_songs, my_albums, my_artists) = if lists.is_all() {
        (Has::All, Has::All, Has::All)
    } else {
        (lists.has(&c.st.db, Kind::Song).await, lists.has(&c.st.db, Kind::Album).await, lists.has(&c.st.db, Kind::Artist).await)
    };
    fn mine_first(ids: Vec<String>, mine: &Has) -> Vec<String> {
        let (a, b): (Vec<String>, Vec<String>) = ids.into_iter().partition(|id| mine.has(id));
        a.into_iter().chain(b).collect()
    }
    // a page of the songs / albums / artists found, yours first
    let page_of = |found: &[u32], page: (usize, usize), mine: &Has, ids: &dyn Fn(&[u32]) -> Vec<String>| -> Vec<String> {
        if mine.is_all() {
            ids(&cut(found, page))
        } else {
            mine_first(ids(found), mine).into_iter().skip(page.1).take(page.0).collect()
        }
    };
    let (song_ids_of, album_ids_of, artist_ids_of) =
        (|l: &[u32]| names.song_ids(l), |l: &[u32]| names.album_ids(l), |l: &[u32]| names.artist_ids(l));
    let mine_sql = lists.track("t");

    let lyrics_too = c.p.bool("lyrics").unwrap_or(true);
    let lyric_songs = async |text: &str, count: usize, offset: usize| {
        let hits = crate::search::lyric_hits(&c.st, text, folders.csv(), Some(&mine_sql), count, offset).await;
        hits.into_iter().map(|h| h.track_id).collect::<Vec<String>>()
    };
    let song_ids = if let Some(text) = &q.lyrics {
        if q.has_names() {
            // the words in the lyrics, and the rest of what was typed in the names
            let named: std::collections::HashSet<String> = names.song_ids(&found.songs).into_iter().collect();
            let all = lyric_songs(text, 500, 0).await;
            all.into_iter().filter(|id| named.contains(id)).skip(song_page.1).take(song_page.0).collect()
        } else {
            lyric_songs(text, song_page.0, song_page.1).await
        }
    } else if (found.songs.is_empty() || found.loose) && want.songs && lyrics_too && !q.terms.is_empty() {
        // no song is called quite that: perhaps it's a line of one (after the songs whose names are near)
        let mut ids = page_of(&found.songs, (song_page.0 + song_page.1, 0), &my_songs, &song_ids_of);
        for id in lyric_songs(&q.terms.join(" "), song_page.0 + song_page.1, 0).await {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        ids.into_iter().skip(song_page.1).take(song_page.0).collect()
    } else {
        page_of(&found.songs, song_page, &my_songs, &song_ids_of)
    };
    let songs = songs_in_order(c, &song_ids).await?;

    // albums and artists: of the picked music folders only (looked at in the database, so the page is cut after)
    let (album_ids, artist_ids) = if folders.all() {
        (page_of(&found.albums, album_page, &my_albums, &album_ids_of), page_of(&found.artists, artist_page, &my_artists, &artist_ids_of))
    } else {
        let most = (3000, 0);
        (page_of(&found.albums, most, &my_albums, &album_ids_of), page_of(&found.artists, most, &my_artists, &artist_ids_of))
    };
    let mut albums = in_order(&album_ids, |a: &items::AlbumRow| &a.id, |chunk| async move {
        let ids: Vec<&str> = chunk.iter().map(String::as_str).collect();
        items::albums_any(c, &format!("al.id IN {} AND {}", marks(ids.len()), folders.albums()), &ids, "").await
    })
    .await?;
    let mut artists = in_order(&artist_ids, |a: &items::ArtistRow| &a.id, |chunk| async move {
        let ids: Vec<&str> = chunk.iter().map(String::as_str).collect();
        items::artists_any(c, &format!("ar.id IN {} AND ar.album_count > 0 AND {}", marks(ids.len()), folders.artists()), &ids, "").await
    })
    .await?;
    if !folders.all() {
        albums = albums.into_iter().skip(album_page.1).take(album_page.0).collect();
        artists = artists.into_iter().skip(artist_page.1).take(artist_page.0).collect();
    }
    Ok(json!({
        "artist": artists.iter().map(artist_json).collect::<Vec<_>>(),
        "album": albums.iter().map(album_json).collect::<Vec<_>>(),
        "song": songs.iter().map(song_json).collect::<Vec<_>>(),
    }))
}

/// `searchLyrics` (encore.search): the songs whose lyrics have the words, each with the line where.
pub async fn search_lyrics(c: &Ctx) -> Result<Reply, ApiError> {
    let text = c.p.get("query").unwrap_or("").trim().trim_matches('"').to_string();
    let folders = Folders::of(c)?;
    let count = clamp(c.p.int("count"), 20, 100) as usize;
    let offset = c.p.int("offset").unwrap_or(0).max(0) as usize;
    let hits = crate::search::lyric_hits(&c.st, &text, folders.csv(), Some(&c.lists().track("t")), count, offset).await;
    let ids: Vec<String> = hits.iter().map(|h| h.track_id.clone()).collect();
    let songs = songs_in_order(c, &ids).await?;
    let matches: Vec<Value> = hits
        .iter()
        .filter_map(|h| songs.iter().find(|s| s.id == h.track_id).map(|s| json!({ "line": h.line, "song": song_json(s) })))
        .collect();
    ok(json!({ "lyricsSearch": { "match": matches } }))
}

pub async fn starred(c: &Ctx, id3: bool) -> Result<Reply, ApiError> {
    // from the user's stars (an index), not by looking at every song
    let mine = |kind: &str, col: &str| {
        format!("{col} IN (SELECT item_id FROM annotation WHERE user_id = ? AND item_kind = '{kind}' AND starred_at IS NOT NULL)")
    };
    let me = [c.user.id.as_str()];
    let f = Folders::of(c)?;
    // (whatever you hearted, in your library or not: an artist you follow may have no album in it)
    let artists =
        items::artists_any(c, &format!("{} AND {}", mine("artist", "ar.id"), f.artists()), &me, "ORDER BY an.starred_at DESC").await?;
    let albums =
        items::albums_any(c, &format!("{} AND {}", mine("album", "al.id"), f.albums()), &me, "ORDER BY an.starred_at DESC").await?;
    let songs =
        items::tracks_any(c, &format!("{} AND {}", mine("track", "t.id"), f.tracks()), &me, "ORDER BY an.starred_at DESC").await?;
    let body = json!({
        "artist": artists.iter().map(artist_json).collect::<Vec<_>>(),
        "album": albums.iter().map(album_json).collect::<Vec<_>>(),
        "song": songs.iter().map(song_json).collect::<Vec<_>>(),
    });
    if id3 { ok(json!({ "starred2": body })) } else { ok(json!({ "starred": body })) }
}

pub async fn top_songs(c: &Ctx) -> Result<Reply, ApiError> {
    let artist = c.p.req("artist")?;
    let count = clamp(c.p.int("count"), 50, 500);
    let (cond, tail) = (
        "t.artist_name = ? COLLATE NOCASE OR al.artist_name = ? COLLATE NOCASE",
        format!("ORDER BY COALESCE(an.play_count, 0) DESC, an.rating DESC, t.year LIMIT {count}"),
    );
    // the artist's songs in your library; when you have none, the server's
    let mut rows = items::tracks_where(c, cond, &[artist, artist], &tail).await?;
    if rows.is_empty() {
        rows = items::tracks_any(c, cond, &[artist, artist], &tail).await?;
    }
    ok(json!({ "topSongs": { "song": rows.iter().map(song_json).collect::<Vec<_>>() } }))
}

/// Without outside sources yet: songs by the same artist and in the same genre, shuffled.
pub async fn scan_status(c: &Ctx) -> Result<Reply, ApiError> {
    let s = &c.st.scan;
    let last = s.last_scan.load(Ordering::Relaxed);
    let folders: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM album WHERE song_count > 0").fetch_one(&c.st.db).await.unwrap_or(0);
    let mut v = json!({ "scanning": s.scanning.load(Ordering::Relaxed), "count": s.count.load(Ordering::Relaxed),
        "folderCount": folders, "scanType": if s.last_full.load(Ordering::Relaxed) { "full" } else { "quick" },
        "elapsedTime": s.last_elapsed_ms.load(Ordering::Relaxed) / 1000 });
    if last > 0 {
        v["lastScan"] = iso(last).into();
    }
    ok(json!({ "scanStatus": v }))
}

pub async fn start_scan(c: &Ctx) -> Result<Reply, ApiError> {
    if !c.user.is_admin {
        return Err(ApiError::new(50, "Only admins can start a scan"));
    }
    let st = c.st.clone();
    let full = c.p.bool("fullScan").unwrap_or(false);
    tokio::spawn(async move {
        if let Err(e) = library::scan_next(&st.db, &st.libs, &st.scan, full).await {
            tracing::error!("scan failed: {e:#}");
        }
    });
    scan_status(c).await
}
