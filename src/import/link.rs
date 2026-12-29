//! A playlist or an album by its link: paste what the other app's Share gives you, and it's read from that service.
//!
//! - Spotify (`open.spotify.com/playlist/…`, `/album/…`, `spotify:playlist:…`, `spotify.link/…`): through the
//!   Spotify account Spotify sync is signed in to when there is one (every song, with ISRCs); otherwise from the
//!   public page Spotify makes for embedding it (no account; a playlist's first 100 songs).
//! - Apple Music (`music.apple.com/<country>/playlist/…/pl.…`, `/album/…/<id>`): an album from the iTunes lookup
//!   API; a playlist from its public page (the songs' ids), then the same API for their names.
//! - Deezer (`deezer.com/playlist/…`, `/album/…`, `link.deezer.com/…`): Deezer's public API. A profile link
//!   (`deezer.com/profile/…`) brings the whole public profile, as `import deezer:<id>` does.
//! - TIDAL (`tidal.com/browse/playlist/…`, `/album/…`): TIDAL's API, with the server's own key
//!   (`tidal_client_id`, `tidal_client_secret`).
//!
//! A playlist comes out as one `Playlist` with its `Source`, so importing the link again updates the playlist it
//! made; an album as its songs to have (`album_songs`) and the album to heart. Only public things can be read this
//! way: a private playlist has to be made public (or shared by link) first.

use std::{collections::HashMap, sync::LazyLock, time::Duration};

use anyhow::{Context, Result, anyhow, bail};
use regex::Regex;
use serde_json::Value;

use super::{Album, Parsed, Playlist, Song, Source};
use crate::api::AppState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Service {
    Spotify,
    Apple,
    Deezer,
    Tidal,
}

impl Service {
    pub const ALL: [Service; 4] = [Service::Spotify, Service::Apple, Service::Deezer, Service::Tidal];

    /// As it's stored and sent to apps.
    pub fn id(self) -> &'static str {
        match self {
            Service::Spotify => "spotify",
            Service::Apple => "apple",
            Service::Deezer => "deezer",
            Service::Tidal => "tidal",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Service::Spotify => "Spotify",
            Service::Apple => "Apple Music",
            Service::Deezer => "Deezer",
            Service::Tidal => "TIDAL",
        }
    }

    /// Can its links be read on this server, and if not, what's missing.
    pub fn ready(self, st: &AppState) -> Result<(), &'static str> {
        match self {
            Service::Tidal if st.cfg.tidal_client_id.is_none() || st.cfg.tidal_client_secret.is_none() => {
                Err("TIDAL links need TIDAL's free API key on the server: tidal_client_id and tidal_client_secret (developer.tidal.com)")
            }
            _ => Ok(()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Playlist,
    Album,
    /// someone's whole public profile (Deezer)
    Profile,
}

impl Kind {
    fn word(self) -> &'static str {
        match self {
            Kind::Playlist => "playlist",
            Kind::Album => "album",
            Kind::Profile => "profile",
        }
    }
}

/// What a pasted link names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub service: Service,
    pub kind: Kind,
    /// its id there (Apple Music: "<country>/<id>")
    pub id: String,
    /// its address, tidied: to open it, and to read it again
    pub url: String,
}

impl Link {
    /// One name per playlist or album, however its link was written: "spotify:playlist:<id>".
    pub fn key(&self) -> String {
        format!("{}:{}:{}", self.service.id(), self.kind.word(), self.id)
    }
}

/// A pasted text read: a link, or a share link that has to be followed to find out what it names.
#[derive(Debug, PartialEq)]
pub enum Pasted {
    Link(Link),
    Short(String),
}

const ONE_SONG: &str = "that's a link to one song: paste a playlist or album link (for one song, search for it and heart it)";

fn all(s: &str, ok: impl Fn(char) -> bool) -> bool {
    !s.is_empty() && s.chars().all(ok)
}

fn spotify_link(kind: Kind, id: &str) -> Result<Pasted> {
    if id.len() != 22 || !all(id, |c| c.is_ascii_alphanumeric()) {
        bail!("that Spotify link's id isn't one Spotify gives (22 letters and digits)");
    }
    Ok(Pasted::Link(Link { service: Service::Spotify, kind, id: id.into(), url: format!("https://open.spotify.com/{}/{id}", kind.word()) }))
}

