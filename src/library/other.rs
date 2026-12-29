//! Kinds of files the tag library doesn't know: WMA (ASF) and DSF. What they say about a song and its sound.

use std::io::{Read, Seek, SeekFrom};

use lofty::{
    prelude::ItemKey,
    tag::{ItemValue, Tag, TagItem, TagType},
};

#[derive(Default)]
pub(super) struct Sound {
    pub duration_ms: i64,
    pub bitrate: i64,
    pub sample_rate: i64,
    pub bit_depth: Option<i64>,
    pub channels: i64,
}

/// More than this isn't a header (it can hold a picture).
const MOST: u64 = 32 << 20;

/// Whether a file is one of these kinds (it's left at its start).
pub(super) fn is(f: &mut (impl Read + Seek)) -> bool {
    let start = take(f, 16).unwrap_or_default();
    f.seek(SeekFrom::Start(0)).is_ok() && (start == ASF || start.starts_with(b"DSD "))
}

/// The song's sound and tags, when it's one of these kinds.
pub(super) fn read(f: &mut (impl Read + Seek)) -> Option<(Sound, Option<Tag>)> {
    let start = take(f, 16)?;
    if start == ASF {
        wma(f)
    } else if start.starts_with(b"DSD ") {
        dsf(f)
    } else {
        None
    }
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}
fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}
fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(at..at + 8)?.try_into().ok()?))
}

/// The next `n` bytes, as many as there are.
fn take(f: &mut impl Read, n: u64) -> Option<Vec<u8>> {
    let mut b = vec![];
    f.take(n.min(MOST)).read_to_end(&mut b).ok()?;
    Some(b)
}

// ───────────── WMA ─────────────

const ASF: [u8; 16] = [0x30, 0x26, 0xb2, 0x75, 0x8e, 0x66, 0xcf, 0x11, 0xa6, 0xd9, 0x00, 0xaa, 0x00, 0x62, 0xce, 0x6c];
const FILE: [u8; 16] = [0xa1, 0xdc, 0xab, 0x8c, 0x47, 0xa9, 0xcf, 0x11, 0x8e, 0xe4, 0x00, 0xc0, 0x0c, 0x20, 0x53, 0x65];
const STREAM: [u8; 16] = [0x91, 0x07, 0xdc, 0xb7, 0xb7, 0xa9, 0xcf, 0x11, 0x8e, 0xe6, 0x00, 0xc0, 0x0c, 0x20, 0x53, 0x65];
const AUDIO: [u8; 16] = [0x40, 0x9e, 0x69, 0xf8, 0x4d, 0x5b, 0xcf, 0x11, 0xa8, 0xfd, 0x00, 0x80, 0x5f, 0x5c, 0x44, 0x2b];
const ABOUT: [u8; 16] = [0x33, 0x26, 0xb2, 0x75, 0x8e, 0x66, 0xcf, 0x11, 0xa6, 0xd9, 0x00, 0xaa, 0x00, 0x62, 0xce, 0x6c];
const MORE: [u8; 16] = [0x40, 0xa4, 0xd0, 0xd2, 0x07, 0xe3, 0xd2, 0x11, 0x97, 0xf0, 0x00, 0xa0, 0xc9, 0x5e, 0xa8, 0x50];

const NAMES: &[(&str, ItemKey)] = &[
    ("Author", ItemKey::TrackArtist),
    ("WM/AlbumTitle", ItemKey::AlbumTitle),
    ("WM/AlbumArtist", ItemKey::AlbumArtist),
    ("WM/TrackNumber", ItemKey::TrackNumber),
    ("WM/PartOfSet", ItemKey::DiscNumber),
    ("WM/Year", ItemKey::RecordingDate),
    ("WM/Genre", ItemKey::Genre),
    ("WM/ISRC", ItemKey::Isrc),
    ("WM/Lyrics", ItemKey::Lyrics),
    ("WM/IsCompilation", ItemKey::FlagCompilation),
    ("MusicBrainz/Track Id", ItemKey::MusicBrainzRecordingId),
    ("MusicBrainz/Album Id", ItemKey::MusicBrainzReleaseId),
    ("MusicBrainz/Artist Id", ItemKey::MusicBrainzArtistId),
    ("MusicBrainz/Album Artist Id", ItemKey::MusicBrainzReleaseArtistId),
    ("replaygain_track_gain", ItemKey::ReplayGainTrackGain),
    ("replaygain_track_peak", ItemKey::ReplayGainTrackPeak),
    ("replaygain_album_gain", ItemKey::ReplayGainAlbumGain),
    ("replaygain_album_peak", ItemKey::ReplayGainAlbumPeak),
];

/// UTF-16 text, up to the zero that ends it.
fn wide(b: &[u8]) -> String {
    let units: Vec<u16> = b.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).take_while(|c| *c != 0).collect();
    String::from_utf16_lossy(&units)
}

