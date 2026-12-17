//! Tidying text by rule, with nothing looked up: what a messy title, artist or file name most likely meant.
//! Everything here is a pure function, so the same rules name a song's problems (`problems`) and suggest its fix
//! (`suggest`).

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Value, json};
use unicode_normalization::UnicodeNormalization;

use super::Patch;
use crate::catalog::text::same_artist;

/// What a song without an artist or album tag is filed under (see `library::read_meta`).
pub const UNKNOWN_ARTIST: &str = "[Unknown Artist]";
pub const UNKNOWN_ALBUM: &str = "[Unknown Album]";

pub fn unknown(s: &str) -> bool {
    let t = s.trim();
    t.is_empty() || t == UNKNOWN_ARTIST || t == UNKNOWN_ALBUM || t.eq_ignore_ascii_case("unknown artist") || t.eq_ignore_ascii_case("unknown album") || t.eq_ignore_ascii_case("unknown")
}

/// Brackets that say where a file came from, not what the song is: "(Official Video)", "[Official Audio]",
/// "(Lyrics)", "(HQ)", "[320 kbps]". Versions stay: "(Live)", "(Remastered 2011)", "(feat. …)", "(Clean)".
static JUNK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?ix)\s*[\(\[]\s*(
            official(\s+(music|lyrics?|hd|4k))?(\s+(video|audio|visuali[sz]er|clip))? |
            (music|lyrics?|hd|hq|full)\s+(video|audio|version\s+hq) |
            lyrics? | audio(\s+only)? | video(\s*clip)? | visuali[sz]er |
            hq | hd | 4k | 1080p | 720p | free\s+download | (128|160|192|256|320)\s*k(bps)? | mp3 | flac
        )\s*[\)\]]",
    )
    .unwrap()
});
/// A bitrate on its own: "Song 320kbps".
static KBPS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\s*\b(128|160|192|256|320)\s*kbps\b").unwrap());
/// A file name's ending left in a title.
static EXT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.(mp3|flac|m4a|ogg|opus|wav|wma|aac)\s*$").unwrap());
/// A site's name before or after the rest: "y2mate.com - Song", "Song - www.site.ru", "Song [site.net]".
static SITE_START: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^\s*[\[\(]?(www\.)?[a-z0-9-]+\.(com|net|org|ru|info|me|cc|biz)[\]\)]?\s*[-–|:]+\s*").unwrap());
static SITE_END: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?ix)(
            \s*[-–|]+\s*(www\.)?[a-z0-9-]+\.(com|net|org|ru|info|me|cc|biz) |
            \s*[\[\(](www\.)?[a-z0-9-]+\.(com|net|org|ru|info|me|cc|biz)[\]\)] |
            \s+www\.[a-z0-9-]+\.[a-z]{2,4}
        )\s*$",
    )
    .unwrap()
});
static SPACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());

/// Text that was read in the wrong alphabet ("Ã©" for "é", "Àêâàðèóì" for «Аквариум»), read again. None when it
/// reads fine as it is.
pub fn ungarble(s: &str) -> Option<String> {
    crate::library::utf8_mojibake(s).or_else(|| crate::library::cp1251_mojibake(s)).filter(|fixed| fixed != s)
}

/// Does this look like text that lost its letters ("�", "????") or was read in the wrong alphabet?
pub fn garbled(s: &str) -> bool {
    s.contains('\u{fffd}') || s.contains("????") || ungarble(s).is_some()
}

/// The text without what a download left on it: the wrong alphabet read again, underscores for spaces, "(Official
/// Video)" and the like, a site's name, a file ending, doubled spaces. The same text when there was nothing to tidy.
pub fn tidy(s: &str) -> String {
    let mut t = ungarble(s).unwrap_or_else(|| s.to_string());
    if t.contains('_') && !t.trim().contains(' ') {
        t = t.replace('_', " ");
    }
    t = EXT.replace(&t, "").into_owned();
    t = JUNK.replace_all(&t, "").into_owned();
    t = KBPS.replace_all(&t, "").into_owned();
    let without_site = SITE_END.replace(&SITE_START.replace(&t, ""), "").into_owned();
    if !without_site.trim().is_empty() {
        t = without_site;
    }
    let t = SPACES.replace_all(t.trim(), " ");
    let t = t.trim_matches(|c: char| c == '-' || c == '–' || c.is_whitespace());
    if t.is_empty() { s.trim().to_string() } else { t.to_string() }
}

