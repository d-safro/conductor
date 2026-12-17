//! Suggested fixes for a song's details, from several places, the likeliest first:
//! - `request`: the song Conductor fetched this file for (what was asked for is what it is);
//! - `deezer`, `musicbrainz`: the song looked up by its ISRC, or by its title and artist (or by your own words);
//! - `tidy`: the rules of `clean` (a number or the artist out of the title, a download's leftovers off);
//! - `file`: what the file's name and folders say, for what the tags don't;
//! - `library`: the way the rest of your library spells the artist or album.
//!
//! Each is a whole set of details from one place, with which of them differ from what the song has now and how
//! sure it is (0-100). The lookups can be turned off (`tags_online`).

use std::time::Duration;

use serde_json::{Value, json};

use super::{Patch, Song, clean, problems};
use crate::{
    api::AppState,
    catalog::text::{self, same_artist},
};

/// One place's suggestion.
#[derive(Debug, Clone)]
pub struct Suggestion {
    pub source: &'static str,
    /// where it's from, for a person
    pub name: String,
    pub confidence: i64,
    pub tags: Patch,
    /// a picture of the record there, to tell it by
    pub cover: Option<String>,
}

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}
fn n(v: &Value, k: &str) -> i64 {
    v.get(k).and_then(Value::as_i64).unwrap_or(0)
}
fn year_of(date: &str) -> Option<i64> {
    date.get(..4).and_then(|y| y.parse::<i64>().ok()).filter(|y| (1000..=2999).contains(y))
}

/// How alike a found song is to what's looked for: its title and artist, and how long it is. 0..1.
fn likeness(title: &str, artist: &str, secs: i64, found_title: &str, found_artist: &str, found_secs: i64) -> f64 {
    let t = text::ratio(&text::tk(title), &text::tk(found_title));
    let a = if artist.is_empty() {
        0.5
    } else if same_artist(artist, found_artist) {
        1.0
    } else {
        text::ratio(&text::ak(artist), &text::ak(found_artist)) * 0.6
    };
    let d = match (secs - found_secs).abs() {
        _ if secs <= 0 || found_secs <= 0 => 0.5,
        0..=3 => 1.0,
        4..=10 => 0.7,
        11..=25 => 0.3,
        _ => 0.0,
    };
    0.5 * t + 0.3 * a + 0.2 * d
}

/// A Deezer track (as `track/<id>` gives it) as details.
async fn deezer_tags(st: &AppState, t: &Value) -> (Patch, Option<String>) {
    let mut p = Patch::new();
    let mut put = |k: &str, v: Value| {
        if !v.is_null() && v != json!("") && v != json!(0) {
            p.insert(k.into(), v);
        }
    };
    put("title", json!(s(t, "title")));
    put("artist", json!(s(&t["artist"], "name")));
    put("album", json!(s(&t["album"], "title")));
    put("track", json!(n(t, "track_position")));
    put("disc", json!(n(t, "disk_number")));
    let date = if s(t, "release_date").is_empty() { s(&t["album"], "release_date") } else { s(t, "release_date") };
    put("year", year_of(date).map_or(Value::Null, Value::from));
    // the album's own artist and genre (one more call, kept for hours like every Deezer answer)
    let album_id = n(&t["album"], "id");
    if album_id > 0 {
        let al = st.catalog.dz.get(&format!("album/{album_id}"), &[]).await;
        put("albumArtist", json!(s(&al["artist"], "name")));
        let genres: Vec<&str> = al["genres"]["data"].as_array().into_iter().flatten().map(|g| s(g, "name")).filter(|g| !g.is_empty()).collect();
        put("genre", json!(genres.join("; ")));
    }
    let cover = Some(s(&t["album"], "cover_medium")).filter(|c| c.starts_with("https://")).map(String::from);
    (p, cover)
}

