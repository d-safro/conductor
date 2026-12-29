//! Things that live only in memory: a user's devices and the commands between them, phone sign-in codes, and
//! Jams' guests and commands. Long-polls wait on one change counter and re-check what they're waiting for.
//!
//! The same counter wakes the event streams (`encore.events`, `crate::api::events`): a change that an app may
//! want to hear about at once is also written to a short log of events ([`Live::publish`]), each with who may see
//! it, and every stream reads what's new in the log for its own user when the counter moves.

use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use serde_json::{Map, Value, json};
use tokio::sync::watch;

pub const ONLINE_SECS: i64 = 90;
pub const PAIR_SECS: i64 = 300;
pub const MAX_PAIRS: usize = 30;
/// Sign-in codes waiting from one address: enough to reopen the dialog a few times, too few to crowd others out.
pub const MAX_PAIRS_PER_IP: usize = 5;
/// Devices one account keeps (a new one past this drops the one heard from longest ago), and the commands waiting
/// for one device, in bytes.
pub const MAX_DEVICES: usize = 20;
pub const MAX_CMD_BYTES: usize = 512 * 1024;
pub const JAM_ONLINE_SECS: i64 = 60;
pub const JAM_GUEST_SECS: i64 = 120;
/// A guest who listens says where they are every 5 s; not heard from for this long, they're only "here".
pub const JAM_HEARING_SECS: i64 = 15;
/// Songs after the playing one that a Jam's guests may load ahead, and songs just played that they may finish.
pub const JAM_STREAM_AHEAD: usize = 5;
pub const JAM_STREAM_BEHIND: usize = 3;
/// People a Jam lists by name (it counts all of them).
pub const JAM_PEOPLE_SHOWN: usize = 50;

pub fn now_ms() -> i64 {
    crate::db::now_ms()
}

/// How long a command given to an app is kept for it without a word that it was done: an app that didn't get the
/// answer asks again well within it, and one that did says so by then (encore-core's devicesSafetyNet, 60 s).
pub const GIVEN_MS: i64 = 75_000;

/// Drops the commands up to `ack`.
fn done_with(cmds: &mut Vec<Value>, ack: i64) {
    cmds.retain(|x| x["seq"].as_i64().unwrap_or(0) > ack);
}

/// Where a device's or a Jam's command numbers start: at the time (ms), so they never start over below the ones an
/// app that stayed open has already done (they're only in memory: a restart, or a day away, forgets them).
pub fn first_seq() -> i64 {
    now_ms()
}

pub struct Device {
    pub name: String,
    pub kind: String,
    pub client: String,
    pub state: Map<String, Value>,
    pub seen_ms: i64,
    pub cmds: Vec<Value>,
    /// the last command's number (starts at `first_seq`)
    pub seq: i64,
    /// the newest command given to the app, and when (ms)
    pub given: (i64, i64),
}

impl Device {
    /// The commands after `ack`, the last one the app says it has done. Those are done with: dropped, so an app that
    /// starts afresh (and asks from 0) isn't given them again. It says so when it next asks, up to a minute after:
    /// one given longer ago than that is taken as done too.
    pub fn commands_after(&mut self, ack: i64, now: i64) -> Vec<Value> {
        let (given, at) = self.given;
        done_with(&mut self.cmds, if now - at >= GIVEN_MS { ack.max(given) } else { ack });
        // (`at` is when the newest was first given: asked for again, it's no newer)
        if let Some(n) = self.cmds.last().and_then(|x| x["seq"].as_i64()).filter(|n| *n > given) {
            self.given = (n, now);
        }
        self.cmds.clone()
    }

    pub fn public(&self, id: &str, now: i64) -> Value {
        json!({ "id": id, "name": self.name, "kind": self.kind, "client": self.client,
                "online": now - self.seen_ms < ONLINE_SECS * 1000, "seen": self.seen_ms, "state": self.state })
    }
    pub fn state_at(&self) -> i64 {
        self.state.get("at").and_then(Value::as_i64).unwrap_or(0)
    }
}

pub struct Pair {
    pub code: String,
    /// who asked for it (jam::client_ip)
    pub ip: String,
    pub created_ms: i64,
    pub name: String,
    pub login: Option<Value>,
}