/// What `split_title` found in a title or a file's name.
#[derive(Debug, Default, PartialEq, Clone)]
pub struct Split {
    pub track: Option<i64>,
    pub artist: Option<String>,
    pub title: String,
}

/// A track number written before a title: "01 - Title", "1. Title", "1) Title", "01 Title", "01_Title".
/// (Not "99 Luftballons", "7 Rings", "1979" or "24-7": a number alone needs a zero before it or a mark after it.)
fn leading_number(s: &str) -> Option<(i64, &str)> {
    static FORMS: LazyLock<[Regex; 4]> = LazyLock::new(|| {
        [
            Regex::new(r"^(\d{1,3})\s+[-–]\s+(\S.*)$").unwrap(),
            Regex::new(r"^(\d{1,3})\.\s+(\S.*)$").unwrap(),
            Regex::new(r"^(\d{1,3})\)\s*(\S.*)$").unwrap(),
            Regex::new(r"^(0\d)(?:\s*[-–._]\s*|\s+)(\S.*)$").unwrap(),
        ]
    });
    for f in FORMS.iter() {
        if let Some(m) = f.captures(s) {
            let n: i64 = m[1].parse().ok()?;
            if (1..200).contains(&n) {
                return Some((n, m.get(2)?.as_str()));
            }
        }
    }
    None
}

/// A title (or a file's name) that holds more than the title: a track number in front ("01 - Title"), the artist
/// ("Artist - Title", or "Title - Artist" when the artist is known). `artist`: the song's artist when it has one;
/// `track`: its track number when it has one (a number in front is only taken for the track when it's the same, or
/// there is none). None when the title is only a title.
pub fn split_title(title: &str, artist: Option<&str>, track: Option<i64>) -> Option<Split> {
    let artist = artist.filter(|a| !unknown(a));
    let mut out = Split { title: title.trim().to_string(), ..Default::default() };
    if let Some((n, rest)) = leading_number(&out.title)
        && track.is_none_or(|t| t == n)
    {
        out.track = Some(n);
        out.title = rest.trim().to_string();
    }
    let dash = [" - ", " – ", " — "].iter().filter_map(|d| out.title.find(d).map(|at| (at, d.len()))).min();
    if let Some((at, len)) = dash {
        let (left, right) = (out.title[..at].trim().to_string(), out.title[at + len..].trim().to_string());
        if !left.is_empty() && !right.is_empty() {
            match artist {
                None => {
                    out.artist = Some(left);
                    out.title = right;
                }
                Some(a) if same_artist(&left, a) => out.title = right,
                Some(a) if same_artist(&right, a) => out.title = left,
                Some(_) => {}
            }
        }
    }
    (out.track.is_some() || out.artist.is_some() || out.title != title.trim()).then_some(out)
}

/// A year on an album folder's name: "1994 - Grace", "Grace (1994)", "Grace [1994]" → ("Grace", 1994).
fn folder_year(name: &str) -> (String, Option<i64>) {
    static BEFORE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[\(\[]?((?:19|20)\d{2})[\)\]]?\s*[-–.]?\s+(\S.*)$").unwrap());
    static AFTER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(.*\S)\s*[\(\[]((?:19|20)\d{2})[\)\]]\s*$").unwrap());
    if let Some(m) = BEFORE.captures(name) {
        return (m[2].trim().to_string(), m[1].parse().ok());
    }
    if let Some(m) = AFTER.captures(name) {
        return (m[1].trim().to_string(), m[2].parse().ok());
    }
    (name.trim().to_string(), None)
}

