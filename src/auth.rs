//! Users and login. Subsonic's token login (t = md5(password + salt)) needs the password itself, so passwords
//! are stored encrypted (AES-256-GCM) with a key kept in its own file next to the database, never in it.

use std::path::Path;

use aes_gcm::{
    Aes256Gcm, Key, Nonce,
    aead::{Aead, KeyInit},
};
use anyhow::{Context, Result, anyhow, bail};
use rand::RngCore;
use sha2::{Digest, Sha256};

use crate::db::{self, Db};

#[derive(Clone)]
pub struct Secrets {
    cipher: Aes256Gcm,
}

impl Secrets {
    /// Load the key from `<data>/secret.key`, creating it (owner-only on Unix) the first time.
    pub fn load_or_create(path: &Path) -> Result<Self> {
        let key = if path.exists() {
            let k = hex::decode(std::fs::read_to_string(path)?.trim()).context("secret.key")?;
            if k.len() != 32 {
                bail!("secret.key must hold 32 bytes");
            }
            k
        } else {
            let mut k = vec![0u8; 32];
            rand::thread_rng().fill_bytes(&mut k);
            crate::config::write_private(path, hex::encode(&k).as_bytes()).with_context(|| format!("writing {}", path.display()))?;
            k
        };
        Ok(Self { cipher: Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&key)) })
    }

    pub fn encrypt(&self, plain: &str) -> String {
        let mut nonce = [0u8; 12];
        rand::thread_rng().fill_bytes(&mut nonce);
        let ct = self.cipher.encrypt(Nonce::from_slice(&nonce), plain.as_bytes()).expect("encrypt");
        format!("{}:{}", hex::encode(nonce), hex::encode(ct))
    }

    pub fn decrypt(&self, enc: &str) -> Result<String> {
        let (n, c) = enc.split_once(':').ok_or_else(|| anyhow!("bad password record"))?;
        let pt = self
            .cipher
            .decrypt(Nonce::from_slice(&hex::decode(n)?), hex::decode(c)?.as_ref())
            .map_err(|_| anyhow!("password record can't be decrypted (wrong secret.key?)"))?;
        Ok(String::from_utf8(pt)?)
    }
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct User {
    pub id: String,
    pub name: String,
    pub password_enc: String,
    pub is_admin: bool,
    /// has its own library instead of sharing the server's (see `crate::shelf`)
    #[sqlx(default)]
    pub own_library: bool,
}

/// The columns of [`User`] (`u`: the table's name or alias).
pub const USER_COLS: &str = "id, name, password_enc, is_admin, library_mode = 'own' AS own_library";

/// A new account that shares the server's library.
pub async fn create_user(db: &Db, s: &Secrets, name: &str, password: &str, admin: bool) -> Result<String> {
    create_user_with(db, s, name, password, admin, false).await
}

/// A new account. `own_library`: it starts with an empty library of its own instead of sharing the server's.
pub async fn create_user_with(db: &Db, s: &Secrets, name: &str, password: &str, admin: bool, own_library: bool) -> Result<String> {
    let id = db::random_id();
    sqlx::query("INSERT INTO user (id, name, password_enc, is_admin, library_mode, created_at) VALUES (?, ?, ?, ?, ?, ?)")
        .bind(&id)
        .bind(name)
        .bind(s.encrypt(password))
        .bind(admin)
        .bind(if own_library { "own" } else { "shared" })
        .bind(db::now())
        .execute(db)
        .await?;
    Ok(id)
}

/// The first account (an admin), made only while there's no account at all: of two sent at once, only one is
/// made. None: someone has an account already.
pub async fn create_first_admin(db: &Db, s: &Secrets, name: &str, password: &str) -> Result<Option<String>> {
    let id = db::random_id();
    let r = sqlx::query(
        "INSERT INTO user (id, name, password_enc, is_admin, created_at) SELECT ?, ?, ?, 1, ? WHERE NOT EXISTS (SELECT 1 FROM user WHERE is_admin = 1)",
    )
    .bind(&id)
    .bind(name)
    .bind(s.encrypt(password))
    .bind(db::now())
    .execute(db)
    .await?;
    Ok((r.rows_affected() > 0).then_some(id))
}

/// A sign-in kept in memory (the Navidrome stand-in's token, Podium's cookie). It ends when the password it was made
/// with changes, whoever changes it (an app, Podium, `conductor user passwd`).
pub struct Session {
    pub user_id: String,
    pub expires: i64,
    pub password_enc: String,
}

