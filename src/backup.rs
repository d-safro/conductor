//! Backups: everything Conductor needs to come back, in one zip.
//!
//!   conductor backup [FILE]           a backup now (default: conductor-backup-<date>.zip here)
//!   conductor restore FILE [--force]  put one back (with --force, what's there is moved aside first, never deleted)
//!
//! Conductor also makes one by itself once a day in `<data>/backups` (or `backup_dir`), keeping the newest
//! `backup_keep` (7; 0: none).
//!
//! In the zip: `conductor.db` (a consistent copy, made while the server runs), `secret.key` (without it the saved
//! passwords can't be read), `config.toml` and `secrets.toml`, the playlist pictures and people's pictures, and `backup.json` (what's in
//! it, from which version). The zip holds secrets, so it's readable only by you. Music and the cache aren't in it.

use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use serde_json::json;
use tracing::{info, warn};

use crate::{config::Config, db::Db};

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The folders of pictures in the data folder that go into a backup: playlists' own, and people's (encore.account).
const PICTURES: [&str; 2] = ["playlist-images", "avatars"];

fn stamp() -> String {
    chrono::Local::now().format("%Y%m%d-%H%M%S").to_string()
}

pub fn default_name() -> PathBuf {
    PathBuf::from(format!("conductor-backup-{}.zip", stamp()))
}

pub fn dir(cfg: &Config) -> PathBuf {
    cfg.backup_dir.clone().unwrap_or_else(|| cfg.data_dir.join("backups"))
}

fn settings_files(cfg: &Config) -> Vec<(String, PathBuf)> {
    let mut out = vec![];
    if let Some(p) = &cfg.config_path {
        out.push(("config.toml".to_string(), p.clone()));
        out.push(("secrets.toml".to_string(), crate::config::secrets_path(p)));
    }
    out
}

/// A backup to `out`. Returns how big it is.
pub async fn make(cfg: &Config, db: &Db, out: &Path) -> Result<u64> {
    let tmp = cfg.data_dir.join(format!(".backup-{}", crate::db::random_id()));
    std::fs::create_dir_all(&tmp)?;
    let res = async {
        let snap = tmp.join("conductor.db");
        sqlx::query("VACUUM INTO ?").bind(snap.to_string_lossy().to_string()).execute(db).await.context("copying the database")?;
        let mut files: Vec<(String, PathBuf)> = vec![("conductor.db".into(), snap)];
        let key = cfg.data_dir.join("secret.key");
        if key.is_file() {
            files.push(("secret.key".into(), key));
        }
        files.extend(settings_files(cfg).into_iter().filter(|(_, p)| p.is_file()));
        for folder in PICTURES {
            if let Ok(rd) = std::fs::read_dir(cfg.data_dir.join(folder)) {
                for e in rd.flatten() {
                    if e.path().is_file() {
                        files.push((format!("{folder}/{}", e.file_name().to_string_lossy()), e.path()));
                    }
                }
            }
        }
        write_zip(out, &files)
    }
    .await;
    let _ = std::fs::remove_dir_all(&tmp);
    res
}

fn write_zip(out: &Path, files: &[(String, PathBuf)]) -> Result<u64> {
    if let Some(d) = out.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(d)?;
    }
    let part = out.with_extension("zip.part");
    {
        let f = private_file(&part)?;
        let mut z = zip::ZipWriter::new(f);
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        let names: Vec<&str> = files.iter().map(|(n, _)| n.as_str()).collect();
        let manifest = json!({ "conductor": VERSION, "made": chrono::Utc::now().to_rfc3339(), "files": names });
        z.start_file("backup.json", opts)?;
        z.write_all(serde_json::to_string_pretty(&manifest)?.as_bytes())?;
        for (name, path) in files {
            z.start_file(name.as_str(), opts)?;
            let mut f = std::fs::File::open(path).with_context(|| format!("reading {}", path.display()))?;
            std::io::copy(&mut f, &mut z)?;
        }
        z.finish()?;
    }
    std::fs::rename(&part, out)?;
    Ok(std::fs::metadata(out)?.len())
}

fn private_file(p: &Path) -> Result<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(p).with_context(|| format!("writing {}", p.display()))
}

/// What a restore did.
#[derive(Debug, Default)]
pub struct Restored {
    pub version: String,
    pub files: Vec<String>,
    /// where what was there before went
    pub moved_aside: Option<PathBuf>,
}