/// Where a guest who listens on their own device says they are in a song.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hearing {
    pub song: String,
    /// the position, and the server's time (ms) at which it was that
    pub position_ms: i64,
    pub at_ms: i64,
    /// playing, buffering or paused
    pub state: String,
    /// how far from the host's position they measured themselves (ms; + is ahead)
    pub diff_ms: i64,
    /// when they said so (the server's clock)
    pub said_ms: i64,
}

impl Hearing {
    /// Where that puts them at `now`.
    pub fn position_at(&self, now: i64) -> i64 {
        if self.state == "playing" { self.position_ms + (now - self.at_ms).max(0) } else { self.position_ms }
    }
}

/// Someone in a Jam through its link.
#[derive(Clone, Debug, Default)]
pub struct Guest {
    pub name: String,
    pub seen_ms: i64,
    /// None: on the page, without listening
    pub hearing: Option<Hearing>,
}

impl Guest {
    /// What they're hearing, if they said so lately.
    pub fn hearing_at(&self, now: i64) -> Option<&Hearing> {
        self.hearing.as_ref().filter(|h| now - h.said_ms < JAM_HEARING_SECS * 1000)
    }
}

#[derive(Default)]
pub struct Jam {
    pub token: String,
    pub owner_id: String,
    pub host_name: String,
    /// which of the host's devices it's on ("": not known, see `api::encore`)
    pub host_device: String,
    pub seen_ms: i64,
    /// when it was last written to the database (`jam::save`)
    pub saved_ms: i64,
    pub state: Map<String, Value>,
    pub cmds: Vec<Value>,
    pub seq: i64,
    pub covers: std::collections::HashSet<String>,
    pub guests: HashMap<String, Guest>,
    pub hits: HashMap<String, Vec<i64>>,
    pub last_skip_ms: i64,
    /// guests may hear the music on their own devices (the host's choice)
    pub listen: bool,
    /// the songs they may load: the playing one and the next few, and the last few that played
    pub streams: Vec<String>,
    pub played: VecDeque<String>,
    /// goes up when what guests see changes (the host's state, the people): their live streams send it then
    pub rev: u64,
    /// goes up when the people change (someone comes, starts or stops listening, falls behind): the host's jamPoll
    pub people_rev: u64,
    /// live streams open on this Jam
    pub streams_open: Arc<std::sync::atomic::AtomicUsize>,
}

impl Jam {
    pub fn push(&mut self, mut cmd: Value) {
        self.seq += 1;
        cmd["seq"] = self.seq.into();
        self.cmds.push(cmd);
        let n = self.cmds.len();
        if n > 300 {
            self.cmds.drain(..n - 300);
        }
    }
    /// What guests did after `ack`, the last of it the host's app says it has done (that is dropped: the app may start
    /// afresh and ask from 0).
    pub fn commands_after(&mut self, ack: i64) -> Vec<Value> {
        done_with(&mut self.cmds, ack);
        self.cmds.clone()
    }
    pub fn guest_count(&self, now: i64) -> usize {
        self.guests.values().filter(|g| now - g.seen_ms < JAM_GUEST_SECS * 1000).count()
    }

    /// The people here, by name: who listens, in which state, and where in which song (`me`: the one asking).
    pub fn people(&self, now: i64, me: Option<&str>) -> Vec<Value> {
        let mut here: Vec<(&String, &Guest)> = self.guests.iter().filter(|(_, g)| now - g.seen_ms < JAM_GUEST_SECS * 1000).collect();
        here.sort_by(|a, b| (a.1.name.to_lowercase(), a.0).cmp(&(b.1.name.to_lowercase(), b.0)));
        here.into_iter()
            .take(JAM_PEOPLE_SHOWN)
            .map(|(id, g)| {
                let mut p = json!({ "name": g.name, "state": "here" });
                if let Some(h) = g.hearing_at(now) {
                    p["state"] = h.state.clone().into();
                    p["id"] = h.song.clone().into();
                    p["positionMs"] = h.position_ms.into();
                    p["at"] = h.at_ms.into();
                    p["diffMs"] = h.diff_ms.into();
                }
                if me == Some(id.as_str()) {
                    p["me"] = true.into();
                }
                p
            })
            .collect()
    }