pub async fn set_password(db: &Db, s: &Secrets, name: &str, password: &str) -> Result<bool> {
    let r =
        sqlx::query("UPDATE user SET password_enc = ? WHERE name = ?").bind(s.encrypt(password)).bind(name).execute(db).await?;
    Ok(r.rows_affected() > 0)
}

pub async fn user_by_name(db: &Db, name: &str) -> Result<Option<User>> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT {USER_COLS} FROM user WHERE name = ?"))).bind(name).fetch_optional(db).await?)
}

/// Wrong passwords, counted per user per address. Past the limit, that user is refused from that address until
/// the oldest wrong try is `THROTTLE_MS` old.
///
/// Several devices can have one address (a home, a proxy that isn't in `trusted_proxies`), so one that guesses there
/// mustn't lock out the rest:
/// - a device that has signed in as that user before has a count of its own, and the others' doesn't stop it. (A
///   right password can't simply be let in past the limit: that would tell someone guessing that it's right.)
/// - an old password isn't a guess: a device that still has the one from before a change isn't counted at all.
///
/// What it keeps has a ceiling, whatever is sent: names are kept as a hash, and each table has a size. A full
/// table never lets go of a real account's block: more addresses are then counted together, per account.
#[derive(Default)]
pub struct Throttle(std::sync::Mutex<Fails>);

/// Who is signing in (`jam::asker`): their address, and a hash of what tells their device from others there.
#[derive(Default)]
pub struct Asker {
    pub ip: String,
    device: FailKey,
}

impl Asker {
    pub fn new(ip: String, device: &str) -> Self {
        Self { ip, device: short_hash(device) }
    }
}

pub const THROTTLE_MS: i64 = 15 * 60_000;
/// Wrong tries allowed per 15 minutes on the admin page, and from apps (which retry more on their own).
pub const ADMIN_TRIES: usize = 10;
pub const APP_TRIES: usize = 30;
/// Entries each table keeps, and tries each entry does (no limit is higher than APP_TRIES).
const THROTTLE_ENTRIES: usize = 10_000;
const THROTTLE_KEPT: usize = APP_TRIES;
/// Devices remembered for each account (the one heard from longest ago makes room). Each may try as often as an
/// address, so this is also how much more someone could guess who can pass for all of them.
const THROTTLE_DEVICES: usize = 20;

/// The largest sign-in (a name and a password as JSON), in bytes.
pub const LOGIN_BODY: usize = 16 << 10;

type FailKey = [u8; 16];

#[derive(Default)]
struct Fails {
    /// accounts that exist, per address
    accounts: std::collections::HashMap<FailKey, Vec<i64>>,
    /// once `accounts` is full: an account's tries from every address that isn't in it (one entry an account)
    rest: std::collections::HashMap<FailKey, Vec<i64>>,
    /// names nobody has, and API keys that aren't valid: counted too, so the answers don't tell which names exist,
    /// but there's nothing to guess, so these can go when there are too many
    others: std::collections::HashMap<FailKey, Vec<i64>>,
    swept_ms: i64,
    /// devices that signed in rightly, per account, each with its own wrong tries since; the last heard from last
    devices: std::collections::HashMap<FailKey, Vec<(FailKey, Vec<i64>)>>,
    /// user id → the password last signed in with and the one before it, both as the database keeps them
    passwords: std::collections::HashMap<String, (String, Option<String>)>,
}

fn short_hash(s: &str) -> FailKey {
    Sha256::digest(s.as_bytes())[..16].try_into().expect("16 bytes")
}

fn count_try(v: &mut Vec<i64>, now: i64) {
    if v.len() >= THROTTLE_KEPT {
        v.remove(0);
    }
    v.push(now);
}