/// Put a backup back. Conductor must not be running. Without `force` it won't replace a database that's there.
pub fn restore(cfg: &Config, zip_path: &Path, force: bool) -> Result<Restored> {
    let f = std::fs::File::open(zip_path).with_context(|| format!("opening {}", zip_path.display()))?;
    let mut z = zip::ZipArchive::new(f).context("that isn't a Conductor backup (not a zip)")?;
    let manifest: serde_json::Value = {
        let mut m = z.by_name("backup.json").context("that isn't a Conductor backup (no backup.json)")?;
        let mut s = String::new();
        m.read_to_string(&mut s)?;
        serde_json::from_str(&s)?
    };
    let version = manifest["conductor"].as_str().unwrap_or("?").to_string();
    if z.by_name("conductor.db").is_err() {
        bail!("the backup has no database");
    }
    if newer(&version, VERSION) {
        bail!("this backup is from Conductor {version}, newer than this one ({VERSION}): restore it with {version} or later");
    }
    if std::net::TcpListener::bind(cfg.listen).is_err() {
        bail!("Conductor seems to be running ({} is in use): stop it first", cfg.listen);
    }
    // the settings files in use are replaced only when the backup has settings: one made with environment settings
    // alone (Docker) has no config.toml, and moving this one aside left the server without its music folders
    let has_settings = z.by_name("config.toml").is_ok();
    let settings: Vec<(String, PathBuf)> = if has_settings { settings_files(cfg) } else { vec![] };
    let dest = |name: &str| -> Option<PathBuf> {
        if let Some((_, p)) = settings.iter().find(|(n, _)| n == name) {
            return Some(p.clone());
        }
        match name {
            "conductor.db" | "secret.key" => Some(cfg.data_dir.join(name)),
            n => {
                let (folder, file) = n.split_once('/')?;
                // one of the picture folders, and a plain file name only: nothing outside the folder. Anything else
                // (config.toml without a settings file in use, or unknown) is left out.
                (PICTURES.contains(&folder) && !file.is_empty() && !file.contains(['/', '\\']) && file != ".." && file != ".")
                    .then(|| cfg.data_dir.join(folder).join(file))
            }
        }
    };
    let db = cfg.data_dir.join("conductor.db");
    let mut out = Restored { version, ..Default::default() };
    if db.is_file() {
        if !force {
            bail!("there's already a database here ({}); --force moves what's there aside first", db.display());
        }
        let aside = cfg.data_dir.join(format!("before-restore-{}", stamp()));
        std::fs::create_dir_all(&aside)?;
        let mut moving: Vec<PathBuf> = ["conductor.db", "conductor.db-wal", "conductor.db-shm", "secret.key", "playlist-images", "avatars"]
            .iter()
            .map(|n| cfg.data_dir.join(n))
            .collect();
        moving.extend(settings.iter().map(|(_, p)| p.clone()));
        let mut moved: Vec<(PathBuf, PathBuf)> = vec![];
        for p in moving.into_iter().filter(|p| p.exists()) {
            let to = aside.join(p.file_name().map(|n| n.to_owned()).unwrap_or_default());
            if let Err(e) = move_file(&p, &to) {
                // put back what was moved: all or nothing
                for (from, to) in moved.iter().rev() {
                    let _ = move_file(to, from);
                }
                let _ = std::fs::remove_dir(&aside);
                // (only Windows won't move a file that's open)
                let why = if cfg!(windows) { " (is Conductor still running?)" } else { "" };
                return Err(anyhow::Error::new(e).context(format!("moving {} aside{why}", p.display())));
            }
            moved.push((p, to));
        }
        out.moved_aside = Some(aside);
    } else {
        // no database, but its journal left from one (deleted by hand, or lost): SQLite would play that journal into
        // the database restored here, which it doesn't belong to. Moved aside too.
        let stale: Vec<PathBuf> = ["conductor.db-wal", "conductor.db-shm"].iter().map(|n| cfg.data_dir.join(n)).filter(|p| p.exists()).collect();
        if !stale.is_empty() {
            let aside = cfg.data_dir.join(format!("before-restore-{}", stamp()));
            std::fs::create_dir_all(&aside)?;
            for p in stale {
                let to = aside.join(p.file_name().map(|n| n.to_owned()).unwrap_or_default());
                rename_patiently(&p, &to).with_context(|| format!("moving {} aside", p.display()))?;
            }
            out.moved_aside = Some(aside);
        }
    }
    std::fs::create_dir_all(&cfg.data_dir)?;
    for i in 0..z.len() {
        let mut e = z.by_index(i)?;
        let name = e.name()?.to_string();
        let Some(to) = dest(&name) else { continue };
        if let Some(d) = to.parent() {
            std::fs::create_dir_all(d)?;
        }
        let mut f = if name == "secret.key" || name == "secrets.toml" { private_file(&to)? } else { std::fs::File::create(&to)? };
        if name == "config.toml" {
            let mut text = String::new();
            e.read_to_string(&mut text).context("reading the backup's config.toml")?;
            f.write_all(with_data_dir(&text, &cfg.data_dir).as_bytes()).with_context(|| format!("writing {}", to.display()))?;
        } else {
            std::io::copy(&mut e, &mut f).with_context(|| format!("writing {}", to.display()))?;
        }
        out.files.push(name);
    }
    // settings from another data folder (another computer, or a folder that moved) keep this one, where the database
    // just went: else the next start would use the old folder and not find what was restored
    if let Some((_, p)) = settings.iter().find(|(n, _)| n == "config.toml")
        && out.files.iter().any(|f| f == "config.toml")
        && Config::load(Some(p.clone())).is_ok_and(|c| c.data_dir != cfg.data_dir)
    {
        let mut d = crate::prelude::Draft::load(p)?;
        d.set("data_dir", cfg.data_dir.to_string_lossy().to_string());
        d.save()?;
    }
    Ok(out)
}