/// What Deezer has for the song: by its ISRC, else by title and artist (or `query`, your own words).
async fn from_deezer(st: &AppState, song: &Song, title: &str, artist: &str, query: Option<&str>) -> Vec<Suggestion> {
    let dz = &st.catalog.dz;
    let secs = song.duration_ms / 1000;
    // (found track, how sure)
    let mut found: Vec<(Value, i64)> = vec![];
    if query.is_none()
        && let Some(isrc) = song.isrc.as_deref().filter(|i| !i.trim().is_empty())
    {
        let t = dz.get(&format!("track/isrc:{}", isrc.trim()), &[]).await;
        if n(&t, "id") > 0 {
            found.push((t, 92));
        }
    }
    let q = match query {
        Some(q) => q.to_string(),
        None if artist.is_empty() => text::clean_title(title),
        None => format!("artist:\"{}\" track:\"{}\"", artist.replace('"', ""), text::clean_title(title).replace('"', "")),
    };
    let mut hits = dz.list("search", &[("q", &q), ("limit", "10")]).await;
    if hits.is_empty() && query.is_none() && !artist.is_empty() {
        // (Deezer's field search is strict: the plain words find more)
        hits = dz.list("search", &[("q", &format!("{artist} {}", text::clean_title(title))), ("limit", "10")]).await;
    }
    let mut scored: Vec<(f64, &Value)> = hits
        .iter()
        .map(|h| (likeness(title, artist, secs, s(h, "title"), s(&h["artist"], "name"), n(h, "duration")), h))
        .collect();
    // your own words: what they found, as it came (the song's own details say nothing about what you meant); else
    // only what's like the song, the likest first
    if query.is_none() {
        scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    }
    let keep = if query.is_some() { 5 } else { 3 };
    for (i, (score, h)) in scored.into_iter().enumerate().take(keep) {
        if query.is_none() && score < 0.6 {
            continue;
        }
        let id = n(h, "id");
        if id <= 0 || found.iter().any(|(t, _)| n(t, "id") == id) {
            continue;
        }
        let full = dz.get(&format!("track/{id}"), &[]).await;
        let t = if n(&full, "id") > 0 { full } else { h.clone() };
        let sure = match query {
            Some(_) => 80 - 8 * i as i64,
            None => (90.0 * score) as i64,
        };
        found.push((t, sure.clamp(1, 90)));
    }
    let mut out = vec![];
    for (t, sure) in found {
        let (tags, cover) = deezer_tags(st, &t).await;
        out.push(Suggestion { source: "deezer", name: "Deezer".into(), confidence: sure, tags, cover });
    }
    out
}

/// What MusicBrainz has for the song, by title and artist (or `query`).
async fn from_musicbrainz(st: &AppState, song: &Song, title: &str, artist: &str, query: Option<&str>) -> Vec<Suggestion> {
    let quoted = |x: &str| format!("\"{}\"", x.replace(['"', '\\'], ""));
    let q = match query {
        Some(q) => q.to_string(),
        None if artist.is_empty() => format!("recording:{}", quoted(&text::clean_title(title))),
        None => format!("recording:{} AND artist:{}", quoted(&text::clean_title(title)), quoted(artist)),
    };
    let Ok(Some(found)) = crate::wiki::mb_get(st, "recording", &[("query", &q), ("limit", "8")]).await else { return vec![] };
    let secs = song.duration_ms / 1000;
    let mut out: Vec<Suggestion> = vec![];
    for r in found["recordings"].as_array().into_iter().flatten() {
        let credit: String = r["artist-credit"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|c| format!("{}{}", s(c, "name"), s(c, "joinphrase")))
            .collect();
        let score = likeness(title, artist, secs, s(r, "title"), &credit, n(r, "length") / 1000);
        if query.is_none() && score < 0.6 {
            continue;
        }
        let mut p = Patch::new();
        p.insert("title".into(), json!(s(r, "title")));
        if !credit.trim().is_empty() {
            p.insert("artist".into(), json!(credit.trim()));
        }
        // the record it's on: an album before a single or a compilation, the earliest of them
        let rank = |rel: &Value| {
            let g = &rel["release-group"];
            let kind = match s(g, "primary-type") {
                "Album" => 0,
                "EP" => 1,
                "Single" => 2,
                _ => 3,
            };
            let odd = g["secondary-types"].as_array().is_some_and(|x| !x.is_empty()) as i64;
            let official = (s(rel, "status") != "Official") as i64;
            (official, odd, kind, if s(rel, "date").is_empty() { "9999".to_string() } else { s(rel, "date").to_string() })
        };
        if let Some(rel) = r["releases"].as_array().into_iter().flatten().min_by_key(|rel| rank(rel)) {
            p.insert("album".into(), json!(s(rel, "title")));
            if let Some(y) = year_of(s(rel, "date")) {
                p.insert("year".into(), json!(y));
            }
            let aa: String =
                rel["artist-credit"].as_array().into_iter().flatten().map(|c| format!("{}{}", s(c, "name"), s(c, "joinphrase"))).collect();
            if !aa.trim().is_empty() {
                p.insert("albumArtist".into(), json!(aa.trim()));
            }
            if let Some(m) = rel["media"].as_array().and_then(|m| m.first()) {
                if n(m, "position") > 0 {
                    p.insert("disc".into(), json!(n(m, "position")));
                }
                let num = m["track"].as_array().and_then(|t| t.first()).map(|t| s(t, "number")).and_then(|x| x.parse::<i64>().ok());
                if let Some(x) = num.filter(|x| *x > 0) {
                    p.insert("track".into(), json!(x));
                }
            }
        }
        let sure = match query {
            Some(_) => n(r, "score") * 3 / 4 - 8 * out.len() as i64,
            None => (85.0 * score) as i64,
        };
        out.push(Suggestion { source: "musicbrainz", name: "MusicBrainz".into(), confidence: sure.clamp(1, 85), tags: p, cover: None });
        if out.len() >= if query.is_some() { 5 } else { 3 } {
            break;
        }
    }
    out
}