/// What a file's place and name say about it, as far as that can be told: "Artist/Album (1994)/03 Title.flac",
/// "Artist/Album/CD2/03 Title.flac", "Artist - Title.mp3", "03 - Artist - Title.mp3", and Conductor's own
/// "Songs/Artist/Artist - Title.flac". Only the fields it could tell.
pub fn from_path(rel: &str) -> Patch {
    static DISC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(?:cd|disc|disk)\s*(\d{1,2})$").unwrap());
    let parts: Vec<&str> = rel.split('/').filter(|p| !p.is_empty()).collect();
    let mut out = Patch::new();
    let Some(file) = parts.last() else { return out };
    let stem = tidy(file.rsplit_once('.').map_or(*file, |(s, _)| s));
    let mut dirs: Vec<&str> = parts[..parts.len() - 1].to_vec();
    // Conductor's own folders: Songs/<Artist>/<Artist> - <Title>
    let own = dirs.len() == 2 && ["Songs", "Trial", "Discovery"].contains(&dirs[0]);
    if let Some(d) = dirs.last().and_then(|d| DISC.captures(d)) {
        out.insert("disc".into(), json!(d[1].parse::<i64>().unwrap_or(1)));
        dirs.pop();
    }
    let (album_dir, artist_dir) = match dirs.len() {
        _ if own => (None, Some(dirs[1])),
        0 => (None, None),
        // (one folder could be anything: "Music", "Downloads")
        1 => (None, None),
        n => (Some(dirs[n - 1]), Some(dirs[n - 2])),
    };
    let split = split_title(&stem, if dirs.len() >= 2 { artist_dir } else { None }, None);
    let (track, in_name, title) = match split {
        Some(s) => (s.track, s.artist, s.title),
        None => (None, None, stem),
    };
    if !title.is_empty() {
        out.insert("title".into(), json!(title));
    }
    if let Some(n) = track {
        out.insert("track".into(), json!(n));
    }
    if let Some(a) = in_name.or_else(|| artist_dir.map(tidy)).filter(|a| !unknown(a)) {
        out.insert("artist".into(), json!(a));
    }
    if let Some(d) = album_dir {
        let (name, year) = folder_year(&tidy(d));
        if !unknown(&name) {
            out.insert("album".into(), json!(name));
        }
        if let Some(y) = year {
            out.insert("year".into(), json!(y));
        }
    }
    out
}

/// What two spellings of one name share: lower case, no accents, no punctuation or spaces, no "the" in front.
/// "AC/DC", "ACDC" and "Ac Dc"; "The Beatles" and "beatles"; "Beyoncé" and "Beyonce". (Guests keep a name apart:
/// "A feat. B" isn't "A".)
pub fn spell_key(name: &str) -> String {
    let s: String = name.nfkd().filter(|c| !unicode_normalization::char::is_combining_mark(*c)).collect::<String>().to_lowercase();
    let s = s.replace('&', " and ");
    let s = s.trim();
    let s = s.strip_prefix("the ").unwrap_or(s);
    s.chars().filter(|c| c.is_alphanumeric()).collect()
}

