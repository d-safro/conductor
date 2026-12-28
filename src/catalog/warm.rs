//! yt-dlp kept warm, so a song you don't have starts sooner (instant.rs). Each yt-dlp run is a Python program
//! starting: Python, yt-dlp and its YouTube code are loaded again every time, which is most of a second, twice for a
//! song (its search, then the video). Here one Python with yt-dlp loaded stays (ytdlp_warm.py), and each run is a
//! copy of it that starts at once: the same command line, the same yt-dlp, its output read the same way.
//!
//! Only where yt-dlp is a Python script (installed with pip, pipx or uv, or yt-dlp's one-file zip) on Linux or
//! macOS: elsewhere (yt-dlp's own programs, Windows), and whenever anything here doesn't work, yt-dlp is run as it
//! always was. A run asked for before the warm one is ready is also run that way, never waited for. It ends by
//! itself after `IDLE_SECS` unused, and starts again (with a newer yt-dlp, once it was updated) when it's needed.

use std::{
    collections::HashMap,
    ffi::OsString,
    path::{Path, PathBuf},
    process::ExitStatus,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    sync::{oneshot, watch},
};
use tracing::{debug, info};

const SCRIPT: &str = include_str!("ytdlp_warm.py");
/// The warm yt-dlp ends after this long with nothing asked of it (it's started again when it's needed).
const IDLE_SECS: u64 = 30 * 60;
/// A run that hasn't connected its output in this long has gone wrong: it's stopped, and run as before.
const CONNECT_SECS: u64 = 10;

/// A yt-dlp run in the warm one, and how it ended (its output and errors are read from its two sockets).
pub(crate) struct Run {
    pid: i32,
    exit: watch::Receiver<Option<i32>>,
}

impl Run {
    /// How it ended, once it has.
    pub async fn wait(&mut self) -> std::io::Result<ExitStatus> {
        use std::os::unix::process::ExitStatusExt;
        let code = loop {
            if let Some(c) = *self.exit.borrow_and_update() {
                break c;
            }
            if self.exit.changed().await.is_err() {
                // the warm one went away while it ran: what it says is all there is
                return Err(std::io::Error::other("the warm yt-dlp ended"));
            }
        };
        Ok(if code >= 0 { ExitStatus::from_raw((code & 0xff) << 8) } else { ExitStatus::from_raw(-code) })
    }

    fn ended(&self) -> bool {
        self.exit.borrow().is_some()
    }

    /// Stop it, and what it started (ffmpeg, deno).
    pub fn kill(&mut self) {
        if !self.ended() {
            unsafe {
                libc::killpg(self.pid, libc::SIGKILL);
            }
        }
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        self.kill(); // as a run of yt-dlp dropped half-way is (kill_on_drop)
    }
}

/// Where the warm yt-dlp says a run has begun: its process, and how it ends (None: it didn't begin).
type Answer = oneshot::Sender<Option<(i32, watch::Receiver<Option<i32>>)>>;

/// The warm yt-dlp for one yt-dlp program.
struct Warm {
    /// requests go here; None until it said it's ready
    tx: tokio::sync::mpsc::UnboundedSender<(Value, Answer)>,
    ready: watch::Receiver<bool>,
    gone: watch::Receiver<bool>,
    /// yt-dlp's script as it was when this one began: another one means yt-dlp was updated
    stamp: Option<SystemTime>,
}

type All = Mutex<HashMap<PathBuf, Arc<Warm>>>;
static ALL: std::sync::LazyLock<All> = std::sync::LazyLock::new(Default::default);

/// The Python that runs this yt-dlp, when it's a Python script: (the program, its arguments before the script).
/// None: it's a program of its own (or isn't there).
pub(crate) fn python_of(ytdlp: &Path) -> Option<(PathBuf, Vec<String>)> {
    use std::io::Read;
    let mut f = std::fs::File::open(ytdlp).ok()?;
    let mut head = [0u8; 256];
    let n = f.read(&mut head).ok()?;
    let first = std::str::from_utf8(&head[..n]).ok().or_else(|| {
        // (a zip of yt-dlp: its first line is text, what follows isn't)
        let end = head[..n].iter().position(|b| *b == b'\n')?;
        std::str::from_utf8(&head[..end]).ok()
    })?;
    let line = first.lines().next()?.strip_prefix("#!")?.trim();
    let mut words = line.split_whitespace().map(String::from);
    let program = PathBuf::from(words.next()?);
    let mut args: Vec<String> = words.collect();
    let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    if name(&program) == "env" {
        // #!/usr/bin/env python3 (also with -S): the Python is the first word that isn't an option
        let i = args.iter().position(|a| !a.starts_with('-'))?;
        let python = PathBuf::from(args.remove(i));
        args.drain(..i);
        return name(&python).starts_with("python").then_some((python, args));
    }
    name(&program).starts_with("python").then_some((program, args))
}

