//! Search that forgives, for every app (search3 / search2, the Jam and shared-playlist guest pages) and Encore's
//! `searchLyrics`:
//!
//! - **Names** (songs, albums, artists) are matched in memory, on a folded copy of the library's names: lower case,
//!   no accents, no punctuation ("beyonce" finds Beyoncé, "acdc" AC/DC, "dont" Don't, "pink" P!nk). A word that's
//!   nowhere in the library is taken as misspelt and the nearest words stand in for it ("beatls" finds The Beatles).
//!   Results are ranked: a whole word before the start of one before the middle of one, the title before the artist
//!   before the album, an exact title first, then what you play most.
//! - **Filters** narrow it: `artist:` `album:` `title:` `genre:` `year:` (`year:1999`, `year:1990-1999`, `year:90s`),
//!   and `lyrics:` searches the words of the songs instead.
//! - **Lyrics** are kept as text (lyrics_text) with a full-text index (lyrics_fts), filled in the background from
//!   the files' own lyrics and what was looked up online; with `lyrics_fetch_all` the songs that have none are
//!   looked up too, a few a minute.

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{
        Arc, RwLock,
        atomic::{AtomicI64, AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::Result;
use tracing::{debug, info, warn};
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

use crate::{api::AppState, db::now};

// ── folding ──

/// A name as search compares it: lower case, accents and apostrophes gone, `&` as "and", every other sign a
/// space, one space between words. "Beyoncé" → "beyonce", "AC/DC" → "ac dc", "Don't" → "dont", "P!nk" → "pink",
/// "Ke$ha" → "kesha".
pub fn fold(s: &str) -> String {
    let chars: Vec<char> = s.nfkd().flat_map(char::to_lowercase).filter(|c| !is_combining_mark(*c)).collect();
    let at = |i: usize| chars.get(i).copied().unwrap_or(' ');
    let mut out = String::with_capacity(s.len());
    let space = |out: &mut String| {
        if !out.is_empty() && !out.ends_with(' ') {
            out.push(' ');
        }
    };
    for (i, &ch) in chars.iter().enumerate() {
        let before = if i == 0 { ' ' } else { at(i - 1) };
        let after = at(i + 1);
        match ch {
            '\'' | '’' | '‘' | 'ʼ' | '`' | '´' => {}
            '&' => {
                space(&mut out);
                out.push_str("and ");
            }
            // letters written as signs: P!nk, Ke$ha, A$AP, $uicideboy$ (but not "$100", "Wham!")
            '!' if before.is_alphabetic() && after.is_alphabetic() => out.push('i'),
            '$' if after.is_alphabetic() || (before.is_alphabetic() && !after.is_numeric()) => out.push('s'),
            'ß' => out.push_str("ss"),
            'æ' => out.push_str("ae"),
            'œ' => out.push_str("oe"),
            'ø' => out.push('o'),
            'đ' | 'ð' => out.push('d'),
            'ł' => out.push('l'),
            'ı' => out.push('i'),
            'þ' => out.push_str("th"),
            c if c.is_alphanumeric() => out.push(c),
            _ => space(&mut out),
        }
    }
    let n = out.trim_end().len();
    out.truncate(n);
    out
}

/// How many single-letter slips (one changed, added, dropped, or two swapped) turn `a` into `b`, if at most `max`.
fn slips(a: &[char], b: &[char], max: usize) -> Option<usize> {
    if a.len().abs_diff(b.len()) > max {
        return None;
    }
    let (mut before, mut prev, mut cur) =
        (vec![0usize; b.len() + 1], (0..=b.len()).collect::<Vec<_>>(), vec![0usize; b.len() + 1]);
    for i in 1..=a.len() {
        cur[0] = i;
        let mut least = cur[0];
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut d = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d = d.min(before[j - 2] + 1);
            }
            cur[j] = d;
            least = least.min(d);
        }
        if least > max {
            return None;
        }
        std::mem::swap(&mut before, &mut prev);
        std::mem::swap(&mut prev, &mut cur);
    }
    Some(prev[b.len()]).filter(|d| *d <= max)
}

// ── what was typed ──

/// What was typed, taken apart: the words (each folded; a "quoted phrase" stays together), and the filters.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Query {
    pub terms: Vec<String>,
    pub artist: Vec<String>,
    pub album: Vec<String>,
    pub title: Vec<String>,
    pub genre: Vec<String>,
    pub years: Option<(i64, i64)>,
    /// `lyrics:` and what follows it: search the songs' words instead of their names
    pub lyrics: Option<String>,
}

fn years(v: &str) -> Option<(i64, i64)> {
    let v = v.trim().to_lowercase();
    let year = |s: &str| s.trim().parse::<i64>().ok().filter(|y| (1000..=9999).contains(y));
    if let Some(d) = v.strip_suffix('s') {
        // a decade: 1990s, 90s, 00s
        let from = match d.len() {
            4 => year(d)?,
            2 => {
                let n: i64 = d.parse().ok()?;
                if n < 30 { 2000 + n } else { 1900 + n }
            }
            _ => return None,
        };
        return (from % 10 == 0).then_some((from, from + 9));
    }
    for sep in ["..", "-", "–"] {
        if let Some((a, b)) = v.split_once(sep) {
            let (a, b) = (year(a)?, year(b)?);
            return Some((a.min(b), a.max(b)));
        }
    }
    year(&v).map(|y| (y, y))
}

impl Query {
    pub fn parse(q: &str) -> Self {
        /// The value at the start of `s` (quoted, or up to the next space), and what follows it.
        fn value(s: &str) -> (&str, &str) {
            if let Some(r) = s.strip_prefix('"') {
                return match r.find('"') {
                    Some(end) => (&r[..end], &r[end + 1..]),
                    None => (r, ""),
                };
            }
            let end = s.find(char::is_whitespace).unwrap_or(s.len());
            (&s[..end], &s[end..])
        }
        let mut out = Query::default();
        let mut rest = q.trim();
        while !rest.is_empty() {
            let word_end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            let key = rest[..word_end].find(':').map(|i| (rest[..i].to_lowercase(), &rest[i + 1..]));
            let known = key.as_ref().map(|(k, _)| k.as_str()).filter(|k| {
                matches!(*k, "artist" | "album" | "title" | "song" | "track" | "genre" | "year" | "lyrics" | "lyric")
            });
            let (Some(k), Some((_, after))) = (known, key.as_ref()) else {
                let (v, r) = value(rest);
                let f = fold(v);
                if !f.is_empty() {
                    out.terms.push(f);
                }
                rest = r.trim_start();
                continue;
            };
            let after = after.trim_start();
            if k.starts_with("lyric") {
                // everything after it (or just what's in quotes, when more follows)
                let (v, r) = if after.starts_with('"') { value(after) } else { (after, "") };
                if !v.trim().is_empty() {
                    out.lyrics = Some(v.trim().to_string());
                }
                rest = r.trim_start();
                continue;
            }
            let (v, r) = value(after);
            rest = r.trim_start();
            if k == "year" {
                out.years = years(v).or(out.years);
                continue;
            }
            let f = fold(v);
            if f.is_empty() {
                continue;
            }
            match k {
                "artist" => out.artist.push(f),
                "album" => out.album.push(f),
                "genre" => out.genre.push(f),
                _ => out.title.push(f),
            }
        }
        out
    }