impl Throttle {
    fn key(scope: &str, ip: &str, user: &str) -> FailKey {
        // one home (or one stranger) has a whole /64 of IPv6 addresses to choose from: they count as one
        let ip = match ip.parse() {
            Ok(std::net::IpAddr::V6(a)) if a.to_ipv4_mapped().is_none() => {
                let s = a.segments();
                format!("{:x}:{:x}:{:x}:{:x}::", s[0], s[1], s[2], s[3])
            }
            _ => ip.to_string(),
        };
        short_hash(&format!("{scope}\n{ip}\n{}", user.to_lowercase()))
    }
    fn lock(&self) -> std::sync::MutexGuard<'_, Fails> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn blocked(&self, scope: &str, from: &Asker, user: &str, max: usize) -> bool {
        let (now, key, any) = (db::now_ms(), Self::key(scope, &from.ip, user), Self::key(scope, "*", user));
        let g = self.lock();
        let known = g.devices.get(&any).and_then(|d| d.iter().find(|(d, _)| *d == from.device)).map(|(_, v)| v);
        let v = known.or_else(|| g.accounts.get(&key)).or_else(|| g.others.get(&key)).or_else(|| g.rest.get(&any));
        v.is_some_and(|v| v.iter().filter(|t| now - **t < THROTTLE_MS).count() >= max)
    }
    /// `real`: there is such an account.
    pub fn failed(&self, scope: &str, from: &Asker, user: &str, real: bool) {
        let (now, key, any) = (db::now_ms(), Self::key(scope, &from.ip, user), Self::key(scope, "*", user));
        let mut g = self.lock();
        let g = &mut *g;
        if let Some((_, v)) = g.devices.get_mut(&any).and_then(|d| d.iter_mut().find(|(d, _)| *d == from.device)) {
            return count_try(v, now);
        }
        let over = |v: &Vec<i64>| v.last().is_none_or(|t| now - t >= THROTTLE_MS);
        if !real {
            if g.others.len() >= THROTTLE_ENTRIES && !g.others.contains_key(&key) {
                g.others.clear();
            }
            return count_try(g.others.entry(key).or_default(), now);
        }
        if g.accounts.len() >= THROTTLE_ENTRIES && !g.accounts.contains_key(&key) {
            // (looked through once a second at most: it's a long list, and whoever fills it asks often)
            if now - g.swept_ms >= 1000 {
                g.swept_ms = now;
                g.accounts.retain(|_, v| !over(v));
                g.rest.retain(|_, v| !over(v));
            }
            if g.accounts.len() >= THROTTLE_ENTRIES {
                return count_try(g.rest.entry(any).or_default(), now);
            }
        }
        count_try(g.accounts.entry(key).or_default(), now)
    }
    /// A wrong password for the account `name`: counted, unless it's the one from before a change. `fits`: would this
    /// sign-in have been right with that password?
    pub async fn wrong(&self, db: &Db, s: &Secrets, scope: &str, from: &Asker, name: &str, fits: impl Fn(&str) -> bool) {
        let user = user_by_name(db, name).await;
        if let Ok(Some(u)) = &user {
            let old: Vec<String> = match self.lock().passwords.get(&u.id) {
                Some((last, before)) => before.iter().chain((*last != u.password_enc).then_some(last)).cloned().collect(),
                None => vec![],
            };
            if old.iter().any(|enc| s.decrypt(enc).is_ok_and(|p| fits(&p))) {
                return;
            }
        }
        self.failed(scope, from, name, user.map_or(true, |u| u.is_some()));
    }

    /// A right password: this device has its own count from now on, starting at none. (The address's stays: someone
    /// guessing from the same one would otherwise start anew each time the account's own devices ask for something.)
    pub fn passed(&self, scope: &str, from: &Asker, u: &User) {
        let mut g = self.lock();
        let d = g.devices.entry(Self::key(scope, "*", &u.name)).or_default();
        match d.iter().position(|(d, _)| *d == from.device) {
            Some(i) => d[i..].rotate_left(1),
            None => {
                if d.len() >= THROTTLE_DEVICES {
                    d.remove(0);
                }
                d.push((from.device, vec![]));
            }
        }
        if let Some((_, v)) = d.last_mut() {
            v.clear();
        }
        match g.passwords.get_mut(&u.id) {
            Some((last, before)) if *last != u.password_enc => *before = Some(std::mem::replace(last, u.password_enc.clone())),
            Some(_) => {}
            None => {
                g.passwords.insert(u.id.clone(), (u.password_enc.clone(), None));
            }
        }
    }
    #[cfg(test)]
    fn bytes(&self) -> usize {
        let g = self.lock();
        let tables = [&g.accounts, &g.rest, &g.others].into_iter().flat_map(|m| m.iter());
        let devices = g.devices.values().flatten().map(|(k, v)| (k, v));
        tables.chain(devices).map(|(k, v)| k.len() + v.capacity() * 8 + 48).sum()
    }
}

/// The user, if this is their password (for sign-ins that send the password itself).
pub async fn verify_password(db: &Db, s: &Secrets, name: &str, password: &str) -> Result<Option<User>> {
    let Some(u) = user_by_name(db, name).await? else { return Ok(None) };
    let real = s.decrypt(&u.password_enc)?;
    Ok(if constant_eq(&real, password) { Some(u) } else { None })
}

pub async fn user_count(db: &Db) -> Result<i64> {
    Ok(sqlx::query_scalar("SELECT COUNT(*) FROM user").fetch_one(db).await?)
}