fn stamp(ytdlp: &Path) -> Option<SystemTime> {
    std::fs::metadata(ytdlp).and_then(|m| m.modified()).ok()
}

/// Start the warm yt-dlp for this program, in the background (it's used once it says it's ready).
fn begin(ytdlp: &Path) -> Option<Arc<Warm>> {
    let (python, mut args) = python_of(ytdlp)?;
    // the real file, if yt-dlp is a link to it: its own folder is where its code is
    let script = std::fs::canonicalize(ytdlp).unwrap_or_else(|_| ytdlp.to_path_buf());
    args.push("-c".into());
    args.push(SCRIPT.into());
    let mut cmd = tokio::process::Command::new(&python);
    cmd.args(&args).arg(&script).arg(IDLE_SECS.to_string());
    cmd.stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            debug!("the warm yt-dlp couldn't be started ({}): {e}", python.display());
            return None;
        }
    };
    let (mut stdin, stdout, stderr) = (child.stdin.take()?, child.stdout.take()?, child.stderr.take()?);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<(Value, Answer)>();
    let (ready_tx, ready) = watch::channel(false);
    let (gone_tx, gone) = watch::channel(false);
    type Waiting = HashMap<String, Answer>;
    let waiting: Arc<Mutex<Waiting>> = Arc::default();
    let runs: Arc<Mutex<HashMap<i32, watch::Sender<Option<i32>>>>> = Arc::default();
    // what it says: ready, a run begun, a run ended
    let (w2, r2) = (waiting.clone(), runs.clone());
    tokio::spawn(async move {
        let mut lines = tokio::io::BufReader::new(stdout).lines();
        while let Ok(Some(l)) = lines.next_line().await {
            let Ok(v) = serde_json::from_str::<Value>(&l) else { continue };
            if let Some(version) = v["ready"].as_str() {
                info!("yt-dlp {version} is kept warm: songs you don't have start sooner");
                let _ = ready_tx.send(true);
            } else if let (Some(id), Some(pid)) = (v["id"].as_str(), v["pid"].as_i64()) {
                let (etx, erx) = watch::channel(None);
                r2.lock().unwrap().insert(pid as i32, etx);
                if let Some(w) = w2.lock().unwrap().remove(id) {
                    let _ = w.send(Some((pid as i32, erx)));
                }
            } else if let (Some(pid), Some(code)) = (v["pid"].as_i64(), v["exit"].as_i64())
                && let Some(e) = r2.lock().unwrap().remove(&(pid as i32))
            {
                let _ = e.send(Some(code as i32));
            }
        }
        // it's gone: runs still going are left to end by themselves, their output read to its end
        r2.lock().unwrap().clear();
        w2.lock().unwrap().clear();
        let _ = gone_tx.send(true);
    });
    tokio::spawn(async move {
        let mut said = String::new();
        let mut lines = tokio::io::BufReader::new(stderr).lines();
        while let Ok(Some(l)) = lines.next_line().await {
            if said.len() < 4096 {
                said.push_str(&l);
                said.push('\n');
            }
        }
        if !said.trim().is_empty() {
            debug!("the warm yt-dlp said: {}", said.trim());
        }
    });
    tokio::spawn(async move {
        while let Some((req, answer)) = rx.recv().await {
            let id = req["id"].as_str().unwrap_or("").to_string();
            waiting.lock().unwrap().insert(id.clone(), answer);
            if stdin.write_all(format!("{req}\n").as_bytes()).await.is_err() || stdin.flush().await.is_err() {
                waiting.lock().unwrap().remove(&id);
                break;
            }
        }
        drop(stdin);
        let _ = child.wait().await;
    });
    Some(Arc::new(Warm { tx, ready, gone, stamp: stamp(ytdlp) }))
}

/// The warm yt-dlp for this program when it's ready to run something; when there's none (or an old one), one is
/// started for next time.
fn warm(ytdlp: &Path) -> Option<Arc<Warm>> {
    let mut all = ALL.lock().unwrap();
    let fresh = |w: &Warm| !*w.gone.borrow() && w.stamp == stamp(ytdlp);
    match all.get(ytdlp) {
        Some(w) if fresh(w) => return (*w.ready.borrow()).then(|| w.clone()),
        Some(w) if *w.gone.borrow() && !*w.ready.borrow() => {
            // it never got ready (no yt-dlp in that Python, say): not tried again for every run
            return None;
        }
        _ => {}
    }
    if let Some(w) = begin(ytdlp) {
        all.insert(ytdlp.to_path_buf(), w);
    }
    None
}

