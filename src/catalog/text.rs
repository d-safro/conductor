//! Text matching for songs from outside the library, the same way music-lookup / spotify.py matched them:
//! any alphabet (Cyrillic is transliterated), accents dropped, version words and "feat." ignored.

use std::{collections::BTreeSet, sync::LazyLock};

use regex::Regex;
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

static VERSION_TAIL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\s+-\s+.*(remaster|version|edit|mix|mono|stereo|live|demo|bonus|deluxe|anniversary).*$").unwrap()
});
static VERSION_PAREN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[(\[][^)\]]*(feat|with|remaster|version|edit|deluxe|bonus|explicit|anniversary)[^)\]]*[)\]]").unwrap()
});
static FEAT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bfeat\.?.*$|\bft\..*$").unwrap());
static NON_WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\W_]+").unwrap());
static TAIL_OR_PAREN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+-\s+.*$|\s*[(\[].*?[)\]]").unwrap());
pub static EDITION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(deluxe|legacy|anniversary|expanded|remaster(ed)?|edition|bonus|special|collector|live|mono|stereo|super|version|reissue)\b").unwrap()
});
/// Words of an edition with more (or other) songs than the album as it came out.
static EXPANDED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(deluxe|legacy|anniversary|expanded|bonus|special|collector'?s?|live|super|complete|box)\b").unwrap()
});
/// Words of the same album again: remastered (also "Re-Mastered"), reissued, in mono.
static REMASTER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(re-?master(ed)?|reissued?|mono|stereo|version|edition)\b").unwrap());

/// How far an edition is from the album as it first came out: 0 the album itself ("Sticky Fingers"), 1 the same
/// songs again ("(Remastered)", "(2009 Re-Mastered)"), 2 an edition with more or other songs ("(Super Deluxe)",
/// "(50th Anniversary Edition)", "(Live)").
pub fn edition_tier(title: &str) -> u8 {
    if EXPANDED.is_match(title) {
        2
    } else if REMASTER.is_match(title) || EDITION.is_match(title) {
        1
    } else {
        0
    }
}

pub static JUNK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(demos?|outtakes?|rarities|karaoke|tribute|interviews?|broadcast|bootleg|remix(es)?|made famous|in the style of|cover versions?)\b").unwrap()
});
pub const VERSION_WORDS: &[&str] = &[
    "live",
    "remix",
    "karaoke",
    "instrumental",
    "cover",
    "acoustic",
    "demo",
    "nightcore",
    "sped up",
    "slowed",
    "tribute",
    "8 bit",
    "8-bit",
    "reprise",
    "rehearsal",
];

/// "Beyoncé" → "beyonce"; every script kept; version / feat. parts and punctuation dropped.
pub fn norm(s: &str) -> String {
    let s: String = s.nfkd().filter(|c| !is_combining_mark(*c)).collect::<String>().to_lowercase();
    let s = VERSION_TAIL.replace(&s, "");
    let s = VERSION_PAREN.replace_all(&s, "");
    let s = FEAT.replace(&s, "");
    let s = s.replace('&', "and");
    NON_WORD.replace_all(&s, "").into_owned()
}

pub fn translit(s: &str) -> String {
    let mut o = String::new();
    for c in s.to_lowercase().chars() {
        let t = match c {
            'а' => "a",
            'б' => "b",
            'в' => "v",
            'г' => "g",
            'д' => "d",
            'е' | 'ё' | 'э' | 'є' => "e",
            'ж' => "zh",
            'з' => "z",
            'и' | 'і' => "i",
            'й' | 'ы' => "y",
            'к' => "k",
            'л' => "l",
            'м' => "m",
            'н' => "n",
            'о' => "o",
            'п' => "p",
            'р' => "r",
            'с' => "s",
            'т' => "t",
            'у' => "u",
            'ф' => "f",
            'х' => "kh",
            'ц' => "ts",
            'ч' => "ch",
            'ш' => "sh",
            'щ' => "shch",
            'ъ' | 'ь' => "",
            'ю' => "yu",
            'я' => "ya",
            'ї' => "yi",
            'ґ' => "g",
            _ => {
                o.push(c);
                continue;
            }
        };
        o.push_str(t);
    }
    o
}