    /// Nothing asked for: the whole library is listed (Subsonic's empty query, or `""`).
    pub fn is_empty(&self) -> bool {
        self.terms.is_empty() && !self.narrows() && self.lyrics.is_none()
    }

    /// Whether a filter on the names is set.
    fn narrows(&self) -> bool {
        !(self.artist.is_empty() && self.album.is_empty() && self.title.is_empty() && self.genre.is_empty())
            || self.years.is_some()
    }

    /// Whether anything but `lyrics:` was typed.
    pub fn has_names(&self) -> bool {
        !self.terms.is_empty() || self.narrows()
    }

    /// The names in it as plain words (for a search somewhere that knows no filters: Deezer).
    pub fn plain(&self) -> String {
        [&self.terms, &self.title, &self.artist, &self.album].into_iter().flatten().cloned().collect::<Vec<_>>().join(" ")
    }
}

// ── the words there are ──

struct Word {
    /// as it's compared: a folded word, or a name's words run together ("acdc", "ledzeppelin")
    key: String,
    /// what to look for when it stands in for a misspelt word (the name with its spaces: "ac dc")
    term: String,
    len: u8,
    count: u32,
}

/// Every word of the names (or of the lyrics), sorted, with how often it's there.
#[derive(Default)]
pub struct Vocab(Vec<Word>);

impl Vocab {
    fn new(counts: HashMap<String, (String, u32)>) -> Self {
        let mut v: Vec<Word> = counts
            .into_iter()
            .map(|(key, (term, count))| Word { len: key.chars().count().min(255) as u8, key, term, count })
            .collect();
        v.sort_by(|a, b| a.key.cmp(&b.key));
        Self(v)
    }

    /// How often `w` is there as a whole word, and whether a word starts with it.
    fn knows(&self, w: &str) -> (u32, bool) {
        let i = self.0.partition_point(|x| x.key.as_str() < w);
        match self.0.get(i) {
            Some(x) if x.key == w => (x.count, true),
            Some(x) => (0, x.key.starts_with(w)),
            None => (0, false),
        }
    }

    /// The words nearest to `w` (one slip for 4 or 5 letters, two from 6), the nearest and most common first.
    fn near(&self, w: &str) -> Vec<(String, u8)> {
        let wc: Vec<char> = w.chars().collect();
        let max = match wc.len() {
            0..=3 => return vec![],
            4..=5 => 1,
            _ => 2,
        };
        let mut found: Vec<(usize, u32, &str)> = vec![];
        let mut buf: Vec<char> = Vec::with_capacity(32);
        for x in &self.0 {
            if (x.len as usize).abs_diff(wc.len()) > max {
                continue;
            }
            buf.clear();
            buf.extend(x.key.chars());
            match slips(&wc, &buf, max) {
                // two slips: only with the same first letter (fewer far-fetched guesses)
                Some(d) if d == 1 || (d == 2 && buf[0] == wc[0]) => found.push((d, x.count, &x.term)),
                _ => {}
            }
        }
        found.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)).then(a.2.cmp(b.2)));
        let best = found.first().map(|f| f.0);
        found.into_iter().filter(|f| Some(f.0) == best).take(5).map(|(d, _, t)| (t.to_string(), d as u8)).collect()
    }

    /// What may stand in for `w`: nothing for a word that's there (or the start of one, still being typed),
    /// unless `always`; a rare word also brings a much more common near one ("beetles" → "beatles").
    fn stand_ins(&self, w: &str, always: bool) -> Vec<(String, u8)> {
        if w.contains(' ') {
            return vec![];
        }
        let (count, starts) = self.knows(w);
        if !always && count == 0 && starts {
            return vec![];
        }
        let near = self.near(w);
        if always || count == 0 {
            return near;
        }
        let much_more = |t: &str| self.knows(t).0 >= count.saturating_mul(10).max(10);
        if count < 3 { near.into_iter().filter(|(t, _)| much_more(t)).collect() } else { vec![] }
    }
}

// ── the names ──

struct SongE {
    id: String,
    lib: i64,
    title: String,
    artist: String,
    album: String,
    genre: String,
    year: i64,
}

struct AlbumE {
    id: String,
    name: String,
    artist: String,
    genre: String,
    year: i64,
}

struct ArtistE {
    id: String,
    name: String,
}

/// As they're read from the database: (id, music folder, title, artist, album, genre, year) and
/// (id, name, artist, genre, year).
type SongRow = (String, i64, String, String, String, Option<String>, Option<i64>);
type AlbumRow = (String, String, String, Option<String>, Option<i64>);

/// What the library looked like when the names were read: a change means they're read again.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
struct Print(i64, i64, i64, i64);

async fn print(st: &AppState) -> Result<Print> {
    let (n, times, names): (i64, i64, i64) = sqlx::query_as(
        "SELECT COUNT(*), COALESCE(SUM(mtime), 0), COALESCE(SUM(LENGTH(title) + LENGTH(artist_name) + LENGTH(album_name) + LENGTH(COALESCE(artists, ''))), 0)
         FROM track WHERE missing_since IS NULL",
    )
    .fetch_one(&st.db)
    .await?;
    let albums: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM album WHERE song_count > 0").fetch_one(&st.db).await?;
    Ok(Print(n, times, names, albums))
}

/// The library's names, folded, with the words in them.
#[derive(Default)]
pub struct Names {
    songs: Vec<SongE>,
    albums: Vec<AlbumE>,
    artists: Vec<ArtistE>,
    vocab: Vocab,
    print: Print,
}

/// One thing to look for, with what may stand in for it when it's misspelt.
struct Term {
    text: String,
    /// without its spaces, for names written apart ("acdc" in "ac dc")
    tight: String,
    alts: Vec<(String, u8)>,
}

impl Term {
    fn new(text: &str, alts: Vec<(String, u8)>) -> Self {
        Self { text: text.to_string(), tight: text.replace(' ', ""), alts }
    }

    /// How well it's in `field`: 100 a whole word, 80 the start of one, 50 inside one, 30 words run together,
    /// 40 / 20 a near word (one slip / two), 0 not there.
    fn hit(&self, field: &str) -> u32 {
        match place(field, &self.text) {
            4 => 100,
            3 => 80,
            2 => 50,
            _ if self.tight.len() >= 3 && run_together(field.as_bytes(), self.tight.as_bytes()) => 30,
            _ => self.alts.iter().filter(|(a, _)| place(field, a) >= 3).map(|(_, d)| 60 - 20 * u32::from(*d)).max().unwrap_or(0),
        }
    }
}