    /// Who is here and in which state, as one string: when it changes, the people have (someone left, or stopped
    /// saying where they are, without anything else happening).
    pub fn people_mark(&self, now: i64) -> String {
        let mut m: Vec<String> = self
            .guests
            .iter()
            .filter(|(_, g)| now - g.seen_ms < JAM_GUEST_SECS * 1000)
            .map(|(id, g)| format!("{id}:{}", g.hearing_at(now).map_or("here", |h| h.state.as_str())))
            .collect();
        m.sort();
        m.join(",")
    }

    /// A guest is here (asked for the state, or keeps a live stream open). True: someone new, who is counted.
    pub fn see_guest(&mut self, id: &str, name: &str, now: i64, max: usize) -> bool {
        if id.is_empty() {
            return false;
        }
        let id: String = id.chars().take(40).collect();
        if let Some(g) = self.guests.get_mut(&id) {
            g.seen_ms = now;
            if !name.is_empty() && g.name != name {
                g.name = name.chars().take(30).collect();
                self.people_changed();
            }
            return false;
        }
        if self.guests.len() >= max {
            self.guests.retain(|_, g| now - g.seen_ms < JAM_GUEST_SECS * 1000);
        }
        // past the limit a new guest still sees the Jam, just isn't counted
        if self.guests.len() >= max {
            return false;
        }
        self.guests.insert(id, Guest { name: name.chars().take(30).collect(), seen_ms: now, hearing: None });
        self.people_changed();
        true
    }

    pub fn people_changed(&mut self) {
        self.people_rev += 1;
        self.rev += 1;
    }

    /// The host sent its queue: which songs guests may load now.
    pub fn allow_streams(&mut self) {
        let id = |v: &Value| v.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()).map(String::from);
        let now = self.state.get("now").and_then(id);
        let mut allowed: Vec<String> = now.iter().cloned().collect();
        if let Some(Value::Array(q)) = self.state.get("queue") {
            allowed.extend(q.iter().filter_map(id).take(JAM_STREAM_AHEAD));
        }
        // the song that was playing may be finished by someone a moment behind
        if let Some(old) = self.streams.first().filter(|o| now.as_ref() != Some(*o)).cloned() {
            self.played.retain(|p| *p != old);
            self.played.push_back(old);
            while self.played.len() > JAM_STREAM_BEHIND {
                self.played.pop_front();
            }
        }
        self.streams = allowed;
    }

    pub fn may_stream(&self, id: &str) -> bool {
        self.listen && (self.streams.iter().any(|s| s == id) || self.played.iter().any(|s| s == id))
    }

    /// What guests see. `now`: the server's clock, which the playhead (`state.play.at`) is told in.
    pub fn public(&self, now: i64, me: Option<&str>) -> Value {
        json!({ "host": self.host_name, "online": now - self.seen_ms < JAM_ONLINE_SECS * 1000,
                "guests": self.guest_count(now), "state": self.state, "pending": [],
                "listen": self.listen, "now": now, "rev": self.rev, "people": self.people(now, me) })
    }
}

#[derive(Default)]
pub struct Inner {
    /// (user id, device id) → device
    pub devices: HashMap<(String, String), Device>,
    /// sign-in token → code waiting for a phone
    pub pairs: HashMap<String, Pair>,
    /// Jam token → Jam
    pub jams: HashMap<String, Jam>,
}

/// Events kept for streams that reconnect (`Last-Event-ID`): older than these, a stream is told to resync.
pub const EVENT_LOG: usize = 512;
/// Event streams one account keeps open (each device has one), and all accounts together.
pub const MAX_STREAMS: usize = 20;
pub const MAX_ALL_STREAMS: usize = 2000;
/// A keep-alive comment this often, so proxies (Caddy's default, nginx's 60 s) keep a quiet stream open.
pub const KEEPALIVE: Duration = Duration::from_secs(20);

/// How often the list of requests (`encore.requests`) is looked at for `requests` events while a stream is open.
pub const REQUESTS_EVERY: Duration = Duration::from_secs(3);

/// Who may see an event.
#[derive(Clone, Debug, PartialEq)]
pub enum Audience {
    /// one account (its devices, commands, sync, playlists, Jam)
    User(String),
    /// every account (what getNowPlaying and getScanStatus show everyone)
    Everyone,
}