/// Admins. With none, the first one can still be made (from the environment, /setup or Prelude), even when a
/// service's own account (AudioMuse's, which Prelude makes) is already there.
pub async fn admin_count(db: &Db) -> Result<i64> {
    Ok(sqlx::query_scalar("SELECT COUNT(*) FROM user WHERE is_admin = 1").fetch_one(db).await?)
}

/// A new API key for a user (OpenSubsonic apiKeyAuthentication). Only its hash is stored.
pub async fn create_api_key(db: &Db, user: &str, label: &str) -> Result<String> {
    let u = user_by_name(db, user).await?.ok_or_else(|| anyhow!("no user {user}"))?;
    let mut b = [0u8; 24];
    rand::thread_rng().fill_bytes(&mut b);
    let key = format!("enc_{}", hex::encode(b));
    sqlx::query("INSERT INTO api_key (hash, user_id, label, created_at) VALUES (?, ?, ?, ?)")
        .bind(sha256(&key))
        .bind(&u.id)
        .bind(label)
        .bind(db::now())
        .execute(db)
        .await?;
    Ok(key)
}

/// How much of a key's hash names it in lists: enough to tell a user's keys apart, and no use for signing in.
const KEY_ID: usize = 12;

/// An API key as its owner sees it: the key itself isn't kept.
#[derive(Debug, sqlx::FromRow)]
pub struct ApiKey {
    pub id: String,
    pub label: String,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
}

impl ApiKey {
    pub fn json(&self) -> serde_json::Value {
        let mut v = serde_json::json!({ "id": self.id, "label": self.label, "created": db::iso(self.created_at) });
        if let Some(t) = self.last_used_at {
            v["lastUsed"] = db::iso(t).into();
        }
        v
    }
}

pub async fn api_keys(db: &Db, user_id: &str) -> Result<Vec<ApiKey>> {
    Ok(sqlx::query_as("SELECT substr(hash, 1, ?) AS id, label, created_at, last_used_at FROM api_key WHERE user_id = ? ORDER BY created_at, rowid")
        .bind(KEY_ID as i64)
        .bind(user_id)
        .fetch_all(db)
        .await?)
}

/// Removes one of a user's keys: apps that sign in with it can't any more. False: they have no such key.
pub async fn delete_api_key(db: &Db, user_id: &str, id: &str) -> Result<bool> {
    let r = sqlx::query("DELETE FROM api_key WHERE user_id = ? AND substr(hash, 1, ?) = ?")
        .bind(user_id)
        .bind(KEY_ID as i64)
        .bind(id)
        .execute(db)
        .await?;
    Ok(r.rows_affected() > 0)
}

pub fn sha256(s: &str) -> String {
    hex::encode(Sha256::digest(s.as_bytes()))
}

/// Why a login failed, as Subsonic error codes.
#[derive(Debug, PartialEq)]
pub enum LoginError {
    Missing,     // 10
    Wrong,       // 40
    BothMethods, // 43
    InvalidKey,  // 44
}

#[derive(Clone, Copy)]
pub struct Credentials<'a> {
    pub u: Option<&'a str>,
    pub p: Option<&'a str>,
    pub t: Option<&'a str>,
    pub s: Option<&'a str>,
    pub api_key: Option<&'a str>,
}

impl Credentials<'_> {
    /// Is this the sign-in of someone whose password is `password`? None: neither a token nor a password was sent.
    pub fn fits(&self, password: &str) -> Option<bool> {
        match (self.t, self.s, self.p) {
            (Some(t), Some(s), _) => Some(constant_eq(&format!("{:x}", md5::compute(format!("{password}{s}"))), &t.to_ascii_lowercase())),
            (_, _, Some(p)) => {
                let p = match p.strip_prefix("enc:") {
                    Some(h) => hex::decode(h).ok().and_then(|b| String::from_utf8(b).ok()).unwrap_or_default(),
                    None => p.to_string(),
                };
                Some(constant_eq(&p, password))
            }
            _ => None,
        }
    }
}