/// Where `term` is in `field` (both folded): 4 as a whole word (or words), 3 at the start of one, 2 inside one,
/// 0 nowhere.
fn place(field: &str, term: &str) -> u8 {
    let (fb, n) = (field.as_bytes(), term.len());
    let mut best = 0;
    for (i, _) in field.match_indices(term) {
        let starts = i == 0 || fb[i - 1] == b' ';
        let ends = i + n == fb.len() || fb[i + n] == b' ';
        let t = if starts && ends {
            4
        } else if starts {
            3
        } else {
            2
        };
        if t > best {
            best = t;
        }
        if best == 4 {
            break;
        }
    }
    best
}

/// Whether `tight` (no spaces) is whole words of `field` run together: "acdc" in "ac dc", "ledzeppelin" in
/// "led zeppelin live".
fn run_together(field: &[u8], tight: &[u8]) -> bool {
    'starts: for start in 0..field.len() {
        if field[start] != tight[0] || (start > 0 && field[start - 1] != b' ') {
            continue;
        }
        let (mut i, mut j, mut crossed) = (start, 0, false);
        while j < tight.len() {
            match field.get(i) {
                Some(b' ') => crossed = true,
                Some(c) if *c == tight[j] => j += 1,
                _ => continue 'starts,
            }
            i += 1;
        }
        if crossed && (i == field.len() || field[i] == b' ') {
            return true;
        }
    }
    false
}

/// What to look for, ready to match.
struct Plan {
    terms: Vec<Term>,
    artist: Vec<Term>,
    album: Vec<Term>,
    title: Vec<Term>,
    genre: Vec<String>,
    years: Option<(i64, i64)>,
    /// the words together, for "the title is exactly this"
    joined: String,
    /// how many of the words may be missing (the last resort for a query with a word too many)
    spare: usize,
}

impl Plan {
    fn new(q: &Query, vocab: &Vocab, always: bool, spare: usize) -> Self {
        let terms = |list: &[String]| list.iter().map(|t| Term::new(t, vocab.stand_ins(t, always))).collect::<Vec<_>>();
        Self {
            terms: terms(&q.terms),
            artist: terms(&q.artist),
            album: terms(&q.album),
            title: terms(&q.title),
            genre: q.genre.clone(),
            years: q.years,
            joined: q.terms.join(" "),
            spare,
        }
    }

    /// The words' score over `fields` (each with its weight, in hundredths), or None when too many are missing.
    fn words(&self, fields: &[(&str, u32)]) -> Option<u32> {
        let (mut total, mut missing) = (0, 0);
        for t in &self.terms {
            let s = fields.iter().map(|(f, w)| t.hit(f) * w / 100).max().unwrap_or(0);
            if s == 0 {
                missing += 1;
                if missing > self.spare {
                    return None;
                }
            }
            total += s;
        }
        Some(total)
    }

    /// A filter's score in its field, or None when one of its words isn't there.
    fn filter(terms: &[Term], field: &str) -> Option<u32> {
        let mut total = 0;
        for t in terms {
            match t.hit(field) {
                0 => return None,
                s => total += s / 4,
            }
        }
        Some(total)
    }

    fn year_genre(&self, year: i64, genre: &str) -> bool {
        self.years.is_none_or(|(a, b)| (a..=b).contains(&year)) && self.genre.iter().all(|g| place(genre, g) > 0)
    }

    /// Extra for a name that is what was typed, or starts with it.
    fn exact(&self, name: &str) -> u32 {
        if self.joined.is_empty() {
            0
        } else if name == self.joined {
            150
        } else if name.starts_with(&self.joined) && name.as_bytes().get(self.joined.len()) == Some(&b' ') {
            60
        } else {
            0
        }
    }

    fn song(&self, s: &SongE) -> Option<u32> {
        if !self.year_genre(s.year, &s.genre) {
            return None;
        }
        let words = self.words(&[(&s.title, 100), (&s.artist, 85), (&s.album, 60)])?;
        let filters =
            Self::filter(&self.title, &s.title)? + Self::filter(&self.artist, &s.artist)? + Self::filter(&self.album, &s.album)?;
        Some(words + filters + self.exact(&s.title))
    }

    fn album(&self, a: &AlbumE) -> Option<u32> {
        if !self.title.is_empty() || !self.year_genre(a.year, &a.genre) {
            return None;
        }
        let words = self.words(&[(&a.name, 100), (&a.artist, 80)])?;
        Some(words + Self::filter(&self.artist, &a.artist)? + Self::filter(&self.album, &a.name)? + self.exact(&a.name))
    }

    fn artist(&self, a: &ArtistE) -> Option<u32> {
        if !self.title.is_empty() || !self.album.is_empty() || !self.genre.is_empty() || self.years.is_some() {
            return None;
        }
        let words = self.words(&[(&a.name, 100)])?;
        Some(words + Self::filter(&self.artist, &a.name)? + self.exact(&a.name))
    }
}

/// What matched, best first: places in the lists of [Names].
#[derive(Default)]
pub struct Found {
    pub songs: Vec<u32>,
    pub albums: Vec<u32>,
    pub artists: Vec<u32>,
    /// not found as typed: a near word stood in for one, or one was left out
    pub loose: bool,
}

impl Found {
    fn is_empty(&self) -> bool {
        self.songs.is_empty() && self.albums.is_empty() && self.artists.is_empty()
    }
}

/// Which lists are wanted, and of which music folders (None: all).
#[derive(Clone, Default)]
pub struct Want {
    pub songs: bool,
    pub albums: bool,
    pub artists: bool,
    pub libs: Option<Vec<i64>>,
}

