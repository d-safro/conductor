//! YouTube Music from Google Takeout ("YouTube and YouTube Music"):
//! - music (library and uploads)/music library songs.csv: the songs in your library (→ liked), with titles.
//! - playlists/<name>-videos.csv: each playlist's video ids in order ("Liked music" → liked songs).
//! - history/watch-history.json: what you played, only the entries marked "YouTube Music" (not other YouTube).
//!
//! Takeout's folder and file names are in your language, so files are recognised by their columns, and the history by its
//! entries; so are the words around their titles ("Watched …", "… angesehen"). Playlist files only have video ids: the
//! titles come from the library file and the history. The HTML history can't be read: choose JSON
//! for "history" in Takeout.

use std::collections::{BTreeSet, HashMap};

use anyhow::Result;
use serde::Deserialize;

use super::{Files, Parsed, Play, Playlist, Song, csv::Table, parse_time, stem, text};

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct Watched {
    header: String,
    title: String,
    title_url: String,
    subtitles: Vec<Sub>,
    time: String,
}
#[derive(Deserialize, Default)]
#[serde(default)]
struct Sub {
    name: String,
}

fn video_id(url: &str) -> Option<String> {
    let (_, q) = url.split_once("v=")?;
    let id: String = q.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
    (id.len() == 11).then_some(id)
}

fn artist_of(name: &str) -> String {
    name.trim().trim_end_matches(" - Topic").trim().to_string()
}

/// Is this in the file? (Without reading all of another service's big JSON.)
fn has(b: &[u8], what: &[u8]) -> bool {
    b.windows(what.len()).any(|w| w == what)
}

/// "Watched …" as other languages have it: what comes before and after the title. For a history too short to tell by
/// itself (`watched_words`).
const WATCHED: &[(&str, &str)] = &[
    ("Has visto ", ""),
    ("Hai guardato ", ""),
    ("Vous avez regardé ", ""),
    ("", " angesehen"),
    ("Você assistiu a ", ""),
    ("Assistiu a ", ""),
    ("Viu ", ""),
    ("", " bekeken"),
    ("Obejrzano: ", ""),
    ("Obejrzano ", ""),
    ("Tittade på ", ""),
    ("Просмотрено видео ", ""),
    ("", " izlendi"),
    ("", " を視聴しました"),
];

/// What this history has around its titles: whatever nearly all of them begin and end with, in any language. With few
/// entries that could be part of the titles (one artist, one album), so then only words that are known.
fn watched_words(rows: &[Watched]) -> (String, String) {
    let titles: Vec<&str> = rows.iter().filter(|w| video_id(&w.title_url).is_some()).map(|w| w.title.as_str()).collect::<BTreeSet<_>>().into_iter().collect();
    let most = |f: &dyn Fn(&str) -> bool, percent: usize| titles.iter().filter(|t| f(t)).count() * 100 >= titles.len() * percent;
    if titles.is_empty() || most(&|t| t.starts_with("Watched "), 50) {
        return ("Watched ".into(), String::new());
    }
    if titles.len() >= 30 {
        let turned: Vec<String> = titles.iter().map(|t| t.chars().rev().collect()).collect();
        let before = shared_start(&titles);
        let after = shared_start(&turned.iter().map(String::as_str).collect::<Vec<_>>());
        if !before.is_empty() || !after.is_empty() {
            return (before, after.chars().rev().collect());
        }
    }
    let known = WATCHED.iter().find(|(b, a)| most(&|t| t.starts_with(b) && t.ends_with(a), 80));
    known.map(|(b, a)| (b.to_string(), a.to_string())).unwrap_or_default()
}

/// What at least 9 of 10 of these begin with, as whole words (or up to a sign or a letter of a script without spaces).
fn shared_start(titles: &[&str]) -> String {
    let mut start = String::new();
    loop {
        let mut next: HashMap<char, usize> = HashMap::new();
        for t in titles {
            if let Some(c) = t.strip_prefix(start.as_str()).and_then(|r| r.chars().next()) {
                *next.entry(c).or_default() += 1;
            }
        }
        match next.into_iter().max_by_key(|(_, n)| *n) {
            Some((c, n)) if n * 10 >= titles.len() * 9 => start.push(c),
            _ => break,
        }
    }
    let spaced = |c: char| c.is_alphanumeric() && (c as u32) < 0x1100; // not Chinese, Japanese or Korean
    start.truncate(start.trim_end_matches(spaced).len());
    start
}

