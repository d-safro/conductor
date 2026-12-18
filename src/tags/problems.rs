//! The songs whose details look wrong: no title, artist or album; the artist or a track number inside the title;
//! what a download left on it ("(Official Video)", a site's name); text read in the wrong alphabet; a name spelt
//! another way than the rest of the library spells it. Told by rule from what the library already knows, so the
//! whole library is looked through in one go, and each song comes with the fix the rules would make.

use std::collections::{HashMap, HashSet};

use anyhow::Result;
use serde_json::{Value, json};

use super::{Patch, SONG_SQL, Song, clean};
use crate::{api::AppState, db::Db};

/// What can look wrong, the gravest first.
pub const KINDS: &[&str] = &["noTitle", "noArtist", "garbled", "artistInTitle", "numberInTitle", "junk", "spelling", "noAlbum"];

/// How the library mostly spells each artist and album, to tell the odd ones out.
#[derive(Default)]
pub struct Spelling {
    /// an artist's name as few songs have it → as most have it
    artists: HashMap<String, String>,
    /// (album artist, album) as few songs have them → as most have them
    albums: HashMap<(String, String), (String, String)>,
}

impl Spelling {
    pub async fn load(db: &Db) -> Result<Self> {
        let mut out = Self::default();
        let names: Vec<(String, i64)> =
            sqlx::query_as("SELECT artist_name, COUNT(*) FROM track WHERE missing_since IS NULL GROUP BY artist_name").fetch_all(db).await?;
        let mut by_key: HashMap<String, Vec<(String, i64)>> = HashMap::new();
        for (name, n) in names {
            if !clean::unknown(&name) {
                by_key.entry(clean::spell_key(&name)).or_default().push((name, n));
            }
        }
        for (key, mut group) in by_key {
            if key.is_empty() || group.len() < 2 {
                continue;
            }
            group.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            // (a tie says nothing about which is right)
            if group[0].1 > group[1].1 {
                let best = group[0].0.clone();
                for (name, _) in group.into_iter().skip(1) {
                    out.artists.insert(name, best.clone());
                }
            }
        }
        let albums: Vec<(String, String, i64)> = sqlx::query_as(
            "SELECT al.artist_name, al.name, COUNT(*) FROM track t JOIN album al ON al.id = t.album_id
             WHERE t.missing_since IS NULL GROUP BY al.id",
        )
        .fetch_all(db)
        .await?;
        type Spelt = Vec<(String, String, i64)>;
        let mut by_key: HashMap<(String, String), Spelt> = HashMap::new();
        for (artist, name, n) in albums {
            if !clean::unknown(&name) {
                by_key.entry((clean::spell_key(&artist), clean::spell_key(&name))).or_default().push((artist, name, n));
            }
        }
        for (key, mut group) in by_key {
            if key.1.is_empty() || group.len() < 2 {
                continue;
            }
            group.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| (&a.0, &a.1).cmp(&(&b.0, &b.1))));
            if group[0].2 > group[1].2 {
                let best = (group[0].0.clone(), group[0].1.clone());
                for (artist, name, _) in group.into_iter().skip(1) {
                    out.albums.insert((artist, name), best.clone());
                }
            }
        }
        Ok(out)
    }

    fn artist(&self, name: &str) -> Option<&str> {
        self.artists.get(name).map(String::as_str)
    }

    fn album(&self, artist: &str, name: &str) -> Option<&(String, String)> {
        self.albums.get(&(artist.to_string(), name.to_string()))
    }
}

/// What looks wrong with a song's details (see `KINDS`), the gravest first; nothing when they look fine.
pub fn kinds(s: &Song, spell: &Spelling) -> Vec<&'static str> {
    let mut out = vec![];
    let no_artist = clean::unknown(&s.artist);
    let untitled = s.title.trim().is_empty() || s.title == s.stem();
    let split = clean::split_title(&clean::tidy(&s.title), Some(&s.artist), s.number);
    if untitled && (no_artist || split.is_some() || clean::tidy(&s.title) != s.title.trim()) {
        out.push("noTitle");
    }
    if no_artist {
        out.push("noArtist");
    }
    let texts = [&s.title, &s.artist, &s.album, &s.album_artist];
    if texts.iter().any(|t| clean::garbled(t)) {
        out.push("garbled");
    }
    if let Some(sp) = &split {
        // "Artist - Title" as the title (with no artist, that's told by noTitle / noArtist already)
        if sp.title != clean::tidy(&s.title) && (sp.artist.is_some() || !no_artist) && sp.track.is_none_or(|_| has_dash(&s.title, sp)) {
            out.push("artistInTitle");
        }
        if sp.track.is_some() {
            out.push("numberInTitle");
        }
    }
    // (text in the wrong alphabet is "garbled", not junk)
    let junk = |t: &str| !clean::unknown(t) && clean::ungarble(t).is_none() && clean::tidy(t) != t.trim();
    if texts.iter().any(|t| junk(t)) {
        out.push("junk");
    }
    if spell.artist(&s.artist).is_some() || spell.artist(&s.album_artist).is_some() || spell.album(&s.album_artist, &s.album).is_some() {
        out.push("spelling");
    }
    if clean::unknown(&s.album) {
        out.push("noAlbum");
    }
    out.sort_by_key(|k| KINDS.iter().position(|x| x == k));
    out.dedup();
    out
}