/// The fields of `new` that differ from `now` (both as the API gives tags), in the order the API lists them.
pub fn changes(now: &Patch, new: &Patch) -> Vec<&'static str> {
    super::FIELDS
        .iter()
        .copied()
        .filter(|k| match new.get(*k) {
            None => false,
            Some(v) => {
                let cur = now.get(*k).unwrap_or(&Value::Null);
                match (v, cur) {
                    (Value::String(a), Value::String(b)) => a.trim() != b.trim(),
                    (Value::String(a), Value::Null) => !a.trim().is_empty(),
                    (a, b) => a != b,
                }
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tidies_what_downloads_leave() {
        for (messy, clean) in [
            ("Hey Jude (Official Video)", "Hey Jude"),
            ("Hey Jude [Official Audio] [HQ]", "Hey Jude"),
            ("Hey_Jude", "Hey Jude"),
            ("Hey Jude.mp3", "Hey Jude"),
            ("y2mate.com - Hey Jude", "Hey Jude"),
            ("Hey Jude - www.music-site.ru", "Hey Jude"),
            ("Hey Jude [320kbps]", "Hey Jude"),
            ("Hey Jude 320kbps", "Hey Jude"),
            ("  Hey   Jude  ", "Hey Jude"),
            ("Hey Jude (Lyrics)", "Hey Jude"),
            ("Àêâàðèóì", "Аквариум"),
        ] {
            assert_eq!(tidy(messy), clean, "{messy}");
        }
        // versions and real names stay
        for fine in ["Hey Jude (Live)", "Hey Jude (Remastered 2015)", "Hey Jude (feat. Someone)", "Clean (Clean)", "will.i.am", "Beyoncé", "Video Killed the Radio Star", "Dot.com", "Welcome to Dot.com", "__init__ me"] {
            assert_eq!(tidy(fine), fine, "{fine}");
        }
    }

    #[test]
    fn finds_the_number_and_the_artist_in_a_title() {
        let split = |t: &str, a: Option<&str>, n: Option<i64>| split_title(t, a, n).map(|s| (s.track, s.artist, s.title));
        assert_eq!(split("01 - Hey Jude", Some("The Beatles"), None), Some((Some(1), None, "Hey Jude".into())));
        assert_eq!(split("1. Hey Jude", Some("The Beatles"), Some(1)), Some((Some(1), None, "Hey Jude".into())));
        assert_eq!(split("07 Hey Jude", None, None), Some((Some(7), None, "Hey Jude".into())));
        assert_eq!(split("03 - The Beatles - Hey Jude", None, None), Some((Some(3), Some("The Beatles".into()), "Hey Jude".into())));
        assert_eq!(split("The Beatles - Hey Jude", Some("[Unknown Artist]"), None), Some((None, Some("The Beatles".into()), "Hey Jude".into())));
        assert_eq!(split("The Beatles - Hey Jude", Some("Beatles"), None), Some((None, None, "Hey Jude".into())));
        assert_eq!(split("Hey Jude - The Beatles", Some("The Beatles"), None), Some((None, None, "Hey Jude".into())));
        // titles that are only titles
        for t in ["99 Luftballons", "7 Rings", "1979", "24-7", "Symphony No. 5 - Allegro", "Hey Jude", "50 Ways to Leave Your Lover", "1.5 Litres"] {
            assert_eq!(split(t, Some("Someone"), None), None, "{t}");
        }
        // a number that isn't the song's track number stays in the title
        assert_eq!(split("03 Bonnie & Clyde", Some("Jay-Z"), Some(5)), None);
    }

    #[test]
    fn reads_a_files_place() {
        let p = |rel: &str| Value::Object(from_path(rel));
        assert_eq!(p("The Beatles/Abbey Road (1969)/07 Here Comes the Sun.flac"), json!({ "title": "Here Comes the Sun", "track": 7, "artist": "The Beatles", "album": "Abbey Road", "year": 1969 }));
        assert_eq!(p("The Beatles/1968 - The Beatles/CD2/01 - Birthday.flac"), json!({ "title": "Birthday", "track": 1, "disc": 2, "artist": "The Beatles", "album": "The Beatles", "year": 1968 }));
        assert_eq!(p("Songs/Beta/Beta - Here.flac"), json!({ "title": "Here", "artist": "Beta" }));
        assert_eq!(p("The_Beatles_-_Hey_Jude.mp3"), json!({ "title": "Hey Jude", "artist": "The Beatles" }));
        assert_eq!(p("downloads/03 - The Beatles - Hey Jude (Official Video).mp3"), json!({ "title": "Hey Jude", "track": 3, "artist": "The Beatles" }));
        assert_eq!(p("Hey Jude.mp3"), json!({ "title": "Hey Jude" }));
    }

    #[test]
    fn spellings_of_one_name() {
        assert_eq!(spell_key("AC/DC"), spell_key("Ac Dc"));
        assert_eq!(spell_key("The Beatles"), spell_key("beatles"));
        assert_eq!(spell_key("Beyoncé"), spell_key("Beyonce"));
        assert_ne!(spell_key("Alpha feat. Beta"), spell_key("Alpha"));
        assert_ne!(spell_key("Аквариум"), spell_key("Aquarium"));
    }

    #[test]
    fn what_differs() {
        let now: Patch = serde_json::from_value(json!({ "title": "hey jude", "artist": "The Beatles", "track": 1 })).unwrap();
        let new: Patch = serde_json::from_value(json!({ "title": "Hey Jude", "artist": "The Beatles ", "track": 1, "year": 1968, "genre": "" })).unwrap();
        assert_eq!(changes(&now, &new), ["title", "year"]);
    }
}