/// Folds common transliteration differences: aquarium/akvarium, krematorij/krematoriy, maxim/maksim.
pub fn loose(s: &str) -> String {
    let mut s = s.to_string();
    for (x, y) in
        [("qu", "kv"), ("ph", "f"), ("kh", "h"), ("x", "ks"), ("w", "v"), ("j", "y"), ("c", "k"), ("ii", "i"), ("iy", "i")]
    {
        s = s.replace(x, y);
    }
    s
}

pub fn clean_title(name: &str) -> String {
    let c = TAIL_OR_PAREN.replace_all(name, "").trim().to_string();
    if c.is_empty() { name.to_string() } else { c }
}

/// Words that make a song another recording of it, whatever the language they're written in. (What isn't here is the
/// same recording: "Remastered", "Radio Edit", "Single Version", "Mono", "feat. …", a subtitle.)
static RECORDINGS: LazyLock<Vec<(&str, Regex)>> = LazyLock::new(|| {
    [
        ("live", r"\blive\b|\bin concert\b|концерт"),
        ("acoustic", r"acoustic|unplugged|акусти"),
        ("instrumental", r"\binstrumental|инструментал"),
        ("karaoke", r"karaoke|караоке"),
        ("demo", r"\bdemos?\b|\bдемо"),
        ("alternate", r"\balt(ernat(e|ive))?\b|\bouttakes?\b|\btake \d"),
        ("rehearsal", r"\brehearsal|репетиц"),
        ("reprise", r"\breprise\b"),
        ("extended", r"\bextended\b"),
        ("acapella", r"\ba ?c+ap+el+a\b"),
        ("orchestral", r"\borchestral\b|\bsymphonic\b"),
        ("nightcore", r"\bnightcore\b"),
        ("sped up", r"\bsped[ -]up\b"),
        ("slowed", r"\bslowed\b"),
        ("8 bit", r"\b8[ -]?bit\b"),
        ("re-recorded", r"\bre-?record(ed|ing)\b|\btaylor.?s version\b"),
    ]
    .into_iter()
    .map(|(w, r)| (w, Regex::new(r).unwrap()))
    .collect()
});
static PART: LazyLock<Regex> = LazyLock::new(|| {
    let n = r"(\d+|[ivx]+|one|two|three|four|five|six)";
    Regex::new(&format!(r"(?:\b(?:parts?|pts?)|часть|части|\bч)\b\.?\s*{n}\b(?:\s*(?:-|–|&|,|and|to|и)\s*{n}\b)?")).unwrap()
});
static MIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(remix(es)?|rmx|mix)\b|ремикс").unwrap());
/// Words beside "mix" that don't say whose it is.
static MIX_PLAIN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(remix(es)?|rmx|mix|ремикс|\d.*|the|original|album|single|radio|stereo|mono|main|new|edit|version|extended|anniversary|remaster(ed)?)$").unwrap()
});

/// Which recording a title names, from what `clean_title` leaves out: "Creep - Live at Leeds" is a live one,
/// "Shine On You Crazy Diamond (Parts I-V)" parts 1-5, "Blue (Eiffel Remix)" Eiffel's remix.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Recording {
    words: BTreeSet<&'static str>,
    part: String,
    /// whose remix ("" for a remix that doesn't say); None: not a remix
    remix: Option<BTreeSet<String>>,
}

pub fn recording(title: &str) -> Recording {
    let mut r = Recording::default();
    if clean_title(title) == title {
        return r; // (nothing left out, or nothing but brackets)
    }
    for m in TAIL_OR_PAREN.find_iter(title) {
        let s = m.as_str().to_lowercase();
        let s = FEAT.replace(&s, "");
        r.words.extend(RECORDINGS.iter().filter(|(_, re)| re.is_match(&s)).map(|(w, _)| *w));
        if let Some(c) = PART.captures(&s) {
            r.part = [c.get(1), c.get(2)].into_iter().flatten().map(|n| number(n.as_str())).collect::<Vec<_>>().join("-");
        }
        if MIX.is_match(&s) {
            let by: BTreeSet<String> =
                NON_WORD.split(&s).filter(|w| !w.is_empty() && !MIX_PLAIN.is_match(w)).map(String::from).collect();
            // ("2009 Mix", "Original Mix": the song itself; "Remix" alone is a remix by someone)
            if !by.is_empty() || (s.contains("remix") && !s.contains(|c: char| c.is_ascii_digit())) || s.contains("ремикс") {
                r.remix = Some(by);
            }
        }
    }
    r
}