#[derive(Clone, Debug)]
pub struct Event {
    pub id: u64,
    pub kind: &'static str,
    pub data: Value,
    pub to: Audience,
    /// only for the stream of this device (and streams that didn't say which device they are): commands
    pub device: Option<String>,
}

impl Event {
    fn for_stream(&self, user: &str, device: Option<&str>) -> bool {
        let who = match &self.to {
            Audience::Everyone => true,
            Audience::User(u) => u == user,
        };
        who && match (&self.device, device) {
            (Some(target), Some(me)) => target == me,
            _ => true,
        }
    }
}

#[derive(Default)]
struct EventLog {
    last: u64,
    events: VecDeque<Event>,
}

/// What a stream reads from the log: what's new for it, or that it fell behind what the log keeps.
pub enum Since {
    New { events: Vec<Event>, last: u64 },
    TooOld { last: u64 },
}

struct OpenStream {
    id: u64,
    user: String,
    device: Option<String>,
    close: Arc<tokio::sync::Notify>,
}

/// An open event stream: counted while it's alive, and told when to stop (replaced by a newer stream from the
/// same device, or the server is stopping).
pub struct StreamTicket {
    live: Arc<Mutex<Vec<OpenStream>>>,
    id: u64,
    close: Arc<tokio::sync::Notify>,
}

impl StreamTicket {
    /// Resolves when this stream is to stop.
    pub async fn closed(&self) {
        self.close.notified().await
    }
}

impl Drop for StreamTicket {
    fn drop(&mut self) {
        self.live.lock().unwrap_or_else(|e| e.into_inner()).retain(|s| s.id != self.id);
    }
}

pub struct Live {
    pub inner: Mutex<Inner>,
    tick: watch::Sender<u64>,
    log: Mutex<EventLog>,
    streams: Arc<Mutex<Vec<OpenStream>>>,
    stream_ids: AtomicU64,
    /// this run of the server, in event ids: an id from an earlier run can't be resumed
    boot: String,
    keepalive_ms: AtomicU64,
    /// the scan watcher (`crate::api::events`) is running
    pub scan_watch: AtomicBool,
    /// the requests watcher (`crate::api::events`) is running
    pub requests_watch: AtomicBool,
    requests_every_ms: AtomicU64,
}

impl Default for Live {
    fn default() -> Self {
        Self {
            inner: Mutex::default(),
            tick: watch::channel(0).0,
            log: Mutex::default(),
            streams: Arc::default(),
            stream_ids: AtomicU64::new(0),
            boot: crate::db::random_id()[..8].to_string(),
            keepalive_ms: AtomicU64::new(KEEPALIVE.as_millis() as u64),
            scan_watch: AtomicBool::new(false),
            requests_watch: AtomicBool::new(false),
            requests_every_ms: AtomicU64::new(REQUESTS_EVERY.as_millis() as u64),
        }
    }
}

impl Live {
    /// Something changed: wake every long-poll so it can look again.
    pub fn bump(&self) {
        self.tick.send_modify(|v| *v = v.wrapping_add(1));
    }