/// The header: a list of parts, each with what it is (16 bytes) and its size (8, these included).
fn wma(f: &mut (impl Read + Seek)) -> Option<(Sound, Option<Tag>)> {
    let head = take(f, 14)?;
    let mut left = u64_at(&head, 0)?.checked_sub(30)?;
    let mut sound = Sound::default();
    let mut tag = Tag::new(TagType::VorbisComments); // (for its names; nothing is written)
    let mut say = |key: ItemKey, text: String| {
        if !text.trim().is_empty() {
            // (one more: a song can have several artists and genres)
            tag.push_unchecked(TagItem::new(key, ItemValue::Text(text)));
        }
    };
    while left >= 24 {
        let Some(part) = take(f, 24).filter(|p| p.len() == 24) else { break };
        let Some(size) = u64_at(&part, 16)?.checked_sub(24).filter(|s| *s <= left - 24) else { break };
        left -= 24 + size;
        let kind = &part[..16];
        if ![FILE, STREAM, ABOUT, MORE].iter().any(|k| k == kind) || size > MOST {
            f.seek(SeekFrom::Current(size as i64)).ok()?;
            continue;
        }
        let b = take(f, size)?;
        if kind == FILE {
            // (its length in 100 ns, with the silence players wait before it in ms)
            let (length, wait) = (u64_at(&b, 40).unwrap_or(0) / 10_000, u64_at(&b, 56).unwrap_or(0));
            sound.duration_ms = length.saturating_sub(wait).min(i64::MAX as u64) as i64;
        } else if kind == STREAM && b.starts_with(&AUDIO) && sound.channels == 0 {
            let codec = u16_at(&b, 54).unwrap_or(0);
            sound.channels = u16_at(&b, 56).unwrap_or(0) as i64;
            sound.sample_rate = u32_at(&b, 58).unwrap_or(0) as i64;
            sound.bitrate = u32_at(&b, 62).unwrap_or(0) as i64 * 8 / 1000;
            // (0x163: WMA Lossless; the others have none)
            sound.bit_depth = u16_at(&b, 68).filter(|n| codec == 0x163 && *n > 0).map(i64::from);
        } else if kind == ABOUT {
            let mut at = 10;
            for (i, key) in [ItemKey::TrackTitle, ItemKey::TrackArtist].into_iter().enumerate() {
                let n = u16_at(&b, i * 2).unwrap_or(0) as usize;
                if let Some(t) = b.get(at..at + n) {
                    say(key, wide(t));
                }
                at += n;
            }
        } else if kind == MORE {
            let mut at = 2;
            for _ in 0..u16_at(&b, 0).unwrap_or(0) {
                let Some(n) = u16_at(&b, at) else { break };
                let name = b.get(at + 2..at + 2 + n as usize).map(wide).unwrap_or_default();
                at += 2 + n as usize;
                let (Some(how), Some(n)) = (u16_at(&b, at), u16_at(&b, at + 2)) else { break };
                let Some(v) = b.get(at + 4..at + 4 + n as usize) else { break };
                at += 4 + n as usize;
                let Some((_, key)) = NAMES.iter().find(|x| x.0.eq_ignore_ascii_case(&name)) else { continue };
                match how {
                    0 => say(key.clone(), wide(v)),
                    // (a number, in 2, 4 or 8 bytes)
                    2..=5 => say(key.clone(), v.iter().take(8).rev().fold(0u64, |n, x| n << 8 | *x as u64).to_string()),
                    _ => {}
                }
            }
        }
    }
    Some((sound, Some(tag)))
}

// ───────────── DSF ─────────────

/// What the sound is like is at the start, an ID3 tag at the end.
fn dsf(f: &mut (impl Read + Seek)) -> Option<(Sound, Option<Tag>)> {
    f.seek(SeekFrom::Start(20)).ok()?;
    let b = take(f, 60)?;
    let (tags_at, fmt) = (u64_at(&b, 0)?, b.get(8..)?);
    if !fmt.starts_with(b"fmt ") {
        return None;
    }
    let (channels, rate, samples) = (u32_at(fmt, 24)? as i64, u32_at(fmt, 28)? as i64, u64_at(fmt, 36)?);
    let sound = Sound {
        duration_ms: (samples as u128 * 1000 / rate.max(1) as u128).min(i64::MAX as u128) as i64,
        bitrate: rate * channels / 1000,
        sample_rate: rate,
        bit_depth: Some(1),
        channels,
    };
    let tag = (tags_at > 0).then(|| id3(f, tags_at)).flatten();
    Some((sound, tag))
}

fn id3(f: &mut (impl Read + Seek), at: u64) -> Option<Tag> {
    use lofty::{config::ParseOptions, file::FileType, file::TaggedFileExt as _, probe::Probe};
    f.seek(SeekFrom::Start(at)).ok()?;
    let b = take(f, MOST)?;
    if !b.starts_with(b"ID3") {
        return None;
    }
    // (read as an MP3 with nothing but its tag)
    let opts = ParseOptions::new().read_properties(false).read_cover_art(false);
    let read = Probe::with_file_type(std::io::Cursor::new(b), FileType::Mpeg).options(opts).read().ok()?;
    read.primary_tag().cloned()
}