/// The song Conductor fetched this file for.
async fn from_request(st: &AppState, song: &Song, online: bool) -> Option<Suggestion> {
    let (key, title, artists, album): (String, String, String, String) =
        sqlx::query_as("SELECT key, title, artists_json, album FROM request WHERE local_id = ? ORDER BY asked_at DESC LIMIT 1")
            .bind(&song.id)
            .fetch_optional(&st.db)
            .await
            .ok()
            .flatten()?;
    let artists: Vec<String> = serde_json::from_str(&artists).unwrap_or_default();
    let mut tags = Patch::new();
    tags.insert("title".into(), json!(title));
    if let Some(a) = artists.first() {
        tags.insert("artist".into(), json!(a));
    }
    if !album.trim().is_empty() {
        tags.insert("album".into(), json!(album));
    }
    let mut cover = None;
    if online && let Some(id) = crate::catalog::dz_id(&key, 't') {
        let t = st.catalog.dz.get(&format!("track/{id}"), &[]).await;
        if n(&t, "id") > 0 {
            let (more, c) = deezer_tags(st, &t).await;
            for (k, v) in more {
                tags.entry(k).or_insert(v);
            }
            cover = c;
        }
    }
    Some(Suggestion { source: "request", name: "What you asked for".into(), confidence: 95, tags, cover })
}

/// Every place's suggestion for a song, the likeliest first, and the places asked. `query`: look the song up by
/// these words instead of its own title and artist (then only the lookups answer).
pub async fn suggest(st: &AppState, song: &Song, query: Option<&str>) -> anyhow::Result<(Vec<Suggestion>, Vec<&'static str>)> {
    let query = query.map(str::trim).filter(|q| !q.is_empty());
    let online = st.cfg.tags_online;
    let spell = problems::Spelling::load(&st.db).await?;
    let mut out: Vec<Suggestion> = vec![];
    let mut asked: Vec<&'static str> = vec![];
    // what the rules make of it: also the words the lookups search for (a tidied title finds more)
    let tidied = problems::fix(song, &spell);
    let now = song.tags();
    let text_of = |k: &str| tidied.get(k).or_else(|| now.get(k)).and_then(Value::as_str).unwrap_or("").to_string();
    let (title, artist) = (text_of("title"), text_of("artist"));
    if query.is_none() {
        asked.extend(["tidy", "file", "library", "request"]);
        if let Some(r) = from_request(st, song, online).await {
            out.push(r);
        }
        // the rules' fix, told apart by where each part is from
        let place = clean::from_path(&song.rel_path);
        let mut by_rule = Patch::new();
        let mut by_place = Patch::new();
        let mut by_library = Patch::new();
        let no_artist = clean::unknown(&song.artist);
        let split = clean::split_title(&clean::tidy(&song.title), (!no_artist).then_some(song.artist.as_str()), song.number);
        for (k, v) in &tidied {
            let from_place = !now.contains_key(k) && place.get(k) == Some(v) && split.as_ref().is_none_or(|sp| match k.as_str() {
                "artist" => sp.artist.is_none(),
                "track" => sp.track.is_none(),
                _ => true,
            });
            let spelt = matches!(k.as_str(), "artist" | "album" | "albumArtist")
                && now.get(k).and_then(Value::as_str).is_some_and(|cur| clean::tidy(cur) == cur && clean::spell_key(cur) == clean::spell_key(v.as_str().unwrap_or("")));
            let into = if from_place {
                &mut by_place
            } else if spelt {
                &mut by_library
            } else {
                &mut by_rule
            };
            into.insert(k.clone(), v.clone());
        }
        for (source, name, confidence, tags) in [
            ("tidy", "Tidied up", 70, by_rule),
            ("library", "As the rest of your library spells it", 60, by_library),
            ("file", "From the file's name and folders", 50, by_place),
        ] {
            if !tags.is_empty() {
                out.push(Suggestion { source, name: name.into(), confidence, tags, cover: None });
            }
        }
    }
    if online && !title.is_empty() {
        asked.extend(["deezer", "musicbrainz"]);
        let wait = Duration::from_secs(12);
        let (dz, mb) = tokio::join!(
            tokio::time::timeout(wait, from_deezer(st, song, &title, &artist, query)),
            tokio::time::timeout(wait, from_musicbrainz(st, song, &title, &artist, query)),
        );
        out.extend(dz.unwrap_or_default());
        out.extend(mb.unwrap_or_default());
    }
    // only what would change something; the same details from two places once (the surer one)
    out.retain(|x| !clean::changes(&now, &x.tags).is_empty());
    out.sort_by_key(|x| std::cmp::Reverse(x.confidence));
    let mut seen: Vec<Patch> = vec![];
    out.retain(|x| {
        let differing: Patch = clean::changes(&now, &x.tags).into_iter().map(|k| (k.to_string(), x.tags[k].clone())).collect();
        if seen.contains(&differing) {
            return false;
        }
        seen.push(differing);
        true
    });
    Ok((out, asked))
}

/// A suggestion as `getTagSuggestions` gives it.
pub fn json_of(now: &Patch, x: &Suggestion) -> Value {
    let mut v = json!({
        "source": x.source, "name": x.name, "confidence": x.confidence, "tags": x.tags,
        "changes": clean::changes(now, &x.tags),
    });
    if let Some(c) = &x.cover {
        v["coverUrl"] = json!(c);
    }
    v
}
