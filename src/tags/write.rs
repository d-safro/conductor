//! Tags written into a file without risking its sound. The tag library works on the file itself, and it has ruined
//! some: in an M4A whose sound comes after its header, a longer header moves the sound, and not every place that
//! points at it was corrected. So the tags go into a copy beside the file, the sound in it is compared with the
//! file's, and only when it's the same does the copy take the file's place.

use std::{
    fs::File,
    io::{BufReader, Read, Seek, SeekFrom, Write},
    path::Path,
};

use anyhow::{Context, Result, anyhow, bail};
use lofty::{
    config::WriteOptions,
    file::FileType,
    id3::v2::Id3v2Tag,
    prelude::*,
    tag::{ItemValue, Tag, TagItem, TagType},
};
use tracing::warn;

/// Write `tag` into the file at `path`. When its sound wouldn't be the same afterwards, or that can't be told, the
/// file is left as it was and this fails.
pub(crate) fn save(tag: &Tag, path: &Path) -> Result<()> {
    // (a link stays a link: what it leads to is changed)
    let path = &std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    // a file that may not be written isn't replaced either
    let old = std::fs::OpenOptions::new().read(true).write(true).open(path)?;
    let ext = path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    let tmp = path.with_file_name(format!(".conductor-tags-{}{ext}", &crate::db::random_id()[..12]));
    let same_owner = tagged_copy(tag, path, &old, &tmp).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })?;
    put_back(path, &old, &tmp, same_owner)
}

/// An ID3 tag with all there is in `tag`. The tag library's own way from one to the other loses some: of several
/// lyricists or comments only the last is kept, the producer and MusicBrainz's number of the recording are left out.
/// Its ID3 tag takes those, and what's there several times is given as one text (with ID3's own separator), so that
/// all of it stays, in its order: the first artist is who a song is by. (Comments and lyrics may be several: each
/// has its language. The people behind a song are a list of their own.)
fn as_id3(tag: &Tag) -> Id3v2Tag {
    use ItemKey as K;
    let mut all: Vec<(&ItemKey, Vec<&str>)> = vec![];
    for i in tag.items() {
        let ItemValue::Text(text) = i.value() else { continue };
        match all.iter_mut().find(|(key, _)| *key == i.key()) {
            Some((_, texts)) => texts.push(text),
            None => all.push((i.key(), vec![text])),
        }
    }
    let apart = [K::Comment, K::Lyrics, K::Producer, K::Arranger, K::Engineer, K::MixDj, K::MixEngineer];
    all.retain(|(key, texts)| texts.len() > 1 && !apart.contains(key));
    let mut one = tag.clone();
    for (key, texts) in all {
        one.retain(|i| i.key() != key || i.value().text().is_none());
        // (unchecked: a name the tag library doesn't know stays too)
        one.push_unchecked(TagItem::new(key.clone(), ItemValue::Text(texts.join("\0"))));
    }
    one.into()
}

/// A copy of the file with these tags, its sound checked. True when it has the file's owner and is the only one
/// (then it can simply take its place).
fn tagged_copy(tag: &Tag, path: &Path, mut old: &File, tmp: &Path) -> Result<bool> {
    let kind = lofty::probe::Probe::open(path)?.guess_file_type()?.file_type().ok_or_else(|| anyhow!("an unknown kind of file"))?;
    let heard = sound(path, kind).map_err(|e| anyhow!("its sound couldn't be checked: {e:#}"))?;
    let mut new = std::fs::OpenOptions::new().read(true).write(true).create_new(true).open(tmp).context("a copy couldn't be made beside it")?;
    std::io::copy(&mut old, &mut new)?;
    if tag.tag_type() == TagType::Id3v2 {
        as_id3(tag).save_to_path(tmp, WriteOptions::default())?;
    } else {
        tag.save_to_path(tmp, WriteOptions::default())?;
    }
    if sound(tmp, kind).ok() != Some(heard) {
        bail!("writing to it would have harmed its sound");
    }
    let md = old.metadata()?;
    #[cfg(unix)]
    let same_owner = {
        use std::os::unix::fs::{MetadataExt as _, fchown};
        let mine = new.metadata()?;
        md.nlink() == 1
            && ((mine.uid(), mine.gid()) == (md.uid(), md.gid()) || fchown(&new, Some(md.uid()), Some(md.gid())).is_ok())
    };
    #[cfg(not(unix))]
    let same_owner = true;
    let _ = new.set_permissions(md.permissions()); // (some drives have none to set)
    new.sync_all()?;
    Ok(same_owner)
}