/// Did the split take an artist off the title (and not only a number)?
fn has_dash(title: &str, sp: &clean::Split) -> bool {
    let rest = clean::tidy(title);
    sp.artist.is_some() || [" - ", " – ", " — "].iter().any(|d| rest.contains(d) && !sp.title.contains(d))
}

/// The fix the rules would make, with nothing looked up: the text tidied, a number and artist taken out of the
/// title, what the file's place says for what's missing, the library's usual spelling. Only what would change.
pub fn fix(s: &Song, spell: &Spelling) -> Patch {
    let now = s.tags();
    let mut p = Patch::new();
    let no_artist = clean::unknown(&s.artist);
    let mut title = clean::tidy(&s.title);
    let mut artist = if no_artist { None } else { Some(clean::tidy(&s.artist)) };
    if let Some(sp) = clean::split_title(&title, artist.as_deref(), s.number) {
        title = sp.title;
        if let Some(a) = sp.artist {
            artist = Some(a);
        }
        if let Some(n) = sp.track {
            p.insert("track".into(), json!(n));
        }
    }
    p.insert("title".into(), json!(title));
    if let Some(a) = &artist {
        p.insert("artist".into(), json!(a));
    }
    if !clean::unknown(&s.album) {
        p.insert("album".into(), json!(clean::tidy(&s.album)));
    }
    if !clean::unknown(&s.album_artist) && s.album_artist != s.artist {
        p.insert("albumArtist".into(), json!(clean::tidy(&s.album_artist)));
    }
    // what's still missing, from where the file is and what it's called
    let place = clean::from_path(&s.rel_path);
    for k in ["artist", "album", "track", "year"] {
        if !now.contains_key(k)
            && !p.contains_key(k)
            && let Some(v) = place.get(k)
        {
            p.insert(k.into(), v.clone());
        }
    }
    // the library's usual spelling
    let spelt = |name: &str| spell.artist(name).map(String::from);
    if let Some(a) = p.get("artist").and_then(Value::as_str).and_then(spelt).or_else(|| if p.contains_key("artist") { None } else { spelt(&s.artist) }) {
        p.insert("artist".into(), json!(a));
    }
    if let Some((aa, al)) = spell.album(&s.album_artist, &s.album) {
        p.insert("album".into(), json!(al));
        p.insert("albumArtist".into(), json!(aa));
    } else if let Some(aa) = spelt(&s.album_artist) {
        p.insert("albumArtist".into(), json!(aa));
    }
    let differs = clean::changes(&now, &p);
    p.retain(|k, _| differs.contains(&k.as_str()));
    p
}

/// The songs whose details look wrong, as `getTagProblems` gives them: the gravest first, a page at a time, each
/// with what looks wrong and the fix the rules would make. `kind`: only songs with this problem. `ignored`: the
/// songs set aside as fine instead.
pub async fn list(st: &AppState, kind: Option<&str>, ignored: bool, offset: usize, count: usize) -> Result<Value> {
    let songs: Vec<Song> = sqlx::query_as(sqlx::AssertSqlSafe(format!("{SONG_SQL} ORDER BY t.artist_name, t.album_name, t.disc, t.number, t.title")))
        .fetch_all(&st.db)
        .await?;
    let fine: HashSet<String> = sqlx::query_scalar("SELECT track_id FROM tag_ignore").fetch_all(&st.db).await?.into_iter().collect();
    let spell = Spelling::load(&st.db).await?;
    let mut counts: HashMap<&str, usize> = HashMap::new();
    let (mut found, mut set_aside) = (vec![], 0);
    for s in &songs {
        let ks = kinds(s, &spell);
        if ks.is_empty() {
            continue;
        }
        let is_fine = fine.contains(&s.id);
        set_aside += is_fine as usize;
        if is_fine != ignored {
            continue;
        }
        for k in &ks {
            *counts.entry(k).or_default() += 1;
        }
        if kind.is_none_or(|k| ks.contains(&k)) {
            found.push((s, ks));
        }
    }
    // the gravest first (the order they came in, by artist and album, within one)
    found.sort_by_key(|(_, ks)| KINDS.iter().position(|k| *k == ks[0]));
    let total = found.len();
    let page: Vec<Value> = found
        .into_iter()
        .skip(offset)
        .take(count)
        .map(|(s, ks)| {
            json!({
                "id": s.id, "tags": s.tags(), "path": s.rel_path, "coverArt": s.id, "duration": s.duration_ms / 1000,
                "problems": ks, "fix": fix(s, &spell),
            })
        })
        .collect();
    let counts: serde_json::Map<String, Value> = KINDS.iter().map(|k| (k.to_string(), json!(counts.get(k).copied().unwrap_or(0)))).collect();
    Ok(json!({ "total": total, "offset": offset, "counts": counts, "ignored": set_aside, "song": page }))
}