impl Names {
    async fn read(st: &AppState, print: Print) -> Result<Self> {
        let songs: Vec<SongRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT id, library_id, title, {}, album_name, genre, year FROM track t WHERE missing_since IS NULL",
            crate::library::artists_sql("t")
        )))
        .fetch_all(&st.db)
        .await?;
        let albums: Vec<AlbumRow> =
            sqlx::query_as("SELECT id, name, artist_name, genre, year FROM album WHERE song_count > 0").fetch_all(&st.db).await?;
        let artists: Vec<(String, String)> =
            sqlx::query_as("SELECT id, name FROM artist WHERE album_count > 0").fetch_all(&st.db).await?;
        Ok(tokio::task::spawn_blocking(move || Self::build(songs, albums, artists, print)).await?)
    }

    fn build(songs: Vec<SongRow>, albums: Vec<AlbumRow>, artists: Vec<(String, String)>, print: Print) -> Self {
        // (the same artist and album names come once a song: folded once)
        let mut folded: HashMap<String, String> = HashMap::new();
        let mut f = |s: &str| folded.entry(s.to_string()).or_insert_with(|| fold(s)).clone();
        let mut counts: HashMap<String, (String, u32)> = HashMap::new();
        fn count(counts: &mut HashMap<String, (String, u32)>, name: &str) {
            for w in name.split(' ').filter(|w| w.chars().count() >= 3) {
                counts.entry(w.to_string()).or_insert_with(|| (w.to_string(), 0)).1 += 1;
            }
        }
        let songs: Vec<SongE> = songs
            .into_iter()
            .map(|(id, lib, title, artist, album, genre, year)| {
                let e = SongE {
                    id,
                    lib,
                    title: fold(&title),
                    artist: f(&artist),
                    album: f(&album),
                    genre: f(genre.as_deref().unwrap_or("")),
                    year: year.unwrap_or(0),
                };
                count(&mut counts, &e.title);
                e
            })
            .collect();
        let albums: Vec<AlbumE> = albums
            .into_iter()
            .map(|(id, name, artist, genre, year)| {
                let e = AlbumE {
                    id,
                    name: f(&name),
                    artist: f(&artist),
                    genre: f(genre.as_deref().unwrap_or("")),
                    year: year.unwrap_or(0),
                };
                count(&mut counts, &e.name);
                e
            })
            .collect();
        let artists: Vec<ArtistE> = artists.into_iter().map(|(id, name)| ArtistE { id, name: f(&name) }).collect();
        // every artist a song or an album names (their words count once an artist, not once a song)
        let named: HashSet<&str> =
            songs.iter().map(|s| s.artist.as_str()).chain(albums.iter().map(|a| a.artist.as_str())).collect();
        for name in named {
            count(&mut counts, name);
            // a name of a few words is also known run together: "acdc", "ledzeppelin"
            let words = name.split(' ').count();
            if (2..=4).contains(&words) {
                counts.entry(name.replace(' ', "")).or_insert_with(|| (name.to_string(), 0)).1 += 1;
            }
        }
        Self { songs, albums, artists, vocab: Vocab::new(counts), print }
    }

    fn run(&self, plan: &Plan, want: &Want, plays: &HashMap<String, i64>) -> Found {
        let in_libs = |lib: i64| want.libs.as_ref().is_none_or(|l| l.contains(&lib));
        let mut out = Found::default();
        if want.songs {
            let mut hits: Vec<(u32, i64, u32)> = self
                .songs
                .iter()
                .enumerate()
                .filter(|(_, s)| in_libs(s.lib))
                .filter_map(|(i, s)| plan.song(s).map(|score| (score, plays.get(&s.id).copied().unwrap_or(0), i as u32)))
                .collect();
            hits.sort_by(|a, b| {
                let (x, y) = (&self.songs[a.2 as usize], &self.songs[b.2 as usize]);
                b.0.cmp(&a.0).then(b.1.cmp(&a.1)).then_with(|| x.title.cmp(&y.title)).then_with(|| x.id.cmp(&y.id))
            });
            out.songs = hits.into_iter().map(|h| h.2).collect();
        }
        if want.albums {
            let mut hits: Vec<(u32, u32)> =
                self.albums.iter().enumerate().filter_map(|(i, a)| plan.album(a).map(|s| (s, i as u32))).collect();
            hits.sort_by(|a, b| {
                let (x, y) = (&self.albums[a.1 as usize], &self.albums[b.1 as usize]);
                b.0.cmp(&a.0).then_with(|| x.name.cmp(&y.name)).then_with(|| x.id.cmp(&y.id))
            });
            out.albums = hits.into_iter().map(|h| h.1).collect();
        }
        if want.artists {
            let mut hits: Vec<(u32, u32)> =
                self.artists.iter().enumerate().filter_map(|(i, a)| plan.artist(a).map(|s| (s, i as u32))).collect();
            hits.sort_by(|a, b| {
                let (x, y) = (&self.artists[a.1 as usize], &self.artists[b.1 as usize]);
                b.0.cmp(&a.0).then_with(|| x.name.cmp(&y.name)).then_with(|| x.id.cmp(&y.id))
            });
            out.artists = hits.into_iter().map(|h| h.1).collect();
        }
        out
    }

    /// What matches, best first. Tried as typed (misspelt words corrected); when that finds nothing at all, with
    /// every word allowed a near one; then, for three words or more, with one of them missing.
    pub fn find(&self, q: &Query, want: &Want, plays: &HashMap<String, i64>) -> Found {
        if !q.has_names() {
            return Found::default();
        }
        let plan = Plan::new(q, &self.vocab, false, 0);
        let mut found = self.run(&plan, want, plays);
        found.loose = plan.terms.iter().any(|t| !t.alts.is_empty());
        if found.is_empty() {
            found = self.run(&Plan::new(q, &self.vocab, true, 0), want, plays);
            found.loose = true;
        }
        if found.is_empty() && q.terms.len() >= 3 {
            found = self.run(&Plan::new(q, &self.vocab, true, 1), want, plays);
            found.loose = true;
        }
        found
    }

    pub fn song_ids(&self, places: &[u32]) -> Vec<String> {
        places.iter().map(|i| self.songs[*i as usize].id.clone()).collect()
    }
    pub fn album_ids(&self, places: &[u32]) -> Vec<String> {
        places.iter().map(|i| self.albums[*i as usize].id.clone()).collect()
    }
    pub fn artist_ids(&self, places: &[u32]) -> Vec<String> {
        places.iter().map(|i| self.artists[*i as usize].id.clone()).collect()
    }
}

// ── kept between searches ──

/// The names (read again when the library changed) and the lyrics' words.
#[derive(Default)]
pub struct Search {
    names: RwLock<Option<Arc<Names>>>,
    /// one reading at a time
    reading: tokio::sync::Mutex<()>,
    /// when the library was last compared with the names, and the scan they're from
    checked: AtomicI64,
    scan: AtomicI64,
    /// goes up when the lyrics index changes; the words of the lyrics, as of which change and when
    lyrics_changed: AtomicU64,
    lyric_words: RwLock<Option<(u64, i64, Arc<Vocab>)>>,
}

impl Search {
    /// The library changed without a scan (a song's details were fixed by hand): the names are compared with it
    /// again at the next search.
    pub fn stale(&self) {
        self.checked.store(0, Ordering::Relaxed);
    }
}

/// How long the names are trusted without looking whether the library changed (a scan's end is seen at once).
const TRUST: i64 = 20;
/// The lyrics' words are read again at most this often (the background lookups change them all the time).
const LYRIC_WORDS_EVERY: i64 = 120;