/// The checked copy takes the file's place. Where that would change whose file it is, or part it from another name
/// it has (a hard link), or it can't be done, what's in it is written into the file instead; the copy goes last, so
/// the song is whole in one of them at any time.
fn put_back(path: &Path, mut old: &File, tmp: &Path, same_owner: bool) -> Result<()> {
    if same_owner && std::fs::rename(tmp, path).is_ok() {
        return Ok(());
    }
    let mut into = || -> std::io::Result<()> {
        old.rewind()?;
        let n = std::io::copy(&mut File::open(tmp)?, &mut old)?;
        old.set_len(n)?;
        old.sync_all()
    };
    if let Err(e) = into() {
        warn!(file = %path.display(), "a song's tags were only written in part ({e}): its checked copy takes its place");
        std::fs::rename(tmp, path).map_err(|_| anyhow!("{e}; the whole song is in {}", tmp.display()))?;
        return Ok(());
    }
    let _ = std::fs::remove_file(tmp);
    Ok(())
}

// ───────────── what a file's sound is ─────────────

/// A sum of the sound in a file and of what's needed to play it, without its tags: the same before and after only
/// the tags changed. Nothing is decoded, the file is read once.
fn sound(path: &Path, kind: FileType) -> Result<[u8; 16]> {
    let mut f = BufReader::with_capacity(1 << 16, File::open(path)?);
    let len = f.get_ref().metadata()?.len();
    let mut sum = Sum(md5::Context::new());
    match kind {
        FileType::Mp4 => mp4(&mut f, len, &mut sum)?,
        FileType::Opus | FileType::Vorbis | FileType::Speex => ogg(&mut f, len, &mut sum)?,
        FileType::Wav | FileType::Aiff => chunks(&mut f, len, kind == FileType::Aiff, &mut sum)?,
        FileType::Flac => {
            let (start, end) = between_tags(&mut f, len)?;
            let first = flac_sound(&mut f, start, &mut sum)?;
            sum.range(&mut f, first, end)?;
        }
        FileType::Mpeg | FileType::Aac | FileType::Ape | FileType::Mpc | FileType::WavPack => {
            let (start, end) = between_tags(&mut f, len)?;
            sum.range(&mut f, start, end)?;
        }
        _ => bail!("an unknown kind of file"),
    }
    Ok(sum.0.compute().0)
}

type In = BufReader<File>;

struct Sum(md5::Context);

impl Sum {
    fn number(&mut self, n: u64) {
        self.0.consume(n.to_be_bytes());
    }
    /// What the file has from `start` up to `end`.
    fn range(&mut self, f: &mut In, start: u64, end: u64) -> Result<()> {
        f.seek(SeekFrom::Start(start))?;
        let n = std::io::copy(&mut f.take(end.saturating_sub(start)), self)?;
        self.number(n);
        Ok(())
    }
}