fn number(n: &str) -> String {
    let words = ["one", "two", "three", "four", "five", "six"];
    if let Some(i) = words.iter().position(|w| *w == n) {
        return (i + 1).to_string();
    }
    let digit = |c| match c {
        'i' => 1,
        'v' => 5,
        'x' => 10,
        _ => 0,
    };
    let d: Vec<i32> = n.chars().map(digit).collect();
    if d.contains(&0) {
        return n.trim_start_matches('0').to_string();
    }
    d.iter().enumerate().map(|(i, x)| if d.get(i + 1).is_some_and(|y| y > x) { -x } else { *x }).sum::<i32>().to_string()
}

impl Recording {
    fn same_remix(&self, o: &Recording) -> bool {
        match (&self.remix, &o.remix) {
            (None, None) => true,
            (Some(a), Some(b)) => a.is_subset(b) || b.is_subset(a),
            _ => false,
        }
    }
    pub fn same(&self, o: &Recording) -> bool {
        self.words == o.words && self.part == o.part && self.same_remix(o)
    }
    /// For a key of a song without an id: "" for the plain song.
    pub fn key(&self) -> String {
        let mut k: Vec<String> = self.words.iter().map(|w| w.to_string()).collect();
        if !self.part.is_empty() {
            k.push(format!("part {}", self.part));
        }
        if let Some(by) = &self.remix {
            k.push(format!("remix {}", by.iter().cloned().collect::<Vec<_>>().join(" ")));
        }
        k.join(",")
    }
}

/// An album that is live by its name ("Live at Leeds", "Unplugged"): its songs often don't say it themselves.
static LIVE_ALBUM: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^live$|\blive (at|in|from|on)\b|[(\[][^)\]]*\blive\b|\s-\s.*\blive\b|\bin concert\b|\bunplugged\b|концерт").unwrap()
});

/// The same for an acoustic one ("Unplugged": Spotify has "Layla - Acoustic; Live at MTV Unplugged", files just "Layla").
static ACOUSTIC_ALBUM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(acoustic|unplugged)\b|акусти").unwrap());

/// A song's title, album ("" when not known) and length in seconds (0 when not known).
pub type Named<'a> = (&'a str, &'a str, i64);

/// Two songs whose title keys (`tk`) are the same: is one the other's recording? Some(true): the titles say the same
/// one. Some(false): the same one, written another way (a live album's songs are often called just by their names, one
/// part of a song just by the song's). None: another recording.
pub fn same_recording(want: Named, have: Named) -> Option<bool> {
    let (mut a, mut b) = (recording(want.0), recording(have.0));
    if a.same(&b) {
        return Some(true);
    }
    let same_album = !alk(want.1).is_empty() && alk(want.1) == alk(have.1);
    let lengths = (want.2 > 0 && have.2 > 0).then(|| (want.2 - have.2).abs() <= 8);
    if a.words.contains("live") != b.words.contains("live") {
        let plain = if a.words.contains("live") { have.1 } else { want.1 };
        // (a deluxe edition may have both, the live one as a bonus)
        let only_one = || edition_tier(want.1) < 2 && edition_tier(have.1) < 2;
        if LIVE_ALBUM.is_match(plain) || (same_album && lengths.unwrap_or_else(only_one)) {
            a.words.insert("live");
            b.words.insert("live");
        }
    }
    if a.words.contains("acoustic") != b.words.contains("acoustic")
        && ACOUSTIC_ALBUM.is_match(if a.words.contains("acoustic") { have.1 } else { want.1 })
    {
        a.words.insert("acoustic");
        b.words.insert("acoustic");
    }
    if a.part.is_empty() != b.part.is_empty() && same_album && lengths == Some(true) {
        (a.part, b.part) = Default::default();
    }
    a.same(&b).then_some(false)
}