/// The backup's config.toml with its `data_dir` pointing where the data is restored to. It named the folder of the
/// computer the backup was made on (another user's home, C:\ProgramData…): kept, the next start looked there and the
/// database just restored went unused. The rest stays as it was, comments too.
fn with_data_dir(text: &str, data_dir: &Path) -> String {
    let quoted = toml::Value::String(data_dir.to_string_lossy().to_string()).to_string();
    let mut out = String::new();
    let mut top = true; // before the first [table]: where data_dir is
    for line in text.split_inclusive('\n') {
        let t = line.trim_start();
        if t.starts_with('[') {
            top = false;
        }
        let key = t.strip_prefix("data_dir").map(str::trim_start);
        if top && key.is_some_and(|k| k.starts_with('=')) {
            let end = &line[line.trim_end_matches(['\r', '\n']).len()..]; // its line ending, as it was
            out += &format!("data_dir = {quoted}{end}");
        } else {
            out += line;
        }
    }
    out
}

/// Can't be renamed there, however long it's tried: it's on another disk, or a file mounted by itself (into a
/// container).
fn not_by_rename(e: &std::io::Error) -> bool {
    use std::io::ErrorKind::{CrossesDevices, ResourceBusy};
    e.kind() == CrossesDevices || cfg!(unix) && e.kind() == ResourceBusy
}

/// Move a file, by copying it where a rename can't. One mounted by itself can't be taken away: it's left empty.
fn move_file(from: &Path, to: &Path) -> std::io::Result<()> {
    match rename_patiently(from, to) {
        Err(e) if not_by_rename(&e) && from.is_file() => {}
        r => return r,
    }
    let had = to.exists();
    let moved = std::fs::copy(from, to).and_then(|_| std::fs::remove_file(from).or_else(|_| std::fs::write(from, "")));
    if moved.is_err() && !had {
        let _ = std::fs::remove_file(to);
    }
    moved
}

/// A rename, tried for a few seconds: on Windows a file another program just let go of (or a virus scanner is
/// reading) can't be moved for a moment.
fn rename_patiently(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut tries = 0;
    loop {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) if tries < 25 && e.kind() != std::io::ErrorKind::NotFound && !not_by_rename(&e) => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(200));
            }
            Err(e) => return Err(e),
        }
    }
}

/// Is version `a` newer than `b` (x.y.z, or a prerelease x.y.z-rc.1, which comes before x.y.z)? Read as plain
/// dotted numbers, 1.0.0-rc.1 was 1.0.0.1, after 1.0.0: its backups were refused by 1.0.0 itself.
fn newer(a: &str, b: &str) -> bool {
    use std::cmp::Ordering;
    fn parts(v: &str) -> (Vec<u64>, Option<&str>) {
        let (core, pre) = v.split_once('-').map_or((v, None), |(c, p)| (c, Some(p)));
        (core.split('.').map(|x| x.parse::<u64>().unwrap_or(0)).collect(), pre)
    }
    let ((ca, pa), (cb, pb)) = (parts(a), parts(b));
    let pre = |a: &str, b: &str| -> Ordering {
        // semver: dot-separated, numbers as numbers, a number before a word, more parts after fewer
        let (mut x, mut y) = (a.split('.'), b.split('.'));
        loop {
            match (x.next(), y.next()) {
                (None, None) => return Ordering::Equal,
                (None, Some(_)) => return Ordering::Less,
                (Some(_), None) => return Ordering::Greater,
                (Some(p), Some(q)) => {
                    let o = match (p.parse::<u64>(), q.parse::<u64>()) {
                        (Ok(m), Ok(n)) => m.cmp(&n),
                        (Ok(_), Err(_)) => Ordering::Less,
                        (Err(_), Ok(_)) => Ordering::Greater,
                        _ => p.cmp(q),
                    };
                    if o != Ordering::Equal {
                        return o;
                    }
                }
            }
        }
    };
    match ca.cmp(&cb) {
        Ordering::Equal => match (pa, pb) {
            (Some(_), None) | (None, None) => false,
            (None, Some(_)) => true,
            (Some(p), Some(q)) => pre(p, q) == Ordering::Greater,
        },
        o => o == Ordering::Greater,
    }
}