/// What a pasted text names. The link may sit in a sentence ("Listen to this: https://…"), come without
/// "https://", or be Spotify's own "spotify:playlist:…".
pub fn parse(text: &str) -> Result<Pasted> {
    let text = text.trim();
    if text.is_empty() {
        bail!("paste a playlist or album link");
    }
    if text.len() > 2000 {
        bail!("that's too long to be a link");
    }
    let tidy = |w: &str| w.trim_matches(|c: char| "<>\"'()[],;".contains(c)).to_string();
    let words: Vec<String> = text.split_whitespace().map(tidy).collect();
    if let Some(uri) = words.iter().find(|w| w.starts_with("spotify:")) {
        let parts: Vec<&str> = uri.split(':').collect();
        return match parts.as_slice() {
            [_, "playlist", id] | [_, "user", _, "playlist", id] => spotify_link(Kind::Playlist, id),
            [_, "album", id] => spotify_link(Kind::Album, id),
            [_, "track", _] => bail!(ONE_SONG),
            _ => bail!("only Spotify playlists and albums can be brought in by link"),
        };
    }
    let word = words
        .iter()
        .find(|w| w.contains("://"))
        .or_else(|| words.iter().find(|w| w.contains('.') && w.contains('/')))
        .ok_or_else(|| anyhow!("that doesn't look like a link: paste what Share → Copy link gives you"))?;
    let with_scheme = if word.contains("://") { word.clone() } else { format!("https://{word}") };
    let u = reqwest::Url::parse(&with_scheme).map_err(|_| anyhow!("that doesn't look like a link"))?;
    if !matches!(u.scheme(), "http" | "https") {
        bail!("that doesn't look like a link");
    }
    let host = u.host_str().unwrap_or("").to_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    let segs: Vec<&str> = u.path_segments().map(|s| s.filter(|x| !x.is_empty()).collect()).unwrap_or_default();
    let is_country = |s: &str| s.len() == 2 && all(s, |c| c.is_ascii_alphabetic());
    match host {
        "open.spotify.com" | "play.spotify.com" => {
            let mut s = &segs[..];
            while let [first, rest @ ..] = s {
                if first.starts_with("intl-") || *first == "embed" { s = rest } else { break }
            }
            if let ["user", _, rest @ ..] = s {
                s = rest;
            }
            match s {
                ["playlist", id, ..] => spotify_link(Kind::Playlist, id),
                ["album", id, ..] => spotify_link(Kind::Album, id),
                ["track", ..] => bail!(ONE_SONG),
                _ => bail!("only Spotify playlists and albums can be brought in by link"),
            }
        }
        "spotify.link" | "spotify.app.link" | "link.deezer.com" | "deezer.page.link" | "dzr.page.link" => {
            Ok(Pasted::Short(format!("https://{host}{}", u.path())))
        }
        "deezer.com" => {
            let s = match &segs[..] {
                [lang, rest @ ..] if is_country(lang) => rest,
                s => s,
            };
            let (kind, id) = match s {
                ["playlist", id, ..] => (Kind::Playlist, *id),
                ["album", id, ..] => (Kind::Album, *id),
                ["profile", id, ..] => (Kind::Profile, *id),
                ["track", ..] => bail!(ONE_SONG),
                _ => bail!("only Deezer playlists, albums and profiles can be brought in by link"),
            };
            if !all(id, |c| c.is_ascii_digit()) || id.len() > 20 {
                bail!("that Deezer link's id isn't a number");
            }
            Ok(Pasted::Link(Link { service: Service::Deezer, kind, id: id.into(), url: format!("https://www.deezer.com/{}/{id}", kind.word()) }))
        }
        "music.apple.com" | "embed.music.apple.com" | "geo.music.apple.com" => {
            let (cc, s) = match &segs[..] {
                [cc, rest @ ..] if is_country(cc) => (cc.to_lowercase(), rest),
                s => ("us".to_string(), s),
            };
            let last = s.last().copied().unwrap_or("");
            let kind = match s {
                ["library", ..] => bail!(
                    "that link is to your own Apple Music library, which only you can open: use Share → Copy Link on the playlist"
                ),
                ["playlist", ..] => Kind::Playlist,
                ["album", ..] if u.query_pairs().any(|(k, _)| k == "i") => bail!(ONE_SONG),
                ["album", ..] => Kind::Album,
                ["song", ..] => bail!(ONE_SONG),
                _ => bail!("only Apple Music playlists and albums can be brought in by link"),
            };
            let ok = match kind {
                Kind::Playlist => last.starts_with("pl.") && last.len() > 3 && last.len() < 80 && all(last, |c| c.is_ascii_alphanumeric() || "-_.".contains(c)),
                _ => all(last, |c| c.is_ascii_digit()) && last.len() <= 20,
            };
            if !ok {
                bail!("that Apple Music link doesn't end in a {} id", kind.word());
            }
            // the page is read at this address: the name in the middle is kept as it was
            let middle: Vec<&str> = s[1..s.len() - 1].iter().copied().filter(|m| all(m, |c| c.is_ascii_alphanumeric() || "-_.%".contains(c))).take(1).collect();
            let mut path = format!("/{cc}/{}", kind.word());
            for m in middle {
                path.push('/');
                path.push_str(m);
            }
            Ok(Pasted::Link(Link { service: Service::Apple, kind, id: format!("{cc}/{last}"), url: format!("https://music.apple.com{path}/{last}") }))
        }
        "tidal.com" | "listen.tidal.com" | "embed.tidal.com" => {
            let s = match &segs[..] {
                ["browse", rest @ ..] => rest,
                s => s,
            };
            let (kind, id) = match s {
                ["playlist" | "playlists", id, ..] => (Kind::Playlist, *id),
                ["album" | "albums", id, ..] => (Kind::Album, *id),
                ["track" | "tracks", ..] => bail!(ONE_SONG),
                _ => bail!("only TIDAL playlists and albums can be brought in by link"),
            };
            let ok = match kind {
                Kind::Playlist => id.len() == 36 && all(id, |c| c.is_ascii_hexdigit() || c == '-'),
                _ => all(id, |c| c.is_ascii_digit()) && id.len() <= 20,
            };
            if !ok {
                bail!("that TIDAL link's id isn't one TIDAL gives");
            }
            let id = id.to_lowercase();
            Ok(Pasted::Link(Link { service: Service::Tidal, kind, url: format!("https://tidal.com/browse/{}/{id}", kind.word()), id }))
        }
        "music.youtube.com" | "youtube.com" | "m.youtube.com" | "youtu.be" => bail!(
            "YouTube Music links can't be read yet: get your playlists with Google Takeout and bring that file in instead"
        ),
        h if h.starts_with("music.amazon.") => bail!(
            "Amazon Music links can't be read: export the playlist as a file (CSV or M3U) and bring that in instead"
        ),
        _ => bail!("links from {host} aren't known here: Spotify, Apple Music, Deezer and TIDAL links are"),
    }
}

/// A link in a page (where a share link ends up when it doesn't redirect).
fn in_page(body: &str) -> Option<Link> {
    static LINKS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"https?://(?:open\.spotify\.com|(?:www\.)?deezer\.com|music\.apple\.com|(?:listen\.)?tidal\.com)/[^\s"'<>\\]+"#).unwrap()
    });
    let body = body.replace("\\/", "/").replace("\\u002F", "/").replace("&amp;", "&");
    LINKS.find_iter(&body).find_map(|m| match parse(m.as_str()) {
        Ok(Pasted::Link(l)) => Some(l),
        _ => None,
    })
}

pub(crate) fn client(st: &AppState, redirects: bool) -> Result<reqwest::Client> {
    let b = reqwest::Client::builder().timeout(Duration::from_secs(30)).user_agent(crate::wiki::UA);
    let b = if redirects { b } else { b.redirect(reqwest::redirect::Policy::none()) };
    Ok(crate::net::with_proxy(b, crate::net::metadata_proxy(&st.cfg).as_deref()).build()?)
}