impl Write for Sum {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.consume(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn bytes<const N: usize>(f: &mut In, at: u64) -> Result<[u8; N]> {
    let mut b = [0; N];
    f.seek(SeekFrom::Start(at))?;
    f.read_exact(&mut b)?;
    Ok(b)
}

fn be32(b: &[u8]) -> u64 {
    b[..4].iter().fold(0, |n, x| n << 8 | *x as u64)
}

fn be64(b: &[u8]) -> u64 {
    be32(b) << 32 | be32(&b[4..])
}

/// Where the sound starts and ends in a file with its tags before it (ID3v2, APE) and after it (APE, Lyrics3, ID3v1).
fn between_tags(f: &mut In, len: u64) -> Result<(u64, u64)> {
    let ape = |b: &[u8]| u32::from_le_bytes([b[12], b[13], b[14], b[15]]) as u64;
    let (mut start, mut end) = (0, len);
    while start + 32 <= end {
        let b: [u8; 32] = bytes(f, start)?;
        let size = if b.starts_with(b"ID3") {
            let size = b[6..10].iter().fold(0u64, |n, x| n << 7 | (*x & 0x7f) as u64);
            10 + size + if b[5] & 0x10 != 0 { 10 } else { 0 }
        } else if b.starts_with(b"APETAGEX") {
            32 + ape(&b)
        } else {
            break;
        };
        start = (start + size).min(end);
    }
    loop {
        let has = end - start;
        if has >= 128 && bytes::<3>(f, end - 128)? == *b"TAG" {
            end -= 128;
        } else if has >= 32 && bytes::<8>(f, end - 32)? == *b"APETAGEX" {
            let b: [u8; 32] = bytes(f, end - 32)?;
            let size = ape(&b) + if b[23] & 0x80 != 0 { 32 } else { 0 };
            if size < 32 || size > has {
                break;
            }
            end -= size;
        } else if has >= 15 && bytes::<9>(f, end - 9)? == *b"LYRICS200" {
            let b: [u8; 6] = bytes(f, end - 15)?;
            let size = std::str::from_utf8(&b)?.parse::<u64>()? + 15;
            if size > has {
                break;
            }
            end -= size;
        } else {
            break;
        }
    }
    Ok((start, end))
}

/// A FLAC's first block (what the sound is like), and where its sound starts, after all of the blocks.
fn flac_sound(f: &mut In, start: u64, sum: &mut Sum) -> Result<u64> {
    if bytes::<4>(f, start)? != *b"fLaC" {
        bail!("not a FLAC file");
    }
    let mut at = start + 4;
    loop {
        let b: [u8; 4] = bytes(f, at)?;
        let end = at + 4 + (be32(&b) & 0xff_ffff);
        if b[0] & 0x7f == 0 {
            sum.range(f, at + 4, end)?;
        }
        at = end;
        if b[0] & 0x80 != 0 {
            return Ok(at);
        }
    }
}

/// A WAV's or AIFF's sound and what it's like, whichever chunks are around them.
fn chunks(f: &mut In, len: u64, big: bool, sum: &mut Sum) -> Result<()> {
    let mut at = 12;
    while at + 8 <= len {
        let b: [u8; 8] = bytes(f, at)?;
        let size = if big { be32(&b[4..]) } else { u32::from_le_bytes([b[4], b[5], b[6], b[7]]) as u64 };
        let end = (at + 8 + size).min(len);
        if matches!(&b[..4], b"fmt " | b"fact" | b"data" | b"COMM" | b"FVER" | b"SSND") {
            sum.0.consume(&b[..4]);
            sum.range(f, at + 8, end)?;
        }
        at = end + size % 2;
    }
    Ok(())
}

/// An Ogg's packets, whichever pages they're on, but for the second of each stream (its tags).
fn ogg(f: &mut In, len: u64, sum: &mut Sum) -> Result<()> {
    let mut streams = std::collections::HashMap::<[u8; 4], u64>::new();
    let mut at = 0;
    'pages: while at + 27 <= len {
        // (read on from where the page before ended)
        let mut h = [0; 27];
        f.read_exact(&mut h)?;
        if &h[..4] != b"OggS" {
            break;
        }
        let mut parts = vec![0; h[26] as usize];
        f.read_exact(&mut parts)?;
        let packet = streams.entry([h[14], h[15], h[16], h[17]]).or_default();
        at += 27 + parts.len() as u64;
        for n in parts {
            if *packet != 1 {
                let got = std::io::copy(&mut f.take(n as u64), sum)?;
                if got < n as u64 {
                    break 'pages;
                }
            } else {
                f.seek_relative(n as i64)?;
            }
            at += n as u64;
            if n < 255 {
                *packet += 1;
                sum.number(*packet);
            }
        }
    }
    sum.range(f, at, len)
}

/// A box in an MP4: its name, where it starts, where what's in it starts, and where it ends.
type Mp4Box = ([u8; 4], u64, u64, u64);

/// An MP4's boxes from `at` up to `end`. What comes after them that isn't a box is given as one without a name.
fn boxes(f: &mut In, mut at: u64, end: u64) -> Result<Vec<Mp4Box>> {
    let mut out = vec![];
    while at < end {
        let whole = |f: &mut In| -> Result<Option<Mp4Box>> {
            if at + 8 > end {
                return Ok(None);
            }
            let b: [u8; 8] = bytes(f, at)?;
            let (size, inside) = match be32(&b) {
                0 => (end - at, at + 8),
                1 if at + 16 <= end => (be64(&bytes::<8>(f, at + 8)?), at + 16),
                n => (n, at + 8),
            };
            let fits = size >= inside - at && size <= end - at;
            Ok(fits.then_some(([b[4], b[5], b[6], b[7]], at, inside, at + size)))
        };
        let b = whole(f)?.unwrap_or((*b"\0\0\0\0", at, at, end));
        at = b.3;
        out.push(b);
    }
    Ok(out)
}

/// An MP4's sound, and that everything in its header that says where the sound is leads to the same sound: the
/// places are counted from the start of the box they're in, so they may move together.
fn mp4(f: &mut In, len: u64, sum: &mut Sum) -> Result<()> {
    let top = boxes(f, 0, len)?;
    let parts: Vec<(u64, u64)> = top.iter().filter(|b| matches!(&b.0, b"mdat" | b"moof")).map(|b| (b.1, b.3)).collect();
    if !top.iter().any(|b| &b.0 == b"moov") || !top.iter().any(|b| &b.0 == b"mdat") {
        bail!("not a whole MP4 file");
    }
    for (name, start, inside, end) in top {
        match &name {
            b"mdat" => {
                sum.0.consume(name);
                sum.range(f, inside, end)?;
            }
            b"moov" => header(f, (inside, end), &parts, sum)?,
            b"moof" => {
                // (a fragment's places can be counted from its own start, with the sound after it)
                sum.number(parts.iter().find(|p| p.0 > start).map_or(0, |p| p.0 - start));
                header(f, (inside, end), &parts, sum)?;
            }
            _ => {}
        }
    }
    Ok(())
}

fn header(f: &mut In, (at, end): (u64, u64), parts: &[(u64, u64)], sum: &mut Sum) -> Result<()> {
    fn place(at: u64, parts: &[(u64, u64)], sum: &mut Sum) {
        let i = parts.iter().position(|p| p.0 <= at && at < p.1);
        sum.number(i.map_or(u64::MAX, |i| i as u64));
        sum.number(i.map_or(0, |i| at - parts[i].0));
    }
    for (name, _, inside, end) in boxes(f, at, end)? {
        match &name {
            // the tags, and room for them
            b"udta" | b"meta" | b"free" | b"skip" => continue,
            _ => sum.0.consume(name),
        };
        match &name {
            b"trak" | b"mdia" | b"minf" | b"stbl" | b"traf" => header(f, (inside, end), parts, sum)?,
            // where each piece of the sound is, in 4 or 8 bytes
            b"stco" | b"co64" => {
                let n = if &name == b"stco" { 4 } else { 8 };
                sum.range(f, inside, inside + 8)?;
                for _ in 0..(end - inside).saturating_sub(8) / n as u64 {
                    let mut b = [0; 8];
                    f.read_exact(&mut b[8 - n..])?;
                    place(be64(&b), parts, sum);
                }
            }
            // where a fragment's sound is counted from
            b"tfhd" if bytes::<4>(f, inside)?[3] & 1 != 0 => {
                sum.range(f, inside, inside + 8)?;
                place(be64(&bytes::<8>(f, inside + 8)?), parts, sum);
                sum.range(f, inside + 16, end)?;
            }
            _ => sum.range(f, inside, end)?,
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_changed_byte_of_the_sound_is_noticed() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["a.m4a", "a.mp3", "a.flac", "a.ogg", "a.opus", "a.wav", "a.aiff", "a.wv"] {
            let p = dir.path().join(name);
            let mut c = std::process::Command::new("ffmpeg");
            c.args(["-v", "error", "-f", "lavfi", "-i", "sine=duration=5", "-metadata", "title=T"]);
            if name == "a.ogg" {
                c.args(["-c:a", "libvorbis"]);
            }
            if !c.arg(&p).status().is_ok_and(|s| s.success()) {
                return; // no ffmpeg here
            }
            let kind = lofty::probe::Probe::open(&p).unwrap().guess_file_type().unwrap().file_type().unwrap();
            let was = sound(&p, kind).unwrap();
            assert_eq!(sound(&p, kind).unwrap(), was, "{name}");
            let mut b = std::fs::read(&p).unwrap();
            let middle = b.len() / 2;
            b[middle] ^= 1;
            std::fs::write(&p, &b).unwrap();
            assert_ne!(sound(&p, kind).ok(), Some(was), "{name}");
        }
    }

    /// (what the tag library's own way of writing left out of an MP3 whose title was changed)
    #[test]
    fn everyone_behind_a_song_and_every_comment_stay_in_an_id3_tag() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["a.mp3", "a.aiff", "a.wav"] {
            let p = dir.path().join(name);
            let made = std::process::Command::new("ffmpeg").args(["-v", "error", "-f", "lavfi", "-i", "sine=duration=2"]).arg(&p).status();
            if !made.is_ok_and(|s| s.success()) {
                return; // no ffmpeg here
            }
            let mut tag = Tag::new(TagType::Id3v2);
            for (key, text) in [
                (ItemKey::TrackTitle, "Old"),
                (ItemKey::TrackArtist, "Zed\0Ann"),
                (ItemKey::Lyricist, "Zed\0Ann"),
                (ItemKey::Publisher, "Zed\0Ann"),
                (ItemKey::Unknown("Dancers".into()), "Zed\0Ann"),
                (ItemKey::Producer, "Zed"),
                (ItemKey::Producer, "Ann"),
                (ItemKey::MixEngineer, "Bob"),
                (ItemKey::MusicBrainzRecordingId, "31f1aa2e"),
                (ItemKey::RecordingDate, "1994-05-12"),
                (ItemKey::TrackNumber, "3"),
                (ItemKey::TrackTotal, "12"),
            ] {
                tag.push_unchecked(TagItem::new(key, ItemValue::Text(text.into())));
            }
            for (key, about, text) in [(ItemKey::Comment, "", "Nice"), (ItemKey::Comment, "iTunNORM", "0001"), (ItemKey::Lyrics, "", "La la")] {
                let mut item = TagItem::new(key, ItemValue::Text(text.into()));
                item.set_lang(*b"eng");
                item.set_description(about.into());
                tag.push(item);
            }
            Id3v2Tag::from(tag).save_to_path(&p, WriteOptions::default()).unwrap();
            let read = || lofty::read_from_path(&p).unwrap().primary_tag().unwrap().clone();
            let all = |t: &Tag| {
                let mut v: Vec<String> = t.items().map(|i| format!("{:?} {:?} {} {:?}", i.key(), i.lang(), i.description(), i.value())).collect();
                v.sort();
                v
            };
            let mut new = read();
            assert_eq!(new.item_count(), 19, "{name}: {:?}", all(&new));
            new.set_title("New".into());
            save(&new, &p).unwrap();
            assert_eq!(all(&read()), all(&new), "{name}");
            for key in [ItemKey::TrackArtist, ItemKey::Lyricist, ItemKey::Unknown("Dancers".into())] {
                assert_eq!(read().get_strings(&key).collect::<Vec<_>>(), ["Zed", "Ann"], "{name}: {key:?}");
            }
        }
    }
}