/// The library's names, read again when it changed.
pub async fn names(st: &AppState) -> Arc<Names> {
    let s = &st.search;
    let have = || s.names.read().unwrap_or_else(|e| e.into_inner()).clone();
    let scan = st.scan.last_scan.load(Ordering::Relaxed);
    let fresh = || s.scan.load(Ordering::Relaxed) == scan && now() - s.checked.load(Ordering::Relaxed) < TRUST;
    if let Some(n) = have()
        && fresh()
    {
        return n;
    }
    let _one = s.reading.lock().await;
    let cur = have();
    if let Some(n) = &cur
        && fresh()
    {
        return n.clone(); // read meanwhile by the search before this one
    }
    let read = async {
        let p = print(st).await?;
        match &cur {
            Some(n) if n.print == p => Ok(n.clone()),
            _ => {
                let started = std::time::Instant::now();
                let n = Arc::new(Names::read(st, p).await?);
                debug!(
                    songs = n.songs.len(),
                    words = n.vocab.0.len(),
                    ms = started.elapsed().as_millis() as u64,
                    "search: names read"
                );
                Ok::<_, anyhow::Error>(n)
            }
        }
    };
    match read.await {
        Ok(n) => {
            *s.names.write().unwrap_or_else(|e| e.into_inner()) = Some(n.clone());
            s.scan.store(scan, Ordering::Relaxed);
            s.checked.store(now(), Ordering::Relaxed);
            n
        }
        Err(e) => {
            warn!("search: couldn't read the library's names: {e:#}");
            cur.unwrap_or_default()
        }
    }
}

/// The ids of the songs of a library (`mine`: the host's, see `crate::shelf`) that match `text`, best first (the
/// guest pages' search).
pub async fn song_ids(st: &AppState, text: &str, limit: usize, mine: crate::shelf::Has) -> Vec<String> {
    let q = Query::parse(text);
    if !q.has_names() {
        return vec![];
    }
    let names = names(st).await;
    tokio::task::spawn_blocking(move || {
        let found = names.find(&q, &Want { songs: true, ..Default::default() }, &HashMap::new());
        found.songs.iter().map(|i| &names.songs[*i as usize].id).filter(|id| mine.has(id)).take(limit).cloned().collect()
    })
    .await
    .unwrap_or_default()
}

// ── lyrics: keeping them ──

/// Lyrics as plain text: the lines without their times, at most 20,000 letters.
pub fn plain(raw: &str) -> String {
    let (_, lines) = crate::api::media::parse_lyrics(raw);
    let mut out = String::new();
    for l in lines {
        let t = l.text.trim();
        if t.is_empty() && (out.is_empty() || out.ends_with("\n\n")) {
            continue;
        }
        if out.len() + t.len() > 20_000 {
            break;
        }
        out.push_str(t);
        out.push('\n');
    }
    out.trim_end().to_string()
}

/// Keeps a song's lyrics as text (`body`; empty: it has none) and their words in the index. Says whether the
/// index changed.
async fn keep(st: &AppState, track_id: &str, stamp: &str, body: &str) -> Result<bool> {
    let mut tx = st.db.begin().await?;
    let had: Option<(i64, String)> =
        sqlx::query_as("SELECT id, body FROM lyrics_text WHERE track_id = ?").bind(track_id).fetch_optional(&mut *tx).await?;
    if let Some((id, old)) = &had
        && old == body
    {
        sqlx::query("UPDATE lyrics_text SET stamp = ? WHERE id = ?").bind(stamp).bind(id).execute(&mut *tx).await?;
        tx.commit().await?;
        return Ok(false);
    }
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO lyrics_text (track_id, stamp, body) VALUES (?, ?, ?)
         ON CONFLICT(track_id) DO UPDATE SET stamp = excluded.stamp, body = excluded.body RETURNING id",
    )
    .bind(track_id)
    .bind(stamp)
    .bind(body)
    .fetch_one(&mut *tx)
    .await?;
    if had.is_some_and(|(_, old)| !fold(&old).is_empty()) {
        sqlx::query("DELETE FROM lyrics_fts WHERE rowid = ?").bind(id).execute(&mut *tx).await?;
    }
    let words = fold(body);
    if !words.is_empty() {
        sqlx::query("INSERT INTO lyrics_fts (rowid, words) VALUES (?, ?)").bind(id).bind(words).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    st.search.lyrics_changed.fetch_add(1, Ordering::Relaxed);
    Ok(true)
}

/// A song whose lyrics aren't kept yet, or were kept from something that changed since.
#[derive(sqlx::FromRow)]
struct Unread {
    id: String,
    library_id: i64,
    rel_path: String,
    has_lyrics: bool,
    online: Option<String>,
    stamp: String,
}

const UNREAD: &str = "SELECT t.id, t.library_id, t.rel_path, t.has_lyrics, lc.body AS online,
        t.mtime || ':' || COALESCE(lc.fetched_at, 0) AS stamp
   FROM track t
   LEFT JOIN lyrics_cache lc ON lc.track_id = t.id
   LEFT JOIN lyrics_text lt ON lt.track_id = t.id
  WHERE t.missing_since IS NULL AND (lt.stamp IS NULL OR lt.stamp != t.mtime || ':' || COALESCE(lc.fetched_at, 0))";

fn file_of(st: &AppState, library_id: i64, rel: &str) -> Option<PathBuf> {
    st.libs.iter().find(|(id, _)| *id == library_id).map(|(_, l)| l.path.join(rel))
}

/// Reads one song's lyrics (its file's own; else what was looked up online) and keeps them. A file that can't
/// be reached right now (a drive that's away) is left for the next time.
async fn read_one(st: &AppState, t: Unread) -> Result<bool> {
    let mut raw = None;
    if t.has_lyrics {
        let Some(file) = file_of(st, t.library_id, &t.rel_path) else { return Ok(false) };
        let own = tokio::task::spawn_blocking(move || file.exists().then(|| crate::api::media::own_lyrics(&file))).await?;
        match own {
            None => return Ok(false),
            Some(l) => raw = l,
        }
    }
    let body = plain(raw.as_deref().or(t.online.as_deref()).unwrap_or(""));
    keep(st, &t.id, &t.stamp, &body).await
}

/// Lyrics for `track_id` were just looked up online: into the index at once.
pub async fn note_online(st: &AppState, track_id: &str) {
    let row = sqlx::query_as::<_, Unread>(sqlx::AssertSqlSafe(format!("{UNREAD} AND t.id = ?")))
        .bind(track_id)
        .fetch_optional(&st.db)
        .await;
    if let Ok(Some(t)) = row
        && let Err(e) = read_one(st, t).await
    {
        debug!("search: lyrics of {track_id} not kept: {e:#}");
    }
}