/// The text of an answer, up to `max` bytes of it.
async fn body_text(mut r: reqwest::Response, max: usize) -> Result<String> {
    let mut out = Vec::new();
    while let Some(chunk) = r.chunk().await.map_err(reqwest::Error::without_url)? {
        if out.len() + chunk.len() > max {
            bail!("the page is larger than a playlist's page is");
        }
        out.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

/// What a pasted text names, share links followed (only to the services' own addresses, a few steps).
pub async fn resolve(st: &AppState, text: &str) -> Result<Link> {
    let mut url = match parse(text)? {
        Pasted::Link(l) => return Ok(l),
        Pasted::Short(u) => u,
    };
    let c = client(st, false)?;
    for _ in 0..5 {
        let r = c.get(&url).send().await.map_err(reqwest::Error::without_url).context("following the share link")?;
        if r.status().is_redirection() {
            let to = r.headers().get("location").and_then(|v| v.to_str().ok()).context("the share link leads nowhere")?;
            let next = reqwest::Url::parse(&url)?.join(to)?.to_string();
            match parse(&next).context("the share link doesn't lead to a playlist or album")? {
                Pasted::Link(l) => return Ok(l),
                Pasted::Short(u) => url = u,
            }
            continue;
        }
        if !r.status().is_success() {
            bail!("the share link answered {}", r.status());
        }
        return in_page(&body_text(r, 2 << 20).await?).context("the share link's page names no playlist or album: open it and copy the full link");
    }
    bail!("the share link goes round in circles")
}

/// JSON from an API. None: it isn't there, or may not be seen (400, 401, 403, 404). Waits and asks again when
/// told to slow down.
pub(crate) async fn json(c: &reqwest::Client, url: &str, bearer: Option<&str>, what: &str) -> Result<Option<Value>> {
    for attempt in 0..4 {
        let mut rq = c.get(url);
        if let Some(b) = bearer {
            rq = rq.bearer_auth(b);
        }
        let r = rq.send().await.map_err(reqwest::Error::without_url).with_context(|| format!("{what} didn't answer"))?;
        let status = r.status().as_u16();
        if status == 429 || status >= 500 {
            if attempt == 3 {
                bail!("{what} answered {status}");
            }
            let wait = r.headers().get("retry-after").and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok()).unwrap_or(2 << attempt);
            tokio::time::sleep(Duration::from_secs(wait.clamp(1, 20))).await;
            continue;
        }
        if matches!(status, 400 | 401 | 403 | 404) {
            return Ok(None);
        }
        if !r.status().is_success() {
            bail!("{what} answered {status}");
        }
        let text = body_text(r, 32 << 20).await?;
        return Ok(Some(serde_json::from_str(&text).with_context(|| format!("{what}'s answer wasn't JSON"))?));
    }
    unreachable!()
}

/// A page's text and whether it was found.
async fn page(c: &reqwest::Client, url: &str, what: &str) -> Result<Option<String>> {
    let r = c.get(url).header("accept-language", "en").send().await.map_err(reqwest::Error::without_url).with_context(|| format!("{what} didn't answer"))?;
    if matches!(r.status().as_u16(), 400 | 401 | 403 | 404 | 410) {
        return Ok(None);
    }
    if !r.status().is_success() {
        bail!("{what} answered {}", r.status());
    }
    Ok(Some(body_text(r, 32 << 20).await?))
}

/// The JSON in a page's `<script id="…">`.
fn script_json(html: &str, id: &str) -> Option<Value> {
    let re = Regex::new(&format!(r#"(?s)<script\b[^>]*\bid=["']?{}["']?[^>]*>(.*?)</script>"#, regex::escape(id))).ok()?;
    serde_json::from_str(re.captures(html)?.get(1)?.as_str().trim()).ok()
}

/// `<meta name|property="…" content="…">`, its text.
fn meta(html: &str, name: &str) -> Option<String> {
    let re = Regex::new(&format!(r#"(?is)<meta\b[^>]*\b(?:name|property)=["']{}["'][^>]*\bcontent="([^"]*)""#, regex::escape(name))).ok()?;
    let v = unescape(re.captures(html)?.get(1)?.as_str());
    Some(v).filter(|v| !v.is_empty())
}

fn unescape(s: &str) -> String {
    s.replace("&amp;", "&").replace("&quot;", "\"").replace("&#39;", "'").replace("&#x27;", "'").replace("&lt;", "<").replace("&gt;", ">").replace('\u{a0}', " ").trim().to_string()
}

/// A description as plain text (Spotify's have links in them), not too long.
fn plain(s: &str) -> String {
    static TAGS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^>]*>").unwrap());
    let t = unescape(&TAGS.replace_all(s, ""));
    t.chars().take(500).collect()
}

/// "PT3M2S", "PT1H2M3.5S" → milliseconds.
pub(crate) fn iso_duration_ms(s: &str) -> i64 {
    static D: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^PT(?:(\d+)H)?(?:(\d+)M)?(?:(\d+(?:\.\d+)?)S)?$").unwrap());
    let Some(c) = D.captures(s.trim()) else { return 0 };
    let n = |i: usize| c.get(i).and_then(|m| m.as_str().parse::<f64>().ok()).unwrap_or(0.0);
    ((n(1) * 3600.0 + n(2) * 60.0 + n(3)) * 1000.0) as i64
}

/// What was read at a link.
#[derive(Debug, Default)]
struct Read {
    title: String,
    /// an album's artist
    artist: String,
    description: String,
    songs: Vec<Song>,
    notes: Vec<String>,
    /// why these aren't all of its songs, if so (`Source::partial`)
    partial: Option<String>,
}

// ───────────── Spotify ─────────────

/// From the embed page's data: the playlist or album and the songs it lists.
fn spotify_entity(next: &Value, kind: Kind) -> Result<Read> {
    let e = &next["props"]["pageProps"]["state"]["data"]["entity"];
    if !e.is_object() {
        bail!("Spotify doesn't show that {} (is it private, or the link mistyped?)", kind.word());
    }
    let text = |k: &str| e[k].as_str().map(unescape).unwrap_or_default();
    let mut out = Read { title: Some(text("name")).filter(|n| !n.is_empty()).unwrap_or_else(|| text("title")), ..Default::default() };
    if kind == Kind::Album {
        out.artist = first_artist(&text("subtitle"));
    }
    let rows = e["trackList"].as_array().cloned().unwrap_or_default();
    for row in &rows {
        if row["entityType"].as_str().is_some_and(|t| t != "track") {
            continue; // an episode in a playlist
        }
        let Some(title) = row["title"].as_str().or(row["name"].as_str()).filter(|t| !t.trim().is_empty()) else { continue };
        let mut s = Song::named(title, &first_artist(row["subtitle"].as_str().unwrap_or("")), if kind == Kind::Album { &out.title } else { "" });
        s.spotify = row["uri"].as_str().and_then(super::spotify_id);
        s.duration_ms = row["duration"].as_i64().unwrap_or(0);
        out.songs.push(s);
    }
    if kind == Kind::Playlist && rows.len() >= 100 {
        out.partial = Some("Spotify's public page shows only a playlist's first 100 songs.".into());
        out.notes.push(
            "Spotify's public page shows a playlist's first 100 songs, and that's what was read. For a longer one, split it there, or bring in Spotify's export of your data instead.".into(),
        );
    }
    Ok(out)
}

/// The first of the artists a page names together ("A, B"), which is who the song is filed under.
fn first_artist(names: &str) -> String {
    names.replace('\u{a0}', " ").split(',').next().unwrap_or("").trim().to_string()
}

/// Through the Spotify account the server is signed in to. None: there's none, or it sees no songs in this one.
async fn spotify_signed_in(st: &AppState, l: &Link) -> Result<Option<Read>> {
    let Some(c) = crate::spotify::client(st).await? else { return Ok(None) };
    let id = &l.id;
    let mut out = Read::default();
    match l.kind {
        Kind::Playlist => {
            let meta = c.get(&format!("/playlists/{id}")).await?;
            out.title = meta["name"].as_str().unwrap_or("").to_string();
            out.description = plain(meta["description"].as_str().unwrap_or(""));
            let items = match c.pages(&format!("/playlists/{id}/items?limit=100")).await {
                Ok(i) => i,
                Err(_) => c.pages(&format!("/playlists/{id}/tracks?limit=100")).await?,
            };
            out.songs = items.iter().filter_map(|i| super::online::sp_song(if i["item"].is_object() { &i["item"] } else { &i["track"] })).collect();
        }
        _ => {
            let meta = c.get(&format!("/albums/{id}")).await?;
            out.title = meta["name"].as_str().unwrap_or("").to_string();
            out.artist = meta["artists"][0]["name"].as_str().unwrap_or("").to_string();
            let items = c.pages(&format!("/albums/{id}/tracks?limit=50")).await?;
            out.songs = items
                .iter()
                .filter_map(super::online::sp_song)
                .map(|mut s| {
                    s.album = out.title.clone();
                    s
                })
                .collect();
        }
    }
    Ok((!out.songs.is_empty()).then_some(out))
}

async fn spotify(st: &AppState, l: &Link, signed_in: bool) -> Result<Read> {
    let mut failed = None;
    if signed_in {
        match spotify_signed_in(st, l).await {
            Ok(Some(r)) => return Ok(r),
            Ok(None) => {}
            Err(e) => failed = Some(format!("{e:#}")),
        }
    }
    let url = format!("{}/embed/{}/{}", st.cfg.spotify_web_url.trim_end_matches('/'), l.kind.word(), l.id);
    let Some(html) = page(&client(st, true)?, &url, "Spotify").await? else {
        bail!("Spotify doesn't show that {} (is it private, or the link mistyped?)", l.kind.word());
    };
    let next = script_json(&html, "__NEXT_DATA__").context("Spotify's page for it couldn't be read (Spotify may have changed its pages: update Conductor)")?;
    let mut out = spotify_entity(&next, l.kind)?;
    if let (Some(e), Some(partial)) = (failed, &mut out.partial) {
        *partial = format!("The server's Spotify sign-in couldn't read it ({e}). {partial}");
    }
    Ok(out)
}

// ───────────── Apple Music ─────────────

/// A song as a page lists it; its Apple id when the page has it.
#[derive(Debug, Default, Clone, PartialEq)]
struct Listed {
    id: String,
    song: Song,
}

fn digits(v: &Value) -> Option<String> {
    v.as_str().map(String::from).or_else(|| v.as_i64().map(|n| n.to_string())).filter(|s| all(s, |c| c.is_ascii_digit()))
}

/// Every song a page's data lists, in its order, wherever in the data they are (Apple moves things about):
/// anything with a title, an artist name and a song's descriptor.
fn apple_walk(v: &Value, out: &mut Vec<Listed>) {
    match v {
        Value::Object(o) => {
            let d = &v["contentDescriptor"];
            let id = digits(&d["identifiers"]["storeAdamID"]).or_else(|| digits(&d["identifiers"]["storeAdamId"]));
            if let (Some(title), Some(artist)) = (o.get("title").and_then(Value::as_str), o.get("artistName").and_then(Value::as_str))
                && d["kind"].as_str().is_none_or(|k| k == "song")
                && (d["kind"] == "song" || id.is_some())
            {
                let album = v["tertiaryLinks"][0]["title"].as_str().or(v["albumName"].as_str()).unwrap_or("");
                let mut song = Song::named(&unescape(title), &unescape(artist), &unescape(album));
                song.duration_ms = v["duration"].as_i64().unwrap_or(0);
                let l = Listed { id: id.unwrap_or_default(), song };
                let seen = out.iter().any(|x| if l.id.is_empty() { x.song.key() == l.song.key() } else { x.id == l.id });
                if !seen {
                    out.push(l);
                }
                return;
            }
            for x in o.values() {
                apple_walk(x, out);
            }
        }
        Value::Array(a) => a.iter().for_each(|x| apple_walk(x, out)),
        _ => {}
    }
}

/// A playlist's public page → its name, description, the songs it lists, and how many it says it has.
fn apple_page(html: &str) -> (String, String, Vec<Listed>, Option<usize>) {
    static LD: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?s)<script\b[^>]*type=["']?application/ld\+json["']?[^>]*>(.*?)</script>"#).unwrap());
    static SONG_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:[?&]i=|/song/(?:[^/?]+/)?)(\d+)").unwrap());
    let mut songs = vec![];
    if let Some(data) = script_json(html, "serialized-server-data") {
        apple_walk(&data, &mut songs);
    }
    let (mut title, mut description, mut total) = (String::new(), String::new(), None);
    for c in LD.captures_iter(html) {
        let Ok(ld) = serde_json::from_str::<Value>(c[1].trim()) else { continue };
        if ld["@type"] != "MusicPlaylist" && ld["@type"] != "MusicAlbum" {
            continue;
        }
        title = ld["name"].as_str().map(unescape).unwrap_or_default();
        description = ld["description"].as_str().map(plain).unwrap_or_default();
        total = ld["numTracks"].as_u64().map(|n| n as usize);
        if songs.is_empty() {
            // the page's own data wasn't there (or has changed): the list made for search engines has the songs too
            for t in ld["track"].as_array().into_iter().flatten() {
                let mut song = Song::named(&t["name"].as_str().map(unescape).unwrap_or_default(), &t["byArtist"]["name"].as_str().map(unescape).unwrap_or_default(), "");
                song.duration_ms = iso_duration_ms(t["duration"].as_str().unwrap_or(""));
                let id = t["url"].as_str().and_then(|u| SONG_ID.captures(u)).map(|m| m[1].to_string()).unwrap_or_default();
                if !song.title.is_empty() || !id.is_empty() {
                    songs.push(Listed { id, song });
                }
            }
        }
    }
    if title.is_empty() {
        title = meta(html, "apple:title")
            .or_else(|| meta(html, "og:title").map(|t| t.trim_end_matches(" on Apple Music").trim_start_matches('\u{200e}').to_string()))
            .unwrap_or_default();
    }
    (title, description, songs, total)
}

/// Songs by their Apple ids, from the iTunes lookup API: id → the song as the catalog names it.
async fn itunes_songs(st: &AppState, c: &reqwest::Client, cc: &str, ids: &[String]) -> HashMap<String, Song> {
    let mut out = HashMap::new();
    let base = st.cfg.itunes_url.trim_end_matches('/');
    for chunk in ids.chunks(100) {
        let url = format!("{base}/lookup?id={}&country={cc}&limit=200", chunk.join(","));
        let Ok(Some(v)) = json(c, &url, None, "The iTunes Store").await else { break };
        for t in v["results"].as_array().into_iter().flatten() {
            if let (Some(id), Some(s)) = (digits(&t["trackId"]), itunes_song(t)) {
                out.insert(id, s);
            }
        }
    }
    out
}

fn itunes_song(t: &Value) -> Option<Song> {
    if t["wrapperType"].as_str().is_some_and(|w| w != "track") || t["kind"].as_str().is_some_and(|k| k != "song") {
        return None;
    }
    let mut s = Song::named(t["trackName"].as_str()?, t["artistName"].as_str().unwrap_or(""), t["collectionName"].as_str().unwrap_or(""));
    s.duration_ms = t["trackTimeMillis"].as_i64().unwrap_or(0);
    Some(s)
}

async fn apple(st: &AppState, l: &Link) -> Result<Read> {
    let (cc, id) = l.id.split_once('/').context("an Apple Music link has a country and an id")?;
    let c = client(st, true)?;
    if l.kind == Kind::Album {
        let url = format!("{}/lookup?id={id}&entity=song&country={cc}&limit=200", st.cfg.itunes_url.trim_end_matches('/'));
        let v = json(&c, &url, None, "The iTunes Store").await?.unwrap_or_default();
        let results = v["results"].as_array().cloned().unwrap_or_default();
        let Some(album) = results.iter().find(|r| r["wrapperType"] == "collection") else {
            bail!("Apple Music doesn't show that album in its {} store (the link's country)", cc.to_uppercase());
        };
        let mut tracks: Vec<&Value> = results.iter().filter(|r| r["wrapperType"] == "track").collect();
        tracks.sort_by_key(|t| (t["discNumber"].as_i64().unwrap_or(1), t["trackNumber"].as_i64().unwrap_or(0)));
        return Ok(Read {
            title: album["collectionName"].as_str().unwrap_or("").to_string(),
            artist: album["artistName"].as_str().unwrap_or("").to_string(),
            songs: tracks.into_iter().filter_map(itunes_song).collect(),
            ..Default::default()
        });
    }
    let path = l.url.split_once("music.apple.com").map(|(_, p)| p).unwrap_or("");
    let url = format!("{}{path}", st.cfg.apple_music_url.trim_end_matches('/'));
    let Some(html) = page(&c, &url, "Apple Music").await? else {
        bail!("Apple Music doesn't show that playlist (is it private, or the link mistyped?)");
    };
    let (title, description, listed, total) = apple_page(&html);
    if listed.is_empty() {
        bail!("Apple Music's page for that playlist lists no songs that could be read (it may be private, or Apple has changed its pages: update Conductor)");
    }
    // the catalog's own names (and the album, and the length) for the songs the page gave ids for
    let ids: Vec<String> = listed.iter().filter(|x| !x.id.is_empty()).map(|x| x.id.clone()).collect();
    let known = itunes_songs(st, &c, cc, &ids).await;
    let mut out = Read { title, description, ..Default::default() };
    for x in listed {
        match known.get(&x.id) {
            Some(s) => out.songs.push(s.clone()),
            None if x.song.usable() && !x.song.artist.is_empty() => out.songs.push(x.song),
            None => {}
        }
    }
    if let Some(n) = total.filter(|n| *n > out.songs.len()) {
        out.partial = Some(format!("Apple Music's page lists only {} of this playlist's {n} songs.", out.songs.len()));
        out.notes.push(format!(
            "Apple Music's page lists {} of this playlist's {n} songs, and that's what was read.",
            out.songs.len()
        ));
    }
    Ok(out)
}

// ───────────── Deezer ─────────────

/// Deezer's API, asked now (the catalog's own client keeps answers for hours, and a playlist may have changed).
async fn deezer_get(st: &AppState, c: &reqwest::Client, path: &str) -> Result<Value> {
    let url = format!("{}/{path}", st.cfg.deezer_url.trim_end_matches('/'));
    for _ in 0..4 {
        let v = json(c, &url, None, "Deezer").await?.unwrap_or_default();
        if v["error"]["code"] == 4 || v["error"]["code"] == 700 {
            tokio::time::sleep(Duration::from_millis(1500)).await; // too many requests, or it's busy: wait a moment
            continue;
        }
        return Ok(v);
    }
    bail!("Deezer keeps saying slow down")
}

async fn deezer(st: &AppState, l: &Link) -> Result<Read> {
    let c = client(st, true)?;
    let (id, word) = (&l.id, l.kind.word());
    let meta = deezer_get(st, &c, &format!("{word}/{id}")).await?;
    if meta["id"].is_null() {
        bail!("Deezer doesn't show that {word} (is it private, or the link mistyped?)");
    }
    let mut out = Read {
        title: meta["title"].as_str().unwrap_or("").to_string(),
        artist: meta["artist"]["name"].as_str().unwrap_or("").to_string(),
        description: plain(meta["description"].as_str().unwrap_or("")),
        ..Default::default()
    };
    for index in (0..10_000).step_by(100) {
        let p = deezer_get(st, &c, &format!("{word}/{id}/tracks?index={index}&limit=100")).await?;
        // (no list isn't the end of the list: a playlist read half would lose the rest here)
        let data = p["data"].as_array().cloned().with_context(|| match p["error"]["message"].as_str() {
            Some(why) => format!("Deezer didn't give the {word}'s songs: {why}"),
            None => format!("Deezer didn't give the {word}'s songs"),
        })?;
        for t in &data {
            let mut s = super::online::dz_song(t);
            if l.kind == Kind::Album {
                s.album = out.title.clone();
                if s.artist.is_empty() {
                    s.artist = out.artist.clone();
                }
            }
            out.songs.push(s);
        }
        if data.len() < 100 || p["next"].is_null() {
            break;
        }
    }
    Ok(out)
}

// ───────────── TIDAL ─────────────

pub(crate) async fn tidal_token(st: &AppState, c: &reqwest::Client) -> Result<String> {
    let (Some(id), Some(secret)) = (&st.cfg.tidal_client_id, &st.cfg.tidal_client_secret) else {
        bail!("{}", Service::Tidal.ready(st).err().unwrap_or("TIDAL isn't set up"));
    };
    let r = c
        .post(&st.cfg.tidal_auth_url)
        .basic_auth(id, Some(secret))
        .form(&[("grant_type", "client_credentials")])
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("TIDAL didn't answer")?;
    if !r.status().is_success() {
        bail!("TIDAL didn't take the API key (tidal_client_id and tidal_client_secret): it answered {}", r.status());
    }
    let v: Value = r.json().await.map_err(reqwest::Error::without_url)?;
    v["access_token"].as_str().map(String::from).context("TIDAL gave no access")
}

pub(crate) fn query(pairs: &[(&str, &str)]) -> String {
    form_urlencoded::Serializer::new(String::new()).extend_pairs(pairs).finish()
}

async fn tidal(st: &AppState, l: &Link) -> Result<Read> {
    let c = client(st, true)?;
    let token = tidal_token(st, &c).await?;
    let base = st.cfg.tidal_api_url.trim_end_matches('/');
    let cc = st.cfg.tidal_country.to_uppercase();
    let (what, id) = (if l.kind == Kind::Album { "albums" } else { "playlists" }, &l.id);
    let gone = || anyhow!("TIDAL doesn't show that {} (is it private, or not in TIDAL's {cc} catalog?)", l.kind.word());
    let include = if l.kind == Kind::Album { "artists" } else { "" };
    let meta = json(&c, &format!("{base}/{what}/{id}?{}", query(&[("countryCode", &cc), ("include", include)])), Some(&token), "TIDAL").await?.ok_or_else(gone)?;
    let a = &meta["data"]["attributes"];
    let mut out = Read {
        title: a["title"].as_str().or(a["name"].as_str()).unwrap_or("").to_string(),
        description: plain(a["description"].as_str().unwrap_or("")),
        artist: meta["included"].as_array().into_iter().flatten().find(|i| i["type"] == "artists").and_then(|i| i["attributes"]["name"].as_str()).unwrap_or("").to_string(),
        ..Default::default()
    };
    // the songs, a page at a time: their order, then each one's title, ISRC and length
    let mut order: Vec<String> = vec![];
    let mut tracks: HashMap<String, Song> = HashMap::new();
    let mut cursor: Option<String> = None;
    for _ in 0..200 {
        let mut q = vec![("countryCode", cc.as_str()), ("include", "items")];
        if let Some(cur) = &cursor {
            q.push(("page[cursor]", cur));
        }
        let p = json(&c, &format!("{base}/{what}/{id}/relationships/items?{}", query(&q)), Some(&token), "TIDAL").await?.ok_or_else(gone)?;
        for i in p["data"].as_array().into_iter().flatten() {
            if i["type"] == "tracks"
                && let Some(tid) = i["id"].as_str()
            {
                order.push(tid.to_string());
            }
        }
        for i in p["included"].as_array().into_iter().flatten() {
            let (Some(tid), true) = (i["id"].as_str(), i["type"] == "tracks") else { continue };
            let a = &i["attributes"];
            let title = match (a["title"].as_str().unwrap_or(""), a["version"].as_str().filter(|v| !v.is_empty())) {
                (t, Some(v)) => format!("{t} ({v})"),
                (t, None) => t.to_string(),
            };
            let mut s = Song::named(&title, "", if l.kind == Kind::Album { &out.title } else { "" });
            s.isrc = a["isrc"].as_str().filter(|x| !x.is_empty()).map(str::to_uppercase);
            s.duration_ms = iso_duration_ms(a["duration"].as_str().unwrap_or(""));
            tracks.insert(tid.to_string(), s);
        }
        cursor = p["links"]["meta"]["nextCursor"].as_str().filter(|x| !x.is_empty()).map(String::from);
        if cursor.is_none() {
            break;
        }
    }
    // who each is by, and its album: twenty songs a call
    let ids: Vec<&String> = order.iter().filter(|t| tracks.contains_key(*t)).collect();
    for chunk in ids.chunks(20) {
        let list = chunk.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(",");
        let url = format!("{base}/tracks?{}", query(&[("countryCode", &cc), ("filter[id]", &list), ("include", "artists,albums")]));
        let Ok(Some(p)) = json(&c, &url, Some(&token), "TIDAL").await else { break };
        let named = |kind: &str, field: &str| -> HashMap<String, String> {
            p["included"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|i| i["type"] == kind)
                .filter_map(|i| Some((i["id"].as_str()?.to_string(), i["attributes"][field].as_str()?.to_string())))
                .collect()
        };
        let (artists, albums) = (named("artists", "name"), named("albums", "title"));
        for t in p["data"].as_array().into_iter().flatten() {
            let Some(s) = t["id"].as_str().and_then(|i| tracks.get_mut(i)) else { continue };
            let first = |rel: &str, names: &HashMap<String, String>| {
                t["relationships"][rel]["data"].as_array().into_iter().flatten().find_map(|r| names.get(r["id"].as_str()?)).cloned()
            };
            if let Some(a) = first("artists", &artists) {
                s.artist = a;
            }
            if s.album.is_empty()
                && let Some(al) = first("albums", &albums)
            {
                s.album = al;
            }
        }
    }
    for s in tracks.values_mut().filter(|s| s.artist.is_empty()) {
        s.artist = out.artist.clone(); // an album's songs, when who they're by wasn't told
    }
    out.songs = order.iter().filter_map(|t| tracks.get(t).cloned()).collect();
    Ok(out)
}

// ───────────── the import ─────────────

/// Read what a pasted link names. `spotify_login`: the server's own Spotify sign-in may be used (it can also see
/// that account's private playlists: only for its owner and admins).
pub async fn read(st: &AppState, text: &str, spotify_login: bool) -> Result<Parsed> {
    let l = resolve(st, text).await?;
    if let Err(why) = l.service.ready(st) {
        bail!("{why}");
    }
    if l.kind == Kind::Profile {
        return super::online::deezer(st, &l.id).await;
    }
    let r = match l.service {
        Service::Spotify => spotify(st, &l, spotify_login).await?,
        Service::Apple => apple(st, &l).await?,
        Service::Deezer => deezer(st, &l).await?,
        Service::Tidal => tidal(st, &l).await?,
    };
    let name = l.service.name();
    if r.songs.iter().all(|s| !s.usable()) {
        bail!("{name} shows no songs in that {}", l.kind.word());
    }
    let mut p = Parsed { notes: r.notes, ..Default::default() };
    p.sources.insert(name.to_string());
    match l.kind {
        Kind::Playlist => p.playlists.push(Playlist {
            name: Some(r.title.trim().to_string()).filter(|t| !t.is_empty()).unwrap_or_else(|| format!("{name} playlist")),
            description: r.description,
            songs: r.songs,
            source: Some(Source { link: l.key(), url: l.url.clone(), service: l.service.id().into(), partial: r.partial }),
        }),
        _ => {
            p.albums.push(Album { title: r.title, artist: r.artist });
            p.album_songs = r.songs;
        }
    }
    p.tidy();
    Ok(p)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn link(text: &str) -> Link {
        match parse(text) {
            Ok(Pasted::Link(l)) => l,
            other => panic!("{text}: {other:?}"),
        }
    }

    fn why(text: &str) -> String {
        parse(text).err().map(|e| e.to_string()).unwrap_or_else(|| panic!("{text} was taken"))
    }

    #[test]
    fn links_as_people_paste_them() {
        let sp = link("https://open.spotify.com/playlist/37i9dQZF1DXcBWIGoYBM5M?si=abc123&pt=x");
        assert_eq!((sp.service, sp.kind, sp.id.as_str()), (Service::Spotify, Kind::Playlist, "37i9dQZF1DXcBWIGoYBM5M"));
        assert_eq!(sp.key(), "spotify:playlist:37i9dQZF1DXcBWIGoYBM5M");
        assert_eq!(sp.url, "https://open.spotify.com/playlist/37i9dQZF1DXcBWIGoYBM5M");
        // the same playlist, however its link is written, has the same key
        for same in [
            "spotify:playlist:37i9dQZF1DXcBWIGoYBM5M",
            "open.spotify.com/intl-de/playlist/37i9dQZF1DXcBWIGoYBM5M",
            "Listen to this: <https://open.spotify.com/user/someone/playlist/37i9dQZF1DXcBWIGoYBM5M> !",
            "https://open.spotify.com/embed/playlist/37i9dQZF1DXcBWIGoYBM5M",
            "  HTTPS://OPEN.SPOTIFY.COM/playlist/37i9dQZF1DXcBWIGoYBM5M\n",
        ] {
            assert_eq!(link(same).key(), sp.key(), "{same}");
        }
        assert_eq!(link("https://open.spotify.com/album/6N9PS4QXF1D0OWPk0Sxtb4").kind, Kind::Album);

        let dz = link("https://www.deezer.com/en/playlist/908622995?utm_source=x");
        assert_eq!((dz.service, dz.key().as_str(), dz.url.as_str()), (Service::Deezer, "deezer:playlist:908622995", "https://www.deezer.com/playlist/908622995"));
        assert_eq!(link("deezer.com/album/302127").key(), "deezer:album:302127");
        assert_eq!(link("https://www.deezer.com/us/profile/42").kind, Kind::Profile);

        let am = link("https://music.apple.com/gb/playlist/todays-hits/pl.f4d106fed2bd41149aaacabb233eb5eb?l=en");
        assert_eq!((am.service, am.id.as_str()), (Service::Apple, "gb/pl.f4d106fed2bd41149aaacabb233eb5eb"));
        assert_eq!(am.url, "https://music.apple.com/gb/playlist/todays-hits/pl.f4d106fed2bd41149aaacabb233eb5eb");
        assert_eq!(link("https://music.apple.com/us/playlist/pl.u-8aAVZAmCoPGGLz").id, "us/pl.u-8aAVZAmCoPGGLz");
        assert_eq!(link("https://music.apple.com/us/album/abbey-road-remastered/1441164426").key(), "apple:album:us/1441164426");
        assert_eq!(link("https://music.apple.com/album/abbey-road/1441164426").id, "us/1441164426", "no country: the US store");

        let td = link("https://tidal.com/browse/playlist/1B418BB8-90A7-4F87-901D-707993838346");
        assert_eq!(td.key(), "tidal:playlist:1b418bb8-90a7-4f87-901d-707993838346");
        assert_eq!(link("https://listen.tidal.com/album/77646168").key(), "tidal:album:77646168");
        assert_eq!(link("https://tidal.com/playlist/1b418bb8-90a7-4f87-901d-707993838346/u").key(), td.key());
    }

    #[test]
    fn share_links_are_followed_and_the_rest_says_why_not() {
        assert_eq!(parse("https://spotify.link/AbCdEf123").unwrap(), Pasted::Short("https://spotify.link/AbCdEf123".into()));
        assert_eq!(parse("https://link.deezer.com/s/30abc?x=1").unwrap(), Pasted::Short("https://link.deezer.com/s/30abc".into()));
        assert!(why("https://open.spotify.com/track/4uLU6hMCjMI75M1A2tKUQC").contains("one song"));
        assert!(why("https://music.apple.com/us/album/abbey-road/1441164426?i=1441164589").contains("one song"));
        assert!(why("https://music.apple.com/library/playlist/p.abc123").contains("your own Apple Music library"));
        assert!(why("https://music.youtube.com/playlist?list=PL123").contains("Takeout"));
        assert!(why("https://example.com/playlist/1").contains("example.com"));
        assert!(why("https://open.spotify.com/playlist/short").contains("22"));
        assert!(why("https://www.deezer.com/playlist/abc").contains("number"));
        assert!(why("my road trip songs").contains("doesn't look like a link"));
        assert!(why("   ").contains("paste"));
        assert!(why("file:///etc/passwd").contains("doesn't look like a link"));
        // where a share link's page (no redirect) names the playlist
        let page = r#"<html><script>window.location = "https:\/\/open.spotify.com\/playlist\/37i9dQZF1DXcBWIGoYBM5M?si=1&amp;x=2"</script></html>"#;
        assert_eq!(in_page(page).unwrap().key(), "spotify:playlist:37i9dQZF1DXcBWIGoYBM5M");
        assert_eq!(in_page("<a href='https://example.com/playlist/1'>x</a>"), None);
    }

    #[test]
    fn a_spotify_embed_page() {
        let row = |title: &str, by: &str, id: &str| json!({ "entityType": "track", "title": title, "subtitle": by, "duration": 213573, "uri": format!("spotify:track:{id}"), "isPlayable": true });
        let next = json!({ "props": { "pageProps": { "state": { "data": { "entity": {
            "type": "playlist", "name": "Road trip", "title": "Road trip", "subtitle": "someone",
            "trackList": [
                row("Never Gonna Give You Up", "Rick Astley", "4uLU6hMCjMI75M1A2tKUQC"),
                row("EARFQUAKE", "Tyler, The Creator,\u{a0}Playboi Carti", "5hVghJ4KaYES3BFUATCYn0"),
                { "entityType": "episode", "title": "A podcast", "subtitle": "Someone", "uri": "spotify:episode:4uLU6hMCjMI75M1A2tKUQC" },
            ],
        } } } } } });
        let html = format!(r#"<html><body><script id="__NEXT_DATA__" type="application/json">{next}</script></body></html>"#);
        let r = spotify_entity(&script_json(&html, "__NEXT_DATA__").unwrap(), Kind::Playlist).unwrap();
        assert_eq!(r.title, "Road trip");
        assert_eq!(r.songs.len(), 2, "the episode isn't a song");
        assert_eq!((r.songs[0].title.as_str(), r.songs[0].artist.as_str(), r.songs[0].duration_ms), ("Never Gonna Give You Up", "Rick Astley", 213573));
        assert_eq!(r.songs[0].spotify.as_deref(), Some("4uLU6hMCjMI75M1A2tKUQC"));
        assert_eq!(r.songs[1].artist, "Tyler", "the first of the artists named together");
        assert!(r.notes.is_empty());
        // an album's songs carry the album; a private playlist's page has no entity
        let album = json!({ "props": { "pageProps": { "state": { "data": { "entity": { "name": "Whenever You Need Somebody", "subtitle": "Rick Astley", "trackList": [row("Together Forever", "Rick Astley", "4uLU6hMCjMI75M1A2tKUQC")] } } } } } });
        let r = spotify_entity(&album, Kind::Album).unwrap();
        assert_eq!((r.artist.as_str(), r.songs[0].album.as_str()), ("Rick Astley", "Whenever You Need Somebody"));
        let private = json!({ "props": { "pageProps": { "status": 404 } } });
        assert!(spotify_entity(&private, Kind::Playlist).unwrap_err().to_string().contains("private"));
        // a hundred songs: said to be the first hundred
        let many: Vec<Value> = (0..100).map(|i| row(&format!("Song {i}"), "Someone", "4uLU6hMCjMI75M1A2tKUQC")).collect();
        let long = json!({ "props": { "pageProps": { "state": { "data": { "entity": { "name": "Long", "trackList": many } } } } } });
        assert_eq!(spotify_entity(&long, Kind::Playlist).unwrap().notes.len(), 1);
    }

    #[test]
    fn an_apple_music_page() {
        let lockup = |id: &str, title: &str, by: &str| json!({
            "id": format!("track-lockup - {id}"), "title": title, "artistName": by, "duration": 200000,
            "tertiaryLinks": [{ "title": "An Album" }],
            "contentDescriptor": { "kind": "song", "identifiers": { "storeAdamID": id }, "url": format!("https://music.apple.com/us/song/x/{id}") },
        });
        let data = json!([{ "intent": {}, "data": { "sections": [
            { "itemKind": "containerDetailHeaderLockup", "items": [{ "title": "Today's Hits", "artistName": "", "contentDescriptor": { "kind": "playlist", "identifiers": { "storeAdamID": "pl.x" } } }] },
            { "itemKind": "trackLockup", "items": [lockup("111", "One &amp; Only", "Alpha"), lockup("222", "Two", "Beta"), lockup("111", "One &amp; Only", "Alpha")] },
        ] } }]);
        let ld = json!({ "@context": "http://schema.org", "@type": "MusicPlaylist", "name": "Today’s Hits", "description": "The <b>hits</b>.", "numTracks": 50,
            "track": [{ "@type": "MusicRecording", "name": "One", "url": "https://music.apple.com/us/song/one/111", "duration": "PT3M20S" }] });
        let html = format!(
            r#"<html><head><meta name="apple:title" content="Today&#39;s Hits"><script id=schema:music-playlist type="application/ld+json">{ld}</script></head>
               <body><script type="application/json" id="serialized-server-data">{data}</script></body></html>"#
        );
        let (title, description, songs, total) = apple_page(&html);
        assert_eq!((title.as_str(), description.as_str(), total), ("Today’s Hits", "The hits.", Some(50)));
        assert_eq!(songs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["111", "222"], "the header isn't a song, and a song listed twice counts once");
        assert_eq!((songs[0].song.title.as_str(), songs[0].song.artist.as_str(), songs[0].song.album.as_str()), ("One & Only", "Alpha", "An Album"));
        // without the page's own data, the list for search engines gives the ids (the names come from the lookup)
        let bare = format!(r#"<script type="application/ld+json">{ld}</script>"#);
        let (_, _, songs, _) = apple_page(&bare);
        assert_eq!((songs.len(), songs[0].id.as_str(), songs[0].song.duration_ms), (1, "111", 200_000));
        // nothing readable: no songs, and the name from the page's title
        let (title, _, songs, _) = apple_page(r#"<meta property="og:title" content="Chill Mix on Apple Music">"#);
        assert_eq!((title.as_str(), songs.len()), ("Chill Mix", 0));
    }

    #[test]
    fn durations_and_descriptions() {
        assert_eq!(iso_duration_ms("PT2M58S"), 178_000);
        assert_eq!(iso_duration_ms("PT1H2M3.5S"), 3_723_500);
        assert_eq!(iso_duration_ms("PT45S"), 45_000);
        assert_eq!(iso_duration_ms("soon"), 0);
        assert_eq!(plain(r#"Songs by <a href="spotify:artist:1">Someone</a> &amp; friends"#), "Songs by Someone & friends");
        assert_eq!(plain(&"x".repeat(900)).len(), 500);
    }
}