/// Once a day, a backup in the backups folder; the newest `backup_keep` kept.
pub async fn worker(cfg: Config, db: Db) {
    if cfg.backup_keep == 0 {
        return;
    }
    tokio::time::sleep(Duration::from_secs(10 * 60)).await;
    leftovers(&cfg);
    loop {
        let d = dir(&cfg);
        let out = d.join(format!("conductor-{}.zip", stamp()));
        match make(&cfg, &db, &out).await {
            Ok(n) => info!(file = %out.display(), bytes = n, "backup made"),
            Err(e) => warn!("backup failed: {e:#}"),
        }
        prune(&d, cfg.backup_keep);
        tokio::time::sleep(Duration::from_secs(24 * 3600)).await;
    }
}

/// What a backup stopped halfway (Conductor stopped or the computer went off during one) left: the database's copy
/// in `<data>/.backup-…` and the unfinished `….zip.part`. Never cleared before, each was a whole database's size,
/// for good. Only ones over an hour old: one being made now (`conductor backup`) is left alone.
pub fn leftovers(cfg: &Config) {
    let old = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|e| e > Duration::from_secs(3600)));
    for (d, dirs) in [(cfg.data_dir.clone(), true), (dir(cfg), false)] {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let (p, n) = (e.path(), e.file_name().to_string_lossy().to_string());
            if dirs && n.starts_with(".backup-") && p.is_dir() && old(&p) {
                let _ = std::fs::remove_dir_all(&p);
            } else if !dirs && n.ends_with(".zip.part") && p.is_file() && old(&p) {
                let _ = std::fs::remove_file(&p);
            }
        }
    }
}

/// Keep the newest `keep` of the backups this worker made (conductor-*.zip); anything else there is left alone.
pub fn prune(d: &Path, keep: usize) {
    let mut mine: Vec<PathBuf> = std::fs::read_dir(d)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let n = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            n.starts_with("conductor-") && n.ends_with(".zip") && !n.starts_with("conductor-backup-")
        })
        .collect();
    mine.sort();
    while mine.len() > keep {
        let p = mine.remove(0);
        let _ = std::fs::remove_file(&p);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    #[cfg(unix)] // (a folder's time can't be set this way on Windows)
    fn what_a_stopped_backup_left_is_cleared() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = crate::config::Config { data_dir: tmp.path().to_path_buf(), ..Default::default() };
        let (copy, part, now) = (tmp.path().join(".backup-abc"), super::dir(&cfg).join("conductor-1.zip.part"), tmp.path().join(".backup-now"));
        for d in [&copy, &now, &super::dir(&cfg)] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(copy.join("conductor.db"), b"x").unwrap();
        std::fs::write(&part, b"x").unwrap();
        let day_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(86_400);
        for p in [&copy, &part] {
            std::fs::File::open(p).unwrap().set_modified(day_ago).unwrap();
        }
        std::fs::write(super::dir(&cfg).join("conductor-2.zip"), b"x").unwrap();
        super::leftovers(&cfg);
        assert!(!copy.exists() && !part.exists(), "a day old: gone");
        assert!(now.exists(), "one being made now stays");
        assert!(super::dir(&cfg).join("conductor-2.zip").exists(), "backups stay");
    }

    #[test]
    fn versions() {
        assert!(super::newer("0.10.0", "0.9.9"));
        assert!(!super::newer("0.2.1", "0.3.0"));
        assert!(!super::newer("0.3.0", "0.3.0"));
        // a prerelease comes before its release: a backup from 1.0.0-rc.1 restores on 1.0.0
        assert!(!super::newer("1.0.0-rc.1", "1.0.0"));
        assert!(super::newer("1.0.0", "1.0.0-rc.1"));
        assert!(super::newer("1.0.0-rc.2", "1.0.0-rc.1"));
        assert!(!super::newer("0.1.0-rc1", "0.1.0"));
        assert!(super::newer("1.0.1-rc.1", "1.0.0"));
    }
}