/// Where a run's two sockets go: a folder of Conductor's own (a socket's path has to be short).
fn sockets() -> Option<PathBuf> {
    let dir = std::env::temp_dir().join(format!("conductor-yt-dlp-{}", unsafe { libc::geteuid() }));
    if std::fs::create_dir_all(&dir).is_err() {
        return None;
    }
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    Some(dir)
}

/// The program as it's run: a name alone is looked for on PATH.
fn resolve(ytdlp: &Path) -> Option<PathBuf> {
    if ytdlp.components().count() > 1 {
        return Some(ytdlp.to_path_buf());
    }
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(ytdlp)).find(|p| p.is_file())
}

/// Run yt-dlp (`ytdlp`, with these arguments) in the warm one: the run, its output and its errors. None: it isn't
/// ready (or this can't be done here), so the caller runs it as before.
pub(crate) async fn spawn(ytdlp: &Path, args: Vec<OsString>) -> Option<(Run, UnixStream, UnixStream)> {
    let ytdlp = resolve(ytdlp)?;
    let w = warm(&ytdlp)?;
    let argv: Vec<String> = args.into_iter().map(|a| a.into_string()).collect::<Result<_, _>>().ok()?;
    let dir = sockets()?;
    let id = crate::db::random_id()[..16].to_string();
    let (out_path, err_path) = (dir.join(format!("{id}.o")), dir.join(format!("{id}.e")));
    let (out_l, err_l) = (UnixListener::bind(&out_path).ok()?, UnixListener::bind(&err_path).ok()?);
    let cleanup = || {
        let _ = std::fs::remove_file(&out_path);
        let _ = std::fs::remove_file(&err_path);
    };
    let (answer, begun) = oneshot::channel();
    let req = json!({ "id": id, "argv": argv, "out": out_path, "err": err_path });
    if w.tx.send((req, answer)).is_err() {
        cleanup();
        return None;
    }
    let got = tokio::time::timeout(Duration::from_secs(CONNECT_SECS), async {
        let (pid, exit) = begun.await.ok()??;
        let run_pid = pid;
        // (a run dropped before it connected is stopped all the same)
        struct Stop(i32, bool);
        impl Drop for Stop {
            fn drop(&mut self) {
                if !self.1 {
                    unsafe {
                        libc::killpg(self.0, libc::SIGKILL);
                    }
                }
            }
        }
        let mut stop = Stop(run_pid, false);
        let (out, _) = out_l.accept().await.ok()?;
        let (err, _) = err_l.accept().await.ok()?;
        stop.1 = true;
        Some((Run { pid, exit }, out, err))
    })
    .await;
    cleanup();
    match got {
        Ok(Some(run)) => Some(run),
        _ => {
            debug!("a warm yt-dlp run didn't begin: it's run as before");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn script(dir: &Path, name: &str, body: &[u8]) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, body).unwrap();
        p
    }

    #[test]
    fn the_python_of_a_script() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        assert_eq!(
            python_of(&script(d, "a", b"#!/opt/yt/bin/python\nimport yt_dlp\n")),
            Some(("/opt/yt/bin/python".into(), vec![]))
        );
        assert_eq!(python_of(&script(d, "b", b"#!/usr/bin/env python3\n")), Some(("python3".into(), vec![])));
        assert_eq!(python_of(&script(d, "c", b"#!/usr/bin/env -S python3 -E\n")), Some(("python3".into(), vec!["-E".into()])));
        assert_eq!(
            python_of(&script(d, "d", b"#!/usr/bin/python3.13 -s\n")),
            Some(("/usr/bin/python3.13".into(), vec!["-s".into()]))
        );
        // yt-dlp's one-file zip: a first line, then the zip
        let mut zip = b"#!/usr/bin/env python3\n".to_vec();
        zip.extend_from_slice(&[0x50, 0x4b, 0x03, 0x04, 0xff, 0xfe, 0x00, 0x9f]);
        assert_eq!(python_of(&script(d, "e", &zip)), Some(("python3".into(), vec![])));
        // a program of its own, a shell script, nothing there
        assert_eq!(python_of(&script(d, "f", &[0x7f, b'E', b'L', b'F', 2, 1, 1, 0])), None);
        assert_eq!(python_of(&script(d, "g", b"#!/bin/sh\necho\n")), None);
        assert_eq!(python_of(&d.join("none")), None);
    }
}