/// Reads the lyrics of every song that's new or changed into the index, and drops those of songs that are gone.
/// Says how many it read. Stops when a scan starts (it carries on after).
pub async fn index_lyrics(st: &AppState) -> Result<usize> {
    let (mut after, mut read) = (String::new(), 0);
    loop {
        let rows = sqlx::query_as::<_, Unread>(sqlx::AssertSqlSafe(format!("{UNREAD} AND t.id > ? ORDER BY t.id LIMIT 200")))
            .bind(&after)
            .fetch_all(&st.db)
            .await?;
        let Some(last) = rows.last() else { break };
        after = last.id.clone();
        for t in rows {
            read += usize::from(read_one(st, t).await?);
        }
        if st.scan.scanning.load(Ordering::Relaxed) {
            return Ok(read);
        }
        // (a first pass over a big library is thousands of small writes: room for the others between them)
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let gone: Vec<i64> =
        sqlx::query_scalar("SELECT id FROM lyrics_text WHERE track_id NOT IN (SELECT id FROM track)").fetch_all(&st.db).await?;
    for id in gone {
        let mut tx = st.db.begin().await?;
        sqlx::query("DELETE FROM lyrics_fts WHERE rowid = ?").bind(id).execute(&mut *tx).await.ok();
        sqlx::query("DELETE FROM lyrics_text WHERE id = ?").bind(id).execute(&mut *tx).await?;
        tx.commit().await?;
        st.search.lyrics_changed.fetch_add(1, Ordering::Relaxed);
    }
    Ok(read)
}

/// Looks up online the lyrics of up to `n` songs that have none and were never asked about, the most played
/// first, one every `pace`. Says how many it asked about and how many of those got an answer (lyrics or "none").
pub async fn fetch_missing(st: &AppState, n: i64, pace: Duration) -> Result<(usize, usize)> {
    const NEVER_ASKED: &str = "t.missing_since IS NULL AND t.has_lyrics = 0
        AND NOT EXISTS (SELECT 1 FROM lyrics_cache lc WHERE lc.track_id = t.id)";
    type Row = (String, String, String, String, i64);
    let mut rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT t.id, t.title, t.artist_name, t.album_name, t.duration_ms FROM annotation an JOIN track t ON t.id = an.item_id
          WHERE an.item_kind = 'track' AND an.play_count > 0 AND {NEVER_ASKED}
          GROUP BY t.id ORDER BY SUM(an.play_count) DESC LIMIT {n}"
    )))
    .fetch_all(&st.db)
    .await?;
    if (rows.len() as i64) < n {
        let more: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT t.id, t.title, t.artist_name, t.album_name, t.duration_ms FROM track t
              WHERE {NEVER_ASKED} ORDER BY t.created_at DESC, t.id LIMIT {n}"
        )))
        .fetch_all(&st.db)
        .await?;
        for r in more {
            if (rows.len() as i64) < n && !rows.iter().any(|x| x.0 == r.0) {
                rows.push(r);
            }
        }
    }
    let (asked, mut answered) = (rows.len(), 0);
    for (id, title, artist, album, ms) in rows {
        if st.scan.scanning.load(Ordering::Relaxed) {
            break;
        }
        crate::online::lyrics(st, &id, &title, &artist, &album, ms / 1000).await;
        let kept: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM lyrics_cache WHERE track_id = ?")
            .bind(&id)
            .fetch_one(&st.db)
            .await
            .unwrap_or(0);
        answered += usize::from(kept > 0);
        tokio::time::sleep(pace).await;
    }
    Ok((asked, answered))
}