pub async fn login(db: &Db, secrets: &Secrets, c: Credentials<'_>) -> Result<User, LoginError> {
    if let Some(key) = c.api_key {
        if c.u.is_some() || c.p.is_some() || c.t.is_some() {
            return Err(LoginError::BothMethods);
        }
        let h = sha256(key);
        let u: Option<User> = sqlx::query_as(
            "SELECT u.id, u.name, u.password_enc, u.is_admin, u.library_mode = 'own' AS own_library
               FROM api_key k JOIN user u ON u.id = k.user_id WHERE k.hash = ?",
        )
        .bind(&h)
        .fetch_optional(db)
        .await
        .map_err(|_| LoginError::InvalidKey)?;
        let u = u.ok_or(LoginError::InvalidKey)?;
        let _ = sqlx::query("UPDATE api_key SET last_used_at = ? WHERE hash = ?").bind(db::now()).bind(&h).execute(db).await;
        return Ok(u);
    }
    let name = c.u.ok_or(LoginError::Missing)?;
    let user = user_by_name(db, name).await.ok().flatten().ok_or(LoginError::Wrong)?;
    let password = secrets.decrypt(&user.password_enc).map_err(|_| LoginError::Wrong)?;
    let ok = c.fits(&password).ok_or(LoginError::Missing)?;
    if ok { Ok(user) } else { Err(LoginError::Wrong) }
}

pub(crate) fn constant_eq(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(ip: impl ToString) -> Asker {
        Asker::new(ip.to_string(), "")
    }

    #[test]
    fn a_device_that_signed_in_isnt_locked_out_by_others_at_its_address() {
        let t = Throttle::default();
        let at = |d: &str| Asker::new("172.30.0.1".into(), d);
        let user = |enc: &str| User { id: "u1".into(), name: "Owner".into(), password_enc: enc.into(), is_admin: true, own_library: false };
        t.passed("app", &at("phone"), &user("a"));
        for _ in 0..APP_TRIES {
            assert!(!t.blocked("app", &at("stranger"), "owner", APP_TRIES));
            t.failed("app", &at("stranger"), "owner", true);
            t.passed("app", &at("phone"), &user("a")); // (its own requests don't give the stranger more tries)
        }
        assert!(t.blocked("app", &at("stranger"), "owner", APP_TRIES) && t.blocked("app", &at("another"), "owner", APP_TRIES));
        assert!(!t.blocked("app", &at("phone"), "owner", APP_TRIES));
        // passing for the phone gives no more than the same number again
        for _ in 0..APP_TRIES {
            t.failed("app", &at("phone"), "owner", true);
        }
        assert!(t.blocked("app", &at("phone"), "owner", APP_TRIES));
        // only so many are remembered
        for i in 0..500 {
            t.passed("app", &at(&format!("d{i}")), &user("a"));
        }
        assert!(t.bytes() < 1 << 20);
        assert!(!t.blocked("app", &at("d499"), "owner", APP_TRIES) && t.blocked("app", &at("d0"), "owner", APP_TRIES));
    }

    #[test]
    fn a_flood_of_wrong_sign_ins_stays_small_and_pushes_out_no_block() {
        let t = Throttle::default();
        for _ in 0..APP_TRIES {
            t.failed("app", &at("192.0.2.1"), "owner", true);
        }
        assert!(t.blocked("app", &at("192.0.2.1"), "owner", APP_TRIES));
        // names nobody has, some of them huge
        for i in 0..25_000 {
            let long = if i % 100 == 0 { 100_000 } else { 0 };
            t.failed("app", &at("192.0.2.1"), &format!("{i}{}", "x".repeat(long)), false);
        }
        assert!(t.bytes() < 8 << 20, "{} bytes", t.bytes());
        assert!(t.blocked("app", &at("192.0.2.1"), "owner", APP_TRIES), "a real block was pushed out by made-up names");
        // a real name, from ever more addresses
        for i in 0..25_000u32 {
            t.failed("app", &at(std::net::Ipv4Addr::from(0x0a00_0000 + i).to_string()), "owner", true);
        }
        assert!(t.bytes() < 8 << 20, "{} bytes", t.bytes());
        assert!(t.blocked("app", &at("192.0.2.1"), "owner", APP_TRIES), "a real block was pushed out by many addresses");
        // past what is kept, new addresses are counted together: no unlimited tries that way
        assert!(t.blocked("app", &at("198.51.100.1"), "owner", APP_TRIES));
        // the one it's not about isn't refused
        assert!(!t.blocked("app", &at("198.51.100.1"), "someone", APP_TRIES));
    }

    #[test]
    fn one_ipv6_network_counts_as_one_address() {
        let t = Throttle::default();
        for i in 0..APP_TRIES {
            t.failed("app", &at(format!("2001:db8:1:2::{i:x}")), "owner", true);
        }
        assert!(t.blocked("app", &at("2001:db8:1:2:aaaa::1"), "owner", APP_TRIES));
        assert!(!t.blocked("app", &at("2001:db8:1:3::1"), "owner", APP_TRIES));
    }
}