pub fn clean_album(name: &str) -> String {
    clean_title(name)
}

/// The main title of an album named with a subtitle, which is often all a catalog calls it: "Акустика: История
/// Аквариума - Том I", "Акустика. История Аквариума. Том I" → "Акустика". None without one ("St. Elsewhere" has
/// none: a main title is three letters or more).
pub fn main_title(name: &str) -> Option<String> {
    let c = clean_album(name);
    let at = [": ", ". ", " — ", " – "].iter().filter_map(|j| c.find(j)).min()?;
    let m = c[..at].trim();
    (m.chars().count() >= 3).then(|| m.to_string())
}

/// The names of an artist written with another in brackets: "Aquarium [Аквариум]" → "Aquarium", "Аквариум".
pub fn bracket_names(name: &str) -> Vec<String> {
    static BRACKETS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(.+?)\s*[\[(](.+?)[\])]\s*$").unwrap());
    let Some(m) = BRACKETS.captures(name.trim()) else { return vec![] };
    [&m[1], &m[2]].iter().map(|x| x.trim().to_string()).filter(|x| x.chars().count() >= 2).collect()
}

/// Title key: "Movin' Out (Anthony's Song) - 2008 Remaster" → "movinout".
pub fn tk(title: &str) -> String {
    norm(&clean_title(title))
}
/// Artist key, any alphabet.
pub fn ak(name: &str) -> String {
    loose(&norm(&translit(name)))
}
/// Album key: the same for the editions of one album ("(Deluxe)", "[2009 Remaster]", "- EP"). Whatever else is in brackets
/// or behind a dash tells two albums apart ("1989 (Taylor's Version)", "Weezer (Teal Album)", "Alive (Live)"), and so do
/// the signs of a name that's nothing else ("÷", "=").
pub fn alk(name: &str) -> String {
    static BRACKETS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[(\[][^()\[\]]*[)\]]").unwrap());
    let all: String = name.nfkd().filter(|c| !is_combining_mark(*c)).collect::<String>().to_lowercase();
    let mut s = BRACKETS
        .replace_all(&all, |c: &regex::Captures| if only_edition(&c[0]) { String::new() } else { c[0].to_string() })
        .trim()
        .to_string();
    while let Some((album, tail)) = s.rsplit_once(" - ")
        && !album.trim().is_empty()
        && only_edition(tail)
    {
        s = album.trim_end().to_string();
    }
    let s = FEAT.replace(&s, "").replace('&', "and");
    let words = NON_WORD.replace_all(&s, "");
    if !words.is_empty() {
        return words.into_owned();
    }
    if s.trim().is_empty() { all.trim().to_string() } else { s.trim().to_string() }
}

/// Does this part of an album's name (lower case, its brackets still on) only say which edition of it this is?
fn only_edition(part: &str) -> bool {
    static WORDS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"\b(deluxe|edition|expanded|remaster(ed)?|re-master(ed)?|reissued?|version|explicit|clean|edited|bonus|anniversary|legacy|special|collector|mono|stereo|mix|feat|ft|with|ep|single|dis[ck]|cd ?\d*|box ?set|ost|soundtrack|motion picture|cast recording)\b|\b(music|songs) from\b|^\W*(19|20)\d\d\W*$|ремастер|переиздани|издание|делюкс",
        )
        .unwrap()
    });
    // (an artist's own version is the album recorded again)
    static OWN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"['’]s version\b").unwrap());
    WORDS.is_match(part) && !OWN.is_match(part)
}

/// The first-named of artists credited together ("Андрей Макаревич & Папоротник", "A и группа 'B'", "A feat. B",
/// "A, B", "A x B"), which is often the only name a catalog has the record under; None for one name.
pub fn lead_artist(name: &str) -> Option<String> {
    const JOINS: [&str; 18] = [
        " & ", " and ", " и ", " feat. ", " feat ", " ft. ", " featuring ", " x ", " × ", ", ", " / ", " + ", " with ",
        " vs. ", " vs ", " при участии ", " при уч. ", crate::library::ARTIST_JOINER,
    ];
    let lower = name.to_lowercase();
    if lower.len() != name.len() {
        return None; // (a name whose lowercase is a different length: not split, rather than split wrongly)
    }
    let at = JOINS.iter().filter_map(|j| lower.find(j)).min()?;
    let lead = name[..at].trim().trim_matches(|c: char| c == '"' || c == '\'' || c == '«' || c == '»').trim();
    (lead.chars().count() >= 2 && lead != name.trim()).then(|| lead.to_string())
}