pub fn parse(files: &Files, out: &mut Parsed) -> Result<bool> {
    let mut mine = false;
    let mut known: HashMap<String, Song> = HashMap::new();
    // the library: titles for the ids
    for (_, b) in files.named(|n| n.to_lowercase().ends_with(".csv")) {
        let Some(t) = Table::parse(&text(b), &["Video ID", "Video Id"]) else { continue };
        if !t.has(&["Song Title"]) {
            continue;
        }
        out.sources.insert("YouTube Music library (Takeout)".into());
        mine = true;
        for r in &t.rows {
            let id = t.get(r, &["Video ID", "Video Id"]).to_string();
            let mut s = Song::named(
                t.get(r, &["Song Title"]),
                &artist_of(t.get(r, &["Artist Name 1", "Artist Names", "Artist Name"]).split(',').next().unwrap_or("")),
                t.get(r, &["Album Title"]),
            );
            s.youtube = Some(id.clone()).filter(|i| !i.is_empty());
            out.liked.push((s.clone(), None));
            known.insert(id, s);
        }
    }
    // what you played on YouTube Music
    let mut history = vec![];
    for (path, b) in files.named(|_| true) {
        let name = super::base(path).to_lowercase();
        let named = name.starts_with("watch-history") || name.starts_with("watch history");
        if !named && !(name.ends_with(".json") && has(b, b"\"YouTube Music\"") && has(b, b"\"titleUrl\"")) {
            continue;
        }
        if path.to_lowercase().ends_with(".html") {
            out.notes.push("The YouTube history is in HTML: export it again choosing JSON for \"history\" in Takeout.".into());
            continue;
        }
        let Ok(mut rows) = serde_json::from_slice::<Vec<Watched>>(text(b).as_bytes()) else { continue };
        if !named {
            // under another name, only what is surely a play: not the searches
            rows.retain(|w| w.title_url.contains("/watch?") && video_id(&w.title_url).is_some());
            if !rows.iter().any(|w| w.header == "YouTube Music") {
                continue;
            }
        }
        let (before, after) = watched_words(&rows);
        out.sources.insert("YouTube Music history (Takeout)".into());
        mine = true;
        for w in rows.into_iter().filter(|w| w.header == "YouTube Music") {
            let Some(at) = parse_time(&w.time) else { continue };
            let id = video_id(&w.title_url);
            let song = match id.as_ref().and_then(|i| known.get(i)) {
                Some(s) => s.clone(),
                None => {
                    let title = w.title.strip_prefix(before.as_str()).or(w.title.strip_prefix("Watched ")).unwrap_or(&w.title);
                    let title = title.strip_suffix(after.as_str()).unwrap_or(title);
                    let mut s = Song::named(title, &w.subtitles.first().map(|x| artist_of(&x.name)).unwrap_or_default(), "");
                    s.youtube = id.clone();
                    s
                }
            };
            if let Some(i) = &id {
                known.entry(i.clone()).or_insert_with(|| song.clone());
            }
            history.push(Play { song, at, ms_played: None });
        }
    }
    out.plays.extend(history);
    // playlists: ids in order
    let mut untitled = 0;
    for (path, b) in files.named(|n| n.to_lowercase().ends_with(".csv")) {
        let Some(t) = Table::parse(&text(b), &["Video ID", "Video Id"]) else { continue };
        if t.has(&["Song Title"]) || t.has(&["Playlist ID", "Playlist Id"]) {
            continue;
        }
        mine = true;
        out.sources.insert("YouTube Music playlists (Takeout)".into());
        let name = stem(path).trim_end_matches("-videos").trim_end_matches(" videos").trim().to_string();
        let lower = name.to_lowercase();
        if lower.starts_with("liked videos") || lower.starts_with("watch later") {
            continue; // YouTube, not music
        }
        let mut songs = vec![];
        for r in &t.rows {
            let id = t.get(r, &["Video ID", "Video Id"]);
            match known.get(id) {
                Some(s) => songs.push(s.clone()),
                None => untitled += 1,
            }
        }
        if lower.starts_with("liked music") {
            out.liked.extend(songs.into_iter().map(|s| (s, None)));
        } else {
            out.playlists.push(Playlist { name, description: String::new(), songs, source: None });
        }
    }
    if untitled > 0 {
        out.notes.push(format!(
            "{untitled} playlist songs only have a YouTube video id in Takeout (not in your library or history), so they can't be matched."
        ));
    }
    Ok(mine)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use crate::import::{Files, parse_files};

    #[test]
    fn takeout() {
        let f = |n: &str, b: &str| (n.to_string(), b.as_bytes().to_vec());
        let p = parse_files(&Files {
            files: vec![
                f(
                    "Takeout/YouTube and YouTube Music/music (library and uploads)/music library songs.csv",
                    "Video ID,Song Title,Album Title,Artist Name 1\nAAAAAAAAAA1,Once in a Lifetime,Remain in Light,Talking Heads\n",
                ),
                f(
                    "Takeout/YouTube and YouTube Music/playlists/Road-videos.csv",
                    "Video ID,Playlist Video Creation Timestamp\nBBBBBBBBBB2,2024-01-01T00:00:00+00:00\nAAAAAAAAAA1,2024-01-01T00:00:00+00:00\nCCCCCCCCCC3,2024-01-01T00:00:00+00:00\n",
                ),
                f("Takeout/YouTube and YouTube Music/playlists/playlists.csv", "Playlist ID,Playlist Title (Original)\nPL1,Road\n"),
                f("Takeout/YouTube and YouTube Music/playlists/Liked music-videos.csv", "Video ID,Playlist Video Creation Timestamp\nBBBBBBBBBB2,2024-01-01T00:00:00+00:00\n"),
                f(
                    "Takeout/YouTube and YouTube Music/history/watch-history.json",
                    r#"[{"header":"YouTube Music","title":"Watched Psycho Killer","titleUrl":"https://music.youtube.com/watch?v=BBBBBBBBBB2",
                         "subtitles":[{"name":"Talking Heads - Topic","url":"x"}],"time":"2024-02-01T10:00:00.000Z","products":["YouTube"],"activityControls":["YouTube watch history"]},
                        {"header":"YouTube","title":"Watched a cat video","titleUrl":"https://www.youtube.com/watch?v=DDDDDDDDDD4","time":"2024-02-01T11:00:00Z"}]"#,
                ),
            ],
        })
        .unwrap();
        assert_eq!(p.plays.len(), 1, "only YouTube Music");
        assert_eq!((p.plays[0].song.title.as_str(), p.plays[0].song.artist.as_str()), ("Psycho Killer", "Talking Heads"));
        assert_eq!(p.playlists.len(), 1);
        let t: Vec<&str> = p.playlists[0].songs.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(t, ["Psycho Killer", "Once in a Lifetime"], "titles from history and library, in order");
        assert_eq!(p.liked.len(), 2, "library songs and Liked music");
        assert!(p.notes.iter().any(|n| n.starts_with("1 playlist songs")));
    }

    /// The history of a Google account in another language: its titles have other words around them, and the file may
    /// have another name.
    #[test]
    fn a_history_in_another_language() {
        let row = |n: usize, title: String| {
            json!({ "header": if n % 3 == 2 { "YouTube" } else { "YouTube Music" }, "title": title, "titleUrl": format!("https://music.youtube.com/watch?v=BBBBBBBB{n:03}"),
                "subtitles": [{ "name": "Talking Heads - Topic" }], "time": format!("2024-02-01T10:{:02}:00.000Z", n % 60) })
        };
        let read = |file: &str, rows: Vec<Value>| -> Vec<String> {
            let p = parse_files(&Files { files: vec![(format!("Takeout/YouTube/{file}"), json!(rows).to_string().into_bytes())] }).unwrap();
            p.plays.into_iter().map(|x| x.song.title).collect()
        };
        // one song only: by the words that are known
        for (file, title) in [
            ("history/watch-history.json", "Watched Psycho Killer"),
            ("historial/watch-history.json", "Has visto Psycho Killer"),
            ("cronologia/cronologia visualizzazioni.json", "Hai guardato Psycho Killer"),
            ("Verlauf/Wiedergabeverlauf.json", "Psycho Killer angesehen"),
        ] {
            assert_eq!(read(file, vec![row(0, title.into())]), ["Psycho Killer"], "{file}: {title}");
        }
        // a whole history: any language, also with a few entries of another shape
        let songs: Vec<String> = (0..60).map(|n| format!("{} song {n} {}", ["The", "A", "My", "Our"][n % 4], ["blue", "red", "tiny"][n % 7 % 3])).collect();
        let mine: Vec<&String> = songs.iter().enumerate().filter(|(n, _)| n % 3 != 2).map(|(_, s)| s).collect();
        for (before, after) in [("Megnézte: ", ""), ("Olet katsonut videon ", ""), ("„", "“ angesehen"), ("", "을(를) 시청했습니다"), ("看过 ", ""), ("", "")] {
            let mut rows: Vec<Value> = songs.iter().enumerate().map(|(n, s)| row(n, format!("{before}{s}{after}"))).collect();
            rows.push(row(62, "https://www.youtube.com/watch?v=BBBBBBBB062".into()));
            assert_eq!(read("x/y.json", rows).iter().collect::<Vec<_>>(), mine, "{before}…{after}");
        }
        // what was searched for isn't a play
        let search = json!([{ "header": "YouTube Music", "title": "Searched for abba", "titleUrl": "https://music.youtube.com/search?q=abba", "time": "2024-02-01T10:00:00Z" }]);
        assert!(parse_files(&Files { files: vec![("Takeout/YouTube/search-history.json".into(), search.to_string().into_bytes())] }).is_err());
    }
}