    pub fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The change counter, for waiting on any change (the event streams).
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.tick.subscribe()
    }

    fn log(&self) -> std::sync::MutexGuard<'_, EventLog> {
        self.log.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Something changed that `to` may want to hear about at once: written to the event log, and every wait wakes.
    pub fn publish(&self, kind: &'static str, to: Audience, data: Value) {
        self.push(Event { id: 0, kind, data, to, device: None });
    }

    /// A command for one device (`device`) of `user`.
    pub fn publish_command(&self, user: &str, device: &str, data: Value) {
        self.push(Event { id: 0, kind: "command", data, to: Audience::User(user.to_string()), device: Some(device.to_string()) });
    }

    fn push(&self, mut e: Event) {
        {
            let mut log = self.log();
            log.last += 1;
            e.id = log.last;
            log.events.push_back(e);
            while log.events.len() > EVENT_LOG {
                log.events.pop_front();
            }
        }
        self.bump();
    }

    /// A playlist of `owner` changed (or was deleted): its owner's streams hear.
    pub fn playlist_changed(&self, owner: &str, id: &str, deleted: bool) {
        self.publish("playlist", Audience::User(owner.to_string()), json!({ "id": id, "deleted": deleted }));
    }

    /// Someone's picture or name changed (encore.account): everyone signed in hears, since anyone may show them
    /// (their own other devices, People, a shared playlist's members).
    pub fn profile_changed(&self, username: &str) {
        self.publish("profile", Audience::Everyone, json!({ "username": username }));
    }

    /// The newest event's number (0: none yet).
    pub fn last_event(&self) -> u64 {
        self.log().last
    }

    /// The events after `after` that this user's stream (of `device`, if it said) may see.
    pub fn events_since(&self, after: u64, user: &str, device: Option<&str>) -> Since {
        let log = self.log();
        let first = log.events.front().map_or(log.last + 1, |e| e.id);
        if after > log.last || after + 1 < first {
            return Since::TooOld { last: log.last };
        }
        let events = log.events.iter().filter(|e| e.id > after && e.for_stream(user, device)).cloned().collect();
        Since::New { events, last: log.last }
    }

    /// An event number as sent (`id:`), with this run of the server in it.
    pub fn event_id(&self, n: u64) -> String {
        format!("{}-{n}", self.boot)
    }

    /// The number in an event id sent by this run of the server (None: another run's, or not one).
    pub fn parse_event_id(&self, id: &str) -> Option<u64> {
        let (boot, n) = id.trim().split_once('-')?;
        if boot != self.boot {
            return None;
        }
        n.parse().ok()
    }

    pub fn keepalive(&self) -> Duration {
        Duration::from_millis(self.keepalive_ms.load(Ordering::Relaxed).max(10))
    }

    /// How often streams send a keep-alive (20 s; the tests make it shorter).
    pub fn set_keepalive(&self, d: Duration) {
        self.keepalive_ms.store(d.as_millis() as u64, Ordering::Relaxed);
    }

    pub fn requests_every(&self) -> Duration {
        Duration::from_millis(self.requests_every_ms.load(Ordering::Relaxed).max(10))
    }

    /// How often the requests are looked at for `requests` events (3 s; the tests make it shorter).
    pub fn set_requests_every(&self, d: Duration) {
        self.requests_every_ms.store(d.as_millis() as u64, Ordering::Relaxed);
    }

    /// Count a new event stream of `user`. A stream from the same device replaces the older one (a phone that
    /// changed networks may leave one behind that only times out much later). None: too many open already.
    pub fn open_stream(&self, user: &str, device: Option<&str>) -> Option<StreamTicket> {
        let mut all = self.streams.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(d) = device {
            for s in all.iter().filter(|s| s.user == user && s.device.as_deref() == Some(d)) {
                s.close.notify_one();
            }
            all.retain(|s| !(s.user == user && s.device.as_deref() == Some(d)));
        }
        if all.len() >= MAX_ALL_STREAMS || all.iter().filter(|s| s.user == user).count() >= MAX_STREAMS {
            return None;
        }
        let id = self.stream_ids.fetch_add(1, Ordering::Relaxed);
        let close = Arc::new(tokio::sync::Notify::new());
        all.push(OpenStream { id, user: user.to_string(), device: device.map(String::from), close: close.clone() });
        Some(StreamTicket { live: self.streams.clone(), id, close })
    }

    /// Event streams open (of one user, or all).
    pub fn stream_count(&self, user: Option<&str>) -> usize {
        let all = self.streams.lock().unwrap_or_else(|e| e.into_inner());
        all.iter().filter(|s| user.is_none_or(|u| s.user == u)).count()
    }

    /// Stop every event stream (the server is stopping: they'd keep it waiting).
    pub fn close_streams(&self) {
        for s in self.streams.lock().unwrap_or_else(|e| e.into_inner()).iter() {
            s.close.notify_one();
        }
    }

    /// Call `check` now and after every change until it returns Some, or `secs` have passed (then it's called once
    /// more with `last = true`, and must answer).
    pub async fn wait<T>(&self, secs: u64, mut check: impl FnMut(&mut Inner, bool) -> Option<T>) -> T {
        let mut rx = self.tick.subscribe();
        let end = Instant::now() + Duration::from_secs(secs.min(25));
        loop {
            let last = Instant::now() >= end;
            if let Some(x) = check(&mut self.lock(), last) {
                return x;
            }
            if last {
                // check() must answer on the last call; keep looping defensively if it didn't
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
            let _ = tokio::time::timeout_at(end.into(), rx.changed()).await;
        }
    }
}