/// "Various Artists" (Deezer's name for compilations and records with guests on most songs), in any alphabet.
pub fn is_various(name: &str) -> bool {
    matches!(ak(name).as_str(), "variousartists" | "various" | "va" | "raznyeispolniteli" | "sbornik")
}

pub fn same_artist(a: &str, b: &str) -> bool {
    let (a, b) = (ak(a), ak(b));
    !a.is_empty() && !b.is_empty() && (a == b || (a.len().min(b.len()) >= 4 && (a.contains(&b) || b.contains(&a))))
}

/// Does what you typed appear in these fields (in any alphabet)?
/// A word of 4 letters or more may be misspelt as search allows (one slip; two from 6 letters, the first letter
/// right): "beatls" mentions The Beatles.
pub fn mentions(query: &str, fields: &[&str]) -> bool {
    let hay: String = fields.iter().map(|f| format!("{} {}", norm(&translit(f)), norm(f))).collect::<Vec<_>>().join(" ");
    // word by word (norm takes the spaces out, so the whole query at once would have to be in one field as typed:
    // "queen bohemian rhapsody" mentioned nothing)
    let mut words = query.split_whitespace().map(|w| norm(&translit(w))).filter(|w| !w.is_empty()).peekable();
    words.peek().is_some() && words.all(|w| hay.contains(&w) || nearly(&hay, &w))
}

/// Whether `w` is somewhere in `hay` with a slip or two.
fn nearly(hay: &str, w: &str) -> bool {
    let n = w.chars().count();
    let max = match n {
        0..=3 => return false,
        4..=5 => 1,
        _ => 2,
    };
    let first = w.chars().next();
    hay.split(' ').any(|part| {
        let chars: Vec<char> = part.chars().collect();
        (0..chars.len()).any(|start| {
            (n.saturating_sub(max)..=n + max).filter(|len| start + len <= chars.len()).any(|len| {
                let piece: String = chars[start..start + len].iter().collect();
                let d = strsim::osa_distance(&piece, w);
                d == 1 || (d == 2 && max == 2 && chars[start..].first().copied() == first)
            })
        })
    })
}

/// Same artist? Exact, contained, or close enough after folding transliteration differences.
pub fn names_match(a: &str, b: &str) -> bool {
    if a.is_empty() || b.is_empty() {
        return false;
    }
    let (a, b) = (loose(a), loose(b));
    if a == b || (a.len().min(b.len()) >= 4 && (a.contains(&b) || b.contains(&a))) {
        return true;
    }
    a.chars().count().min(b.chars().count()) >= 5 && ratio(&a, &b) >= 0.8
}