/// In the background: the lyrics index kept up with the library (after each scan, and every quarter of an hour),
/// and, with `lyrics_fetch_all`, the lyrics of the songs that have none looked up, one every few seconds.
pub async fn worker(st: Arc<AppState>) {
    const PACE: Duration = Duration::from_secs(3);
    tokio::time::sleep(Duration::from_secs(45)).await;
    let (mut seen_scan, mut last_pass, mut rest_until) = (-1, 0, 0);
    loop {
        while st.scan.scanning.load(Ordering::Relaxed) {
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
        let scan = st.scan.last_scan.load(Ordering::Relaxed);
        if scan != seen_scan || now() - last_pass > 15 * 60 {
            match index_lyrics(&st).await {
                Ok(n) if n > 0 => info!("search: the lyrics of {n} songs read into the index"),
                Ok(_) => {}
                Err(e) => warn!("search: reading lyrics into the index: {e:#}"),
            }
            (seen_scan, last_pass) = (scan, now());
        }
        if st.cfg.lyrics_online && st.cfg.lyrics_fetch_all && now() >= rest_until {
            match fetch_missing(&st, 20, PACE).await {
                Ok((0, _)) => rest_until = now() + 10 * 60, // every song has been asked about
                Ok((_, 0)) => rest_until = now() + 30 * 60, // no answers: the lyrics site is away
                Ok(_) => continue,
                Err(e) => {
                    warn!("search: looking up lyrics: {e:#}");
                    rest_until = now() + 30 * 60;
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(60)).await;
    }
}

// ── lyrics: finding ──

/// A song whose lyrics have what was typed, with the line (or two) where.
#[derive(Debug, Clone, PartialEq)]
pub struct LyricHit {
    pub track_id: String,
    pub line: String,
}

async fn lyric_words(st: &AppState) -> Arc<Vocab> {
    let s = &st.search;
    let changed = s.lyrics_changed.load(Ordering::Relaxed);
    if let Some((at_change, at, v)) = s.lyric_words.read().unwrap_or_else(|e| e.into_inner()).clone()
        && (at_change == changed || now() - at < LYRIC_WORDS_EVERY)
    {
        return v;
    }
    let rows: Vec<(String, i64)> =
        sqlx::query_as("SELECT term, doc FROM lyrics_vocab WHERE LENGTH(term) >= 4").fetch_all(&st.db).await.unwrap_or_default();
    let v = Arc::new(Vocab::new(rows.into_iter().map(|(t, n)| (t.clone(), (t, n.clamp(0, u32::MAX as i64) as u32))).collect()));
    *s.lyric_words.write().unwrap_or_else(|e| e.into_inner()) = Some((changed, now(), v.clone()));
    v
}

/// The line (or two lines in a row) of `body` with the most of the words; `words`: each word with its stand-ins.
fn line_with(body: &str, words: &[Vec<String>]) -> String {
    let lines: Vec<&str> = body.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let folded: Vec<String> = lines.iter().map(|l| fold(l)).collect();
    let count = |text: &str| words.iter().filter(|alts| alts.iter().any(|w| place(text, w) >= 3)).count();
    // the best single line; two in a row only when together they have more of the words
    let (mut best, mut best_n) = (lines.first().map(|l| l.to_string()).unwrap_or_default(), 0);
    for i in 0..lines.len() {
        let n = count(&folded[i]);
        if n > best_n {
            (best, best_n) = (lines[i].to_string(), n);
        }
    }
    let single = best_n;
    for i in 0..lines.len().saturating_sub(1) {
        if single == words.len() {
            break;
        }
        let n = count(&format!("{} {}", folded[i], folded[i + 1]));
        if n > best_n {
            (best, best_n) = (format!("{} / {}", lines[i], lines[i + 1]), n);
        }
    }
    if best.chars().count() > 160 {
        best = best.chars().take(157).collect::<String>().trim_end().to_string() + "…";
    }
    best
}

/// Songs whose lyrics have `text`: the words in a row first, then all of them anywhere (misspelt ones corrected,
/// the last one as far as it's typed); when nothing has them all and there are four or more, all but one.
/// `libs`: only songs of these music folders (their numbers, comma-separated, checked by the caller).
/// `mine`: SQL that says whether the song `t` is in the asker's library (see `crate::shelf`); those come first.
pub async fn lyric_hits(st: &AppState, text: &str, libs: Option<&str>, mine: Option<&str>, limit: usize, offset: usize) -> Vec<LyricHit> {
    let folded = fold(text);
    let words: Vec<&str> = folded.split(' ').filter(|w| !w.is_empty()).take(24).collect();
    if words.is_empty() || limit == 0 {
        return vec![];
    }
    let vocab = lyric_words(st).await;
    let alts: Vec<Vec<String>> = words
        .iter()
        .map(|w| std::iter::once(w.to_string()).chain(vocab.stand_ins(w, false).into_iter().map(|(t, _)| t)).collect())
        .collect();
    // (the words are letters and digits only after folding: safe inside the quotes)
    let any_of = |i: usize, starts: bool| {
        let mut forms: Vec<String> = alts[i].iter().map(|w| format!("\"{w}\"")).collect();
        if starts && words[i].chars().count() >= 3 {
            forms.push(format!("\"{}\" *", words[i]));
        }
        format!("({})", forms.join(" OR "))
    };
    let all_but = |skip: Option<usize>| {
        (0..words.len()).filter(|i| Some(*i) != skip).map(|i| any_of(i, i + 1 == words.len())).collect::<Vec<_>>().join(" AND ")
    };
    let mut asks = vec![];
    if words.len() >= 2 {
        asks.push(format!("\"{}\" *", words.join(" ")));
    }
    asks.push(all_but(None));
    let in_libs = libs.map(|ids| format!("AND t.library_id IN ({ids})")).unwrap_or_default();
    let mine_first = mine.filter(|m| *m != "1").map(|m| format!("({m}) DESC,")).unwrap_or_default();
    let sql = format!(
        "SELECT lt.track_id, lt.body FROM lyrics_fts JOIN lyrics_text lt ON lt.id = lyrics_fts.rowid
           JOIN track t ON t.id = lt.track_id
          WHERE lyrics_fts MATCH ? AND t.missing_since IS NULL {in_libs}
          ORDER BY {mine_first} lyrics_fts.rank, lt.track_id LIMIT {}",
        offset + limit
    );
    let mut found: Vec<(String, String)> = vec![];
    let run = async |ask: &str, found: &mut Vec<(String, String)>| {
        let rows: Vec<(String, String)> =
            sqlx::query_as(sqlx::AssertSqlSafe(sql.clone())).bind(ask).fetch_all(&st.db).await.unwrap_or_else(|e| {
                debug!("search: lyrics ask {ask:?}: {e}");
                vec![]
            });
        for r in rows {
            if found.len() < offset + limit && !found.iter().any(|f| f.0 == r.0) {
                found.push(r);
            }
        }
    };
    for ask in &asks {
        if found.len() < offset + limit {
            run(ask, &mut found).await;
        }
    }
    if found.is_empty() && words.len() >= 4 {
        for skip in 0..words.len() {
            run(&all_but(Some(skip)), &mut found).await;
        }
    }
    found.into_iter().skip(offset).map(|(track_id, body)| LyricHit { line: line_with(&body, &alts), track_id }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_fold_to_what_people_type() {
        for (name, typed) in [
            ("Beyoncé", "beyonce"),
            ("AC/DC", "ac dc"),
            ("Don't Stop Me Now", "dont stop me now"),
            ("P!nk", "pink"),
            ("Ke$ha", "kesha"),
            ("A$AP Rocky", "asap rocky"),
            ("$uicideboy$", "suicideboys"),
            ("Wham!", "wham"),
            ("$100 Bill", "100 bill"),
            ("Simon & Garfunkel", "simon and garfunkel"),
            ("Sigur Rós", "sigur ros"),
            ("Mötley Crüe", "motley crue"),
            ("Björk", "bjork"),
            ("Кино", "кино"),
            ("Straße", "strasse"),
            ("  R.E.M.  ", "r e m"),
            ("blink-182", "blink 182"),
            ("Guns N’ Roses", "guns n roses"),
        ] {
            assert_eq!(fold(name), typed, "{name}");
        }
        assert_eq!(fold("!!!"), "");
    }

    #[test]
    fn slips_are_counted_up_to_a_limit() {
        let d = |a: &str, b: &str, max| slips(&a.chars().collect::<Vec<_>>(), &b.chars().collect::<Vec<_>>(), max);
        assert_eq!(d("beatles", "beatles", 2), Some(0));
        assert_eq!(d("beatls", "beatles", 2), Some(1)); // a letter missing
        assert_eq!(d("baetles", "beatles", 2), Some(1)); // two swapped
        assert_eq!(d("beetles", "beatles", 2), Some(1)); // one changed
        assert_eq!(d("zepelin", "zeppelin", 1), Some(1));
        assert_eq!(d("nirvanna", "nirvana", 1), Some(1));
        assert_eq!(d("metalica", "megadeth", 2), None);
        assert_eq!(d("abc", "abcdef", 2), None);
    }

    #[test]
    fn what_was_typed_is_taken_apart() {
        let q = Query::parse("  dark side artist:\"pink floyd\" year:1973 ");
        assert_eq!(q.terms, ["dark", "side"]);
        assert_eq!(q.artist, ["pink floyd"]);
        assert_eq!(q.years, Some((1973, 1973)));
        assert_eq!(Query::parse("genre:jazz year:1955-1965").years, Some((1955, 1965)));
        assert_eq!(Query::parse("year:90s").years, Some((1990, 1999)));
        assert_eq!(Query::parse("year:2010s").years, Some((2010, 2019)));
        assert_eq!(Query::parse("year:00s").years, Some((2000, 2009)));
        assert_eq!(Query::parse("year:soon").years, None);
        // a phrase in quotes stays together; Subsonic's "" is everything
        assert_eq!(Query::parse("\"let it be\" beatles").terms, ["let it be", "beatles"]);
        assert!(Query::parse("\"\"").is_empty() && Query::parse("  ").is_empty());
        assert_eq!(Query::parse("\"One\"").terms, ["one"]);
        // lyrics: takes the rest, or what's in quotes
        assert_eq!(Query::parse("lyrics: is this the real life").lyrics.as_deref(), Some("is this the real life"));
        let q = Query::parse("lyrics:\"real life\" artist:queen");
        assert_eq!((q.lyrics.as_deref(), q.artist.as_slice()), (Some("real life"), ["queen".to_string()].as_slice()));
        // a colon that's no filter is just text
        assert_eq!(Query::parse("re: stacks").terms, ["re", "stacks"]);
        assert_eq!(Query::parse("title:yesterday").title, ["yesterday"]);
        assert_eq!(Query::parse("artist:queen bohemian album:opera").plain(), "bohemian queen opera");
    }

    fn library() -> Names {
        let song = |id: &str, title: &str, artist: &str, album: &str, genre: &str, year: i64| {
            (id.to_string(), 1, title.to_string(), artist.to_string(), album.to_string(), Some(genre.to_string()), Some(year))
        };
        let songs = vec![
            song("s1", "Bohemian Rhapsody", "Queen", "A Night at the Opera", "Rock", 1975),
            song("s2", "Killer Queen", "Queen", "Sheer Heart Attack", "Rock", 1974),
            song("s3", "Yesterday", "The Beatles", "Help!", "Rock", 1965),
            song("s4", "Let It Be", "The Beatles", "Let It Be", "Rock", 1970),
            song("s5", "Halo", "Beyoncé", "I Am… Sasha Fierce", "Pop", 2008),
            song("s6", "Back in Black", "AC/DC", "Back in Black", "Hard Rock", 1980),
            song("s7", "Don't Stop Me Now", "Queen", "Jazz", "Rock", 1978),
            song("s8", "So What", "Miles Davis", "Kind of Blue", "Jazz", 1959),
            song("s9", "So What", "P!nk", "Funhouse", "Pop", 2008),
            song("s10", "Stairway to Heaven", "Led Zeppelin", "Led Zeppelin IV", "Rock", 1971),
            song("s11", "Dancing Queen", "ABBA", "Arrival", "Pop", 1976),
            song("s12", "Группа крови", "Кино", "Группа крови", "Rock", 1988),
        ];
        let mut albums: Vec<AlbumRow> = vec![];
        let mut artists: Vec<(String, String)> = vec![];
        for s in &songs {
            if !albums.iter().any(|a| a.1 == s.4) {
                albums.push((format!("al-{}", s.0), s.4.clone(), s.3.clone(), s.5.clone(), s.6));
            }
            if !artists.iter().any(|a| a.1 == s.3) {
                artists.push((format!("ar-{}", s.0), s.3.clone()));
            }
        }
        Names::build(songs, albums, artists, Print::default())
    }

    fn songs(n: &Names, q: &str) -> Vec<String> {
        let want = Want { songs: true, albums: true, artists: true, libs: None };
        n.song_ids(&n.find(&Query::parse(q), &want, &HashMap::new()).songs)
    }
    fn artists(n: &Names, q: &str) -> Vec<String> {
        let want = Want { songs: true, albums: true, artists: true, libs: None };
        let f = n.find(&Query::parse(q), &want, &HashMap::new());
        f.artists.iter().map(|i| n.artists[*i as usize].name.clone()).collect()
    }

    #[test]
    fn misspelt_names_are_found() {
        let n = library();
        assert_eq!(songs(&n, "bohemian rapsody"), ["s1"]);
        assert_eq!(songs(&n, "bohemain rhapsody"), ["s1"]);
        assert_eq!(artists(&n, "beatls"), ["the beatles"]);
        assert_eq!(artists(&n, "the beetles"), ["the beatles"]);
        assert_eq!(artists(&n, "led zepelin"), ["led zeppelin"]);
        assert_eq!(songs(&n, "stairway to heavn"), ["s10"]);
        assert_eq!(songs(&n, "yesterdya"), ["s3"]);
        // nothing near: nothing found, not everything
        assert!(songs(&n, "xylophone quartet").is_empty());
    }

    #[test]
    fn accents_signs_and_spaces_dont_matter() {
        let n = library();
        assert_eq!(songs(&n, "beyonce halo"), ["s5"]);
        assert_eq!(songs(&n, "BEYONCÉ"), ["s5"]);
        assert_eq!(artists(&n, "acdc"), ["ac dc"]);
        assert_eq!(artists(&n, "ac/dc"), ["ac dc"]);
        assert_eq!(artists(&n, "ac dc"), ["ac dc"]);
        assert_eq!(artists(&n, "ledzeppelin"), ["led zeppelin"]);
        assert_eq!(artists(&n, "ledzepelin"), ["led zeppelin"]); // run together and misspelt
        assert_eq!(songs(&n, "dont stop me now"), ["s7"]);
        assert_eq!(songs(&n, "don't stop me"), ["s7"]);
        assert_eq!(artists(&n, "pink"), ["pink"]);
        assert_eq!(songs(&n, "кино"), ["s12"]);
        assert_eq!(songs(&n, "КИНО группа"), ["s12"]);
    }

    #[test]
    fn the_best_match_comes_first() {
        let n = library();
        // the title before the artist; a whole word before part of one
        let q = songs(&n, "queen");
        assert_eq!(&q[..2], ["s11", "s2"], "titles with the word first: {q:?}");
        assert!(q.contains(&"s1".to_string()) && q.contains(&"s7".to_string()));
        // the exact title first
        assert_eq!(songs(&n, "let it be")[0], "s4");
        // what you play most first among equals
        let want = Want { songs: true, ..Default::default() };
        let plays: HashMap<String, i64> = [("s9".to_string(), 12)].into();
        let f = n.find(&Query::parse("so what"), &want, &plays);
        assert_eq!(n.song_ids(&f.songs), ["s9", "s8"]);
        // a word still being typed
        assert_eq!(songs(&n, "bohem"), ["s1"]);
        assert_eq!(songs(&n, "stair heav"), ["s10"]);
    }

    #[test]
    fn a_word_too_many_still_finds_it() {
        let n = library();
        assert_eq!(songs(&n, "bohemian rhapsody by queen"), ["s1"]);
        assert_eq!(songs(&n, "play yesterday beatles"), ["s3"]);
    }

    #[test]
    fn filters_narrow_it() {
        let n = library();
        assert_eq!(songs(&n, "artist:queen year:1975"), ["s1"]);
        assert_eq!(songs(&n, "so what genre:jazz"), ["s8"]);
        assert_eq!(songs(&n, "so what artist:pink"), ["s9"]);
        assert_eq!(songs(&n, "year:1970-1975 artist:qeen"), ["s1", "s2"]);
        assert_eq!(songs(&n, "album:\"kind of blue\""), ["s8"]);
        assert_eq!(songs(&n, "title:queen"), ["s11", "s2"]);
        assert_eq!(songs(&n, "year:2008").len(), 2);
        assert_eq!(artists(&n, "artist:beatles"), ["the beatles"]);
        assert!(artists(&n, "year:2008").is_empty()); // a year says nothing about an artist
        // only one music folder
        let want = Want { songs: true, libs: Some(vec![2]), ..Default::default() };
        assert!(n.find(&Query::parse("queen"), &want, &HashMap::new()).songs.is_empty());
    }

    #[test]
    fn the_line_with_the_words_is_shown() {
        let body = "Is this the real life?\nIs this just fantasy?\nCaught in a landslide\nNo escape from reality";
        let w = |s: &str| fold(s).split(' ').map(|w| vec![w.to_string()]).collect::<Vec<_>>();
        assert_eq!(line_with(body, &w("caught in a landslide")), "Caught in a landslide");
        assert_eq!(line_with(body, &w("real life is this just")), "Is this the real life? / Is this just fantasy?");
        assert_eq!(line_with(body, &w("nothing here")), "Is this the real life?");
        assert_eq!(line_with("", &w("x")), "");
        assert_eq!(plain("[ar:Someone]\n[00:01.50]one\n\n\n[00:03.00]two\n"), "one\ntwo");
    }
}