/// Set songs aside as fine the way they are (out of the list), or bring them back.
pub async fn ignore(db: &Db, ids: &[&str], on: bool) -> Result<()> {
    for id in ids {
        if on {
            sqlx::query("INSERT OR IGNORE INTO tag_ignore (track_id, at) VALUES (?, ?)").bind(id).bind(crate::db::now()).execute(db).await?;
        } else {
            sqlx::query("DELETE FROM tag_ignore WHERE track_id = ?").bind(id).execute(db).await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(rel: &str, title: &str, artist: &str, album: &str, number: Option<i64>) -> Song {
        Song {
            id: "x".into(),
            library_id: 1,
            rel_path: rel.into(),
            suffix: "mp3".into(),
            duration_ms: 200_000,
            title: title.into(),
            artist: artist.into(),
            album: album.into(),
            album_id: "al".into(),
            album_artist: artist.into(),
            number,
            disc: None,
            year: None,
            genre: None,
            isrc: None,
            mbid: None,
        }
    }

    #[test]
    fn names_what_looks_wrong_and_fixes_it() {
        let spell = Spelling::default();
        let check = |s: &Song, want: &[&str], fixed: Value| {
            assert_eq!(kinds(s, &spell), want, "{}", s.title);
            assert_eq!(Value::Object(fix(s, &spell)), fixed, "{}", s.title);
        };
        // a fine song
        check(&song("The Beatles/Past Masters/07 Hey Jude.flac", "Hey Jude", "The Beatles", "Past Masters", Some(7)), &[], json!({}));
        // no tags at all: everything from the file's name and place
        check(
            &song("The Beatles/Past Masters (1988)/07 - Hey Jude.mp3", "07 - Hey Jude", "[Unknown Artist]", "[Unknown Album]", None),
            &["noTitle", "noArtist", "numberInTitle", "noAlbum"],
            json!({ "title": "Hey Jude", "artist": "The Beatles", "album": "Past Masters", "track": 7, "year": 1988 }),
        );
        // "Artist - Title" as the title
        check(
            &song("dl/x.mp3", "The Beatles - Hey Jude (Official Video)", "[Unknown Artist]", "[Unknown Album]", None),
            &["noArtist", "artistInTitle", "junk", "noAlbum"],
            json!({ "title": "Hey Jude", "artist": "The Beatles" }),
        );
        check(&song("dl/x.mp3", "The Beatles - Hey Jude", "The Beatles", "Past Masters", None), &["artistInTitle"], json!({ "title": "Hey Jude" }));
        // a track number in the title
        check(&song("a/b/x.mp3", "07. Hey Jude", "The Beatles", "Past Masters", Some(7)), &["numberInTitle"], json!({ "title": "Hey Jude" }));
        // what a download left
        check(&song("a/b/x.mp3", "Hey_Jude_[HQ]", "The Beatles", "Past Masters", Some(7)), &["junk"], json!({ "title": "Hey Jude" }));
        // the wrong alphabet
        check(&song("a/b/x.mp3", "Ãîðîä", "Àêâàðèóì", "Past Masters", Some(7)), &["garbled"], json!({ "title": "Город", "artist": "Аквариум" }));
    }

    #[test]
    fn titles_that_are_only_titles_are_fine() {
        let spell = Spelling::default();
        for t in ["99 Luftballons", "7 Rings", "Symphony No. 5 - Allegro", "Hey Jude (Live)", "Movin' Out (Anthony's Song) - 2008 Remaster", "1979"] {
            let s = song("a/b/x.mp3", t, "Someone", "An Album", Some(2));
            assert_eq!(kinds(&s, &spell), Vec::<&str>::new(), "{t}");
        }
        // a song named like its file, with its artist known and nothing to tidy
        let s = song("Someone/An Album/Hey Jude.mp3", "Hey Jude", "Someone", "An Album", None);
        assert_eq!(kinds(&s, &spell), Vec::<&str>::new());
    }
}