/// How alike two strings are, 0..1 (like Python's SequenceMatcher.ratio, close enough for these thresholds).
pub fn ratio(a: &str, b: &str) -> f64 {
    strsim::normalized_levenshtein(a, b)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn versions_are_their_own_recordings() {
        let same = |a: &str, b: &str| same_recording((a, "", 0), (b, "", 0)) == Some(true);
        for (a, b) in [
            ("Creep", "Creep - Remastered 2009"),
            ("Creep", "Creep (feat. Someone) [2008 Remaster]"),
            ("Creep", "Creep (Radio Edit)"),
            ("Creep", "Creep - Mono"),
            ("Wild Horses", "Wild Horses (2009 Mix)"),
            ("Strobe", "Strobe (Original Mix)"),
            ("Movin' Out", "Movin' Out (Anthony's Song)"),
            ("Creep - Acoustic", "Creep (Acoustic Version)"),
            ("Creep - Live at Leeds, 1970", "Creep (Live)"),
            ("Creep - Live / Remastered", "Creep [live]"),
            ("Time (Part II)", "Time - Pt. 2"),
            ("Time (Parts 6-9)", "Time (Pts. VI–IX)"),
            ("Время (часть 2)", "Время (Part Two)"),
            ("Blue (Eiffel Remix)", "Blue - Eiffel Remix Edit"),
            ("Blue (Eiffel Remix)", "Blue (Remix)"),
            ("Live Forever", "Live Forever - Remastered"),
            ("Song (feat. The Live Band)", "Song"),
            ("(Live)", "(Live)"),
        ] {
            assert!(same(a, b) && same(b, a), "{a} is {b}");
        }
        for (a, b) in [
            ("Creep", "Creep - Acoustic"),
            ("Creep", "Creep - Live"),
            ("Creep (Live)", "Creep (Acoustic)"),
            ("Creep", "Creep (Instrumental)"),
            ("Creep", "Creep (Demo)"),
            ("Creep", "Creep (Someone's Remix)"),
            ("Blue (Eiffel Remix)", "Blue (Hannover Remix)"),
            ("Blue", "Blue (Hardfloor Mix)"),
            ("Time (Part 1)", "Time (Part 2)"),
            ("Time (Parts I-V)", "Time (Parts VI-IX)"),
            ("Кукушка", "Кукушка (концертная версия)"),
            ("Love Story", "Love Story (Taylor's Version)"),
        ] {
            assert!(!same(a, b) && !same(b, a), "{a} isn't {b}");
        }
        // a live album's songs, called just by their names
        let live = |a, b| same_recording(("Heaven - Live", a, 0), ("Heaven", b, 0));
        assert_eq!(live("Stop Making Sense", "Stop Making Sense"), Some(false));
        assert_eq!(live("", "Live at Leeds"), Some(false));
        assert_eq!(live("Fear of Music (Deluxe)", "Fear of Music"), None);
        assert_eq!(live("The Best of", "Fear of Music"), None);
        assert_eq!(same_recording(("Heaven - Live", "Fear of Music", 280), ("Heaven", "Fear of Music", 240)), None);
        let layla = "Layla - Acoustic; Live at MTV Unplugged, Bray Film Studios, Windsor";
        assert_eq!(same_recording((layla, "Unplugged", 286), ("Layla", "Unplugged", 287)), Some(false));
        assert_eq!(same_recording((layla, "Unplugged", 286), ("Layla", "Layla and Other Assorted Love Songs", 423)), None);
        assert_eq!(same_recording(("Time", "Clocks", 280), ("Time (Part 1)", "Clocks", 281)), Some(false));
        assert_eq!(same_recording(("Time", "Clocks", 280), ("Time (Part 1)", "Clocks", 500)), None);
    }

    #[test]
    fn albums_that_only_share_their_first_words_are_two_albums() {
        for all in [
            &["1989", "1989 (Taylor's Version)"][..],
            &["Weezer", "Weezer (Blue Album)", "Weezer (Teal Album)"],
            &["+", "-", "=", "÷", "x"],
            &["Alive", "Alive (Live)", "Alive - Acoustic"],
            &["American Recordings - Vol. 1", "American Recordings - Vol. 2"],
            &["(What's the Story)", "(What's the Story) Morning Glory?"],
        ] {
            let keys: std::collections::HashSet<String> = all.iter().map(|a| alk(a)).collect();
            assert!(keys.len() == all.len() && !keys.contains(""), "{keys:?}");
        }
        for (a, b) in [
            ("Red", "RED (Deluxe Edition)"),
            ("Red", "Red [2012 Remaster]"),
            ("Red", "Red (Explicit)"),
            ("Red", "Red - Deluxe Version"),
            ("Red", "Red (feat. Someone) - EP"),
            ("Red", "Red - Remastered 2011 - Single"),
            ("Red", "Red (2012)"),
            ("Red (Taylor’s Version)", "Red (Taylor's Version) [Deluxe]"),
            ("÷", "÷ (Deluxe)"),
            ("Frozen", "Frozen (Original Motion Picture Soundtrack)"),
            ("Sticky Fingers (Super Deluxe)", "Sticky Fingers (2009 Re-Mastered)"),
            ("Beyoncé", "Beyonce [Platinum Edition]"),
            ("Группа крови", "Группа крови (Переиздание)"),
        ] {
            assert_eq!(alk(a), alk(b), "{a}, {b}");
        }
        assert_eq!((alk("(Deluxe)").as_str(), alk("")), ("(deluxe)", String::new()));
    }

    #[test]
    fn like_music_lookup() {
        assert_eq!(norm("Beyoncé"), "beyonce");
        assert_eq!(tk("Movin' Out (Anthony's Song) - 2008 Remaster"), "movinout");
        assert_eq!(norm("Song (feat. Someone)"), "song");
        assert_eq!(norm("Simon & Garfunkel"), "simonandgarfunkel");
        assert_eq!(norm("Место"), "место");
        assert_eq!(ak("Аквариум"), ak("Akvarium"));
        assert!(same_artist("The Beatles", "Beatles"));
        assert!(!same_artist("Muse", "Blur"));
        assert!(same_artist("Abba", "Black Sabbath")); // as in music-lookup: a 4-letter name inside another counts
        assert!(mentions("talking heads", &["Talking Heads", "Remain in Light"]));
        // misspelt as search forgives; nothing like it is still not a mention
        assert!(mentions("beatls yesterday", &["The Beatles", "Yesterday"]));
        assert!(mentions("bohemain rapsody", &["Queen", "Bohemian Rhapsody"]));
        assert!(!mentions("metallica", &["Megadeth", "Rust in Peace"]));
        assert!(!mentions("abba", &["ABC", "The Lexicon of Love"]));
        // the words may be in different fields, in any order
        assert!(mentions("queen bohemian rhapsody", &["Queen", "Bohemian Rhapsody", "A Night at the Opera"]));
        assert!(mentions("rhapsody queen", &["Queen", "Bohemian Rhapsody"]));
        assert!(!mentions("queen yesterday", &["Queen", "Bohemian Rhapsody"]));
        assert!(names_match("krematoriy", "krematorij"));
        assert_eq!(lead_artist("Андрей Макаревич & Папоротник").as_deref(), Some("Андрей Макаревич"));
        assert_eq!(lead_artist("Андрей Макаревич и группа 'Папоротник'").as_deref(), Some("Андрей Макаревич"));
        assert_eq!(lead_artist("Daft Punk feat. Pharrell Williams").as_deref(), Some("Daft Punk"));
        assert_eq!(lead_artist("Simon & Garfunkel").as_deref(), Some("Simon"));
        assert_eq!(lead_artist("Аквариум"), None);
        assert_eq!(main_title("Акустика: История Аквариума - Том I").as_deref(), Some("Акустика"));
        assert_eq!(main_title("Акустика. История Аквариума. Том I").as_deref(), Some("Акустика"));
        assert_eq!(main_title("Акустика: История Аквариума, том I").as_deref(), Some("Акустика"));
        assert_eq!(main_title("Exile on Main St. (2009 Re-Mastered)"), None);
        assert_eq!(main_title("St. Elsewhere"), None);
        assert_eq!(main_title("Акустика"), None);
        assert_eq!(bracket_names("Aquarium [Аквариум]"), ["Aquarium", "Аквариум"]);
        assert!(bracket_names("Аквариум").is_empty());
        assert!(same_artist("Aquarium [Аквариум]", "Aquarium") && same_artist("Аквариум", "Aquarium"));
        assert_eq!(lead_artist("AC/DC"), None);
        assert!(same_artist("Андрей Макаревич & Папоротник", "Андрей Макаревич"));
        assert!(is_various("Various Artists") && is_various("Разные исполнители") && !is_various("Various Cruelties"));
        assert!(EDITION.is_match("Remain in Light (Deluxe Version)"));
        for (t, tier) in [
            ("Sticky Fingers", 0),
            ("Sticky Fingers (Remastered)", 1),
            ("Sticky Fingers (2009 Re-Mastered)", 1),
            ("Let It Bleed (Mono Version)", 1),
            ("Sticky Fingers (Super Deluxe)", 2),
            ("Let It Bleed (50th Anniversary Edition)", 2),
            ("Exile on Main St. (Deluxe Version)", 2),
            ("Get Yer Ya-Ya's Out! (Live)", 2),
        ] {
            assert_eq!(edition_tier(t), tier, "{t}");
        }
        assert!(JUNK.is_match("Karaoke - Talking Heads"));
    }
}
