//! Prelude, the setup wizard: scripted answers for every path (the VPN choices included), `--yes` with flags, and
//! secrets kept out of config.toml and off the screen.

use std::{
    io::Cursor,
    path::{Path, PathBuf},
};

use conductor::prelude::{
    self,
    drives::Drive,
    ui::{Auto, Term},
};
use serde_json::{Value, json};

/// A stand-in HTTP service: path → JSON (404 when None).
async fn stand_in(answer: impl Fn(&str) -> Option<Value> + Clone + Send + Sync + 'static) -> String {
    serve_on(tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap(), answer)
}

fn serve_on(l: tokio::net::TcpListener, answer: impl Fn(&str) -> Option<Value> + Clone + Send + Sync + 'static) -> String {
    use axum::{extract::Request, response::IntoResponse};
    let base = format!("http://{}", l.local_addr().unwrap());
    let app = axum::Router::new().fallback(move |req: Request| {
        let answer = answer.clone();
        async move {
            match answer(req.uri().path()) {
                Some(v) => axum::Json(v).into_response(),
                None => (axum::http::StatusCode::NOT_FOUND, "{}").into_response(),
            }
        }
    });
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    base
}

/// The services the wizard talks to: slskd, the VPN check (an exit address) and "this computer's" address.
async fn services() -> String {
    stand_in(|p| match p {
        "/api/v0/application" => Some(json!({ "server": { "isLoggedIn": true }, "version": { "current": "0.22.0" } })),
        "/check" => Some(json!({ "public_ip": "10.64.0.9", "country": "Iceland" })),
        "/home" => Some(json!({ "ip": "198.51.100.3" })),
        "/ip" => Some(json!({ "ip": "203.0.113.77", "country": "Sweden" })), // what a proxy shows
        _ => None,
    })
    .await
}

/// A stand-in proxy: whatever it's asked through it, it answers with "its" address.
async fn proxy() -> String {
    stand_in(|_| Some(json!({ "ip": "203.0.113.77", "country": "Sweden" }))).await
}

struct Place {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    music: PathBuf,
    config: PathBuf,
}

/// A music folder with two "songs" and a settings file that points the address checks at the stand-in.
fn place(base: &str) -> Place {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let music = root.join("music/Alpha");
    std::fs::create_dir_all(&music).unwrap();
    std::fs::write(music.join("01.flac"), b"x").unwrap();
    std::fs::write(music.join("02.mp3"), b"x").unwrap();
    let config = root.join("data/config.toml");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(&config, format!("vpn_ip_url = \"{base}/home\"\n")).unwrap();
    Place { _tmp: tmp, music: root.join("music"), config, root }
}

async fn scripted(config: &Path, args: &[&str], lines: &[&str]) -> String {
    // no drives to look at: this computer's own aren't part of the tests
    scripted_with(config, args, lines, vec![]).await
}

async fn scripted_with(config: &Path, args: &[&str], lines: &[&str], drives: Vec<Drive>) -> String {
    let input = lines.join("\n") + "\n";
    let mut out = Vec::new();
    {
        let mut ui = Term { input: Cursor::new(input.into_bytes()), out: &mut out, hide: false };
        prelude::run_with(Some(config.to_path_buf()), args, &mut ui, Some(drives)).await.unwrap();
    }
    String::from_utf8(out).unwrap()
}

fn read(p: &Path) -> String {
    std::fs::read_to_string(p).unwrap_or_default()
}

#[cfg(unix)]
fn private(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).unwrap().permissions().mode() & 0o077 == 0
}
#[cfg(not(unix))]
fn private(_: &Path) -> bool {
    true
}

#[tokio::test]
async fn every_step_in_a_terminal() {
    let base = services().await;
    let p = place(&base);
    let data = p.root.join("data");
    let out = scripted(
        &p.config,
        &[],
        &[
            "1",                                // everything
            p.music.to_str().unwrap(), "", "", // music folder, no sentinel, no more folders
            data.to_str().unwrap(), "127.0.0.1:45931", // data folder, address
            "me", "secret12", "secret12",      // the admin
            "2", &base, "the-slskd-key", p.root.join("dl").to_str().unwrap(), // my own slskd
            "1", &format!("{base}/check"), "", "y", // already behind a VPN; the kill switch
            "", "n", "n", "", "", "", "n", "n", // no other services (Enter: "No"), no AI
            "",                                // not on a domain now
            "", "", "",                        // nothing to import
            "4", "n",                          // no service; no scan now
        ],
    )
    .await;
    assert!(out.contains("✓ 2 songs"), "{out}");
    assert!(out.contains("✓ slskd answers: version 0.22.0, on Soulseek"), "{out}");
    assert!(out.contains("✓ the VPN works") && out.contains("Iceland"), "{out}");
    assert!(out.contains("✓ me can sign in"), "{out}");
    assert!(!out.contains("the-slskd-key") && !out.contains("10.64.0.9") && !out.contains("198.51.100.3"), "no secrets or addresses shown");
    let cfg = read(&p.config);
    assert!(cfg.contains("vpn = \"existing\"") && cfg.contains("downloads_require_vpn = true") && cfg.contains("listen = \"127.0.0.1:45931\""), "{cfg}");
    assert!(!cfg.contains("the-slskd-key"), "secrets aren't in config.toml");
    let secrets = p.config.with_file_name("secrets.toml");
    assert!(read(&secrets).contains("slskd_api_key = \"the-slskd-key\""));
    assert!(private(&secrets));
    // Conductor reads both together
    let c = conductor::config::Config::load(Some(p.config.clone())).unwrap();
    assert_eq!((c.slskd_api_key.as_deref(), c.libraries.len(), c.vpn.as_str()), (Some("the-slskd-key"), 1, "existing"));
    let db = conductor::db::open(&data.join("conductor.db")).await.unwrap();
    let admins: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM user WHERE is_admin = 1").fetch_one(&db).await.unwrap();
    assert_eq!(admins, 1);
}

#[tokio::test]
async fn each_vpn_choice_again_later() {
    let base = services().await;
    let p = place(&base);
    // a proxy
    let proxy = proxy().await;
    let out = scripted(&p.config, &["vpn"], &["3", &proxy, "n", "y"]).await;
    assert!(out.contains("✓ the VPN works") && out.contains("Sweden"), "{out}");
    assert!(read(&p.config).contains("vpn = \"proxy\""));
    assert!(read(&p.config.with_file_name("secrets.toml")).contains(&format!("proxy = \"{proxy}\"")));
    // no VPN
    scripted(&p.config, &["vpn"], &["4"]).await;
    let cfg = read(&p.config);
    assert!(cfg.contains("vpn = \"none\"") && cfg.contains("downloads_require_vpn = false"), "{cfg}");
    // already behind one, but the check says it isn't (the same address as this computer's)
    let same = stand_in(|path| (path == "/check" || path == "/home").then(|| json!({ "ip": "198.51.100.3" }))).await;
    std::fs::write(&p.config, format!("vpn_ip_url = \"{same}/home\"\n")).unwrap();
    let out = scripted(&p.config, &["vpn"], &["1", &format!("{same}/check"), "", "y"]).await;
    assert!(out.contains("✗ downloads would use this computer's own address"), "{out}");
    // set one up: Linux with Docker only (on Windows Prelude says so and sets nothing up)
    if cfg!(windows) {
        return;
    }
    // a WireGuard .conf (a fake one), written but not started
    let conf = p.root.join("fake.conf");
    std::fs::write(&conf, "[Interface]\nPrivateKey = TestOnlyPrivateKeyNotReal00000000000000000=\nAddress = 10.2.0.2/32\n[Peer]\nPublicKey = TestOnlyPublicKeyNotReal000000000000000000=\nEndpoint = 127.0.0.1:51820\n").unwrap();
    let out = scripted(
        &p.config,
        &["vpn"],
        &["2", "1", conf.to_str().unwrap(), "n", "someone", "soulseek-pw", p.root.join("dl").to_str().unwrap(), "n", "y"],
    )
    .await;
    assert!(out.contains("✓ written"), "{out}");
    assert!(!out.contains("TestOnlyPrivateKey") && !out.contains("soulseek-pw"), "{out}");
    let dir = p.root.join("data/services");
    assert!(read(&dir.join("vpn.env")).contains("WIREGUARD_PRIVATE_KEY=TestOnlyPrivateKeyNotReal"));
    assert!(private(&dir.join("vpn.env")) && private(&dir.join("slskd/slskd.yml")) && private(&dir.join("gluetun/auth/config.toml")));
    let cfg = read(&p.config);
    assert!(cfg.contains("vpn = \"gluetun\"") && cfg.contains("vpn_check_url = \"http://127.0.0.1:") && !cfg.contains("TestOnly"), "{cfg}");
    let c = conductor::config::Config::load(Some(p.config.clone())).unwrap();
    assert_eq!(c.slskd_api_key.as_ref().map(|k| k.len()), Some(64), "a key made for slskd");
    assert!(read(&dir.join("slskd/slskd.yml")).contains(c.slskd_api_key.as_deref().unwrap()), "slskd knows the same key");
    assert!(read(&dir.join("gluetun/auth/config.toml")).contains(c.vpn_check_key.as_deref().unwrap()));
    if prelude::gluetun::has_docker() {
        prelude::gluetun::validate(&dir).expect("docker compose accepts the file");
    }
}

#[tokio::test]
async fn yes_mode_from_flags() {
    let base = services().await;
    let p = place(&base);
    let conf = p.root.join("fake.conf");
    std::fs::write(&conf, "[Interface]\nPrivateKey = FlagTestPrivateKey000000000000000000000000=\nAddress = 10.9.0.2/32\n[Peer]\nPublicKey = FlagTestPublicKey0000000000000000000000000=\nEndpoint = 127.0.0.1:51820\n").unwrap();
    let mut out = Vec::new();
    let dl = p.root.join("dl");
    let data = p.root.join("data");
    let args = [
        "--yes", "--music", p.music.to_str().unwrap(), "--data", data.to_str().unwrap(), "--listen", "127.0.0.1:45932", "--vpn", "wireguard", "--wg-conf", conf.to_str().unwrap(),
        "--slsk-user", "someone", "--slsk-pass", "pw-from-flag", "--downloads-dir", dl.to_str().unwrap(), "--require-vpn",
    ];
    {
        let mut ui = Auto { out: &mut out };
        prelude::run(Some(p.config.clone()), &args, &mut ui).await.unwrap();
    }
    let out = String::from_utf8(out).unwrap();
    assert!(!out.contains("FlagTestPrivateKey") && !out.contains("pw-from-flag"), "{out}");
    let c = conductor::config::Config::load(Some(p.config.clone())).unwrap();
    // a VPN set up with Docker is Linux-only: on Windows Prelude leaves it off (the kill switch still asked for)
    let made = if cfg!(windows) { "none" } else { "gluetun" };
    assert_eq!((c.vpn.as_str(), c.downloads_require_vpn, c.libraries.len()), (made, true, 1));
    if !cfg!(windows) {
        assert!(c.slskd_url.as_deref().unwrap().starts_with("http://127.0.0.1:"));
        assert!(read(&p.root.join("data/services/downloads.yml")).contains("network_mode: service:gluetun"));
    }
    // and a proxy, the same way
    let px = proxy().await;
    let mut out = Vec::new();
    {
        let mut ui = Auto { out: &mut out };
        prelude::run(Some(p.config.clone()), &["--yes", "vpn", "--vpn", "proxy", "--proxy", &px], &mut ui).await.unwrap();
    }
    let c = conductor::config::Config::load(Some(p.config.clone())).unwrap();
    assert_eq!((c.vpn.as_str(), c.proxy.as_deref()), ("proxy", Some(px.as_str())));
    assert!(String::from_utf8(out).unwrap().contains("✓ the VPN works"));
}

#[tokio::test]
async fn downloader_container_on_its_own() {
    let base = services().await;
    let p = place(&base);
    let dl = p.root.join("dl");
    let data = p.root.join("data");
    let mut out = Vec::new();
    let args = [
        "--yes", "--music", p.music.to_str().unwrap(), "--data", data.to_str().unwrap(), "--listen", "127.0.0.1:45933", "--downloads", "docker",
        "--slsk-user", "someone", "--slsk-pass", "pw-alone", "--downloads-dir", dl.to_str().unwrap(),
    ];
    {
        let mut ui = Auto { out: &mut out };
        prelude::run(Some(p.config.clone()), &args, &mut ui).await.unwrap();
    }
    let out = String::from_utf8(out).unwrap();
    assert!(out.contains("✓ written") && !out.contains("pw-alone"), "{out}");
    let dir = data.join("services");
    let compose = read(&dir.join("downloads.yml"));
    assert!(compose.contains("conductor-slskd") && !compose.contains("gluetun"), "{compose}");
    assert!(!dir.join("vpn.env").exists());
    assert!(private(&dir.join("slskd/slskd.yml")));
    let c = conductor::config::Config::load(Some(p.config.clone())).unwrap();
    assert_eq!((c.vpn.as_str(), c.downloads_require_vpn), ("none", false));
    assert!(c.slskd_url.as_deref().unwrap().starts_with("http://127.0.0.1:"));
    assert!(read(&dir.join("slskd/slskd.yml")).contains(c.slskd_api_key.as_deref().unwrap()), "slskd knows the key");
    assert!(c.catalog, "with a downloader, songs you don't have show");
    if prelude::gluetun::has_docker() && !cfg!(windows) {
        prelude::gluetun::validate(&dir).expect("docker compose accepts the file");
    }

    // and without downloads, nothing that can't be played shows
    let mut out = Vec::new();
    {
        let mut ui = Auto { out: &mut out };
        prelude::run(Some(p.config.clone()), &["--yes", "downloads", "--no-downloads"], &mut ui).await.unwrap();
    }
    let c = conductor::config::Config::load(Some(p.config.clone())).unwrap();
    assert!(c.slskd_url.is_none() && !c.catalog);
}

#[tokio::test]
async fn docker_file_uses_the_same_settings() {
    if cfg!(windows) {
        return; // the Docker choice is for Linux
    }
    let base = services().await;
    let p = place(&base);
    let data = p.root.join("data");
    let mut out = Vec::new();
    let args = ["--yes", "--music", p.music.to_str().unwrap(), "--data", data.to_str().unwrap(), "--listen", "127.0.0.1:45934", "--service", "docker"];
    {
        let mut ui = Auto { out: &mut out };
        prelude::run(Some(p.config.clone()), &args, &mut ui).await.unwrap();
    }
    let compose = p.config.with_file_name("conductor-compose.yml");
    let text = read(&compose);
    assert!(text.contains("ghcr.io/d-safro/conductor:latest") && text.contains("network_mode: host"), "{text}");
    let music = p.music.to_str().unwrap();
    assert!(text.contains(&format!("\"{music}:{music}")), "the music at the same place: {text}");
    assert!(text.contains(&format!("CONDUCTOR_CONFIG: \"{}\"", p.config.display())), "{text}");
    assert!(text.contains("      TZ: \"${TZ:-"), "the time zone: {text}");
    if prelude::gluetun::has_docker() {
        let ok = std::process::Command::new("docker").args(["compose", "-f"]).arg(&compose).args(["config", "-q"]).status().unwrap().success();
        assert!(ok, "docker compose accepts it");
    }
}

#[tokio::test]
async fn sets_up_the_whole_music_lab() {
    let base = services().await;
    let p = place(&base);
    let data = p.root.join("data");
    let dl = p.root.join("dl");
    let mut out = Vec::new();
    let args = [
        "--yes", "--music", p.music.to_str().unwrap(), "--data", data.to_str().unwrap(), "--listen", "0.0.0.0:45935",
        "--downloads", "docker", "--slsk-user", "someone", "--slsk-pass", "pw-lab", "--downloads-dir", dl.to_str().unwrap(),
        "--docker", "lidarr,audiomuse,pitch,metronome,ai", "--ai",
    ];
    {
        let mut ui = Auto { out: &mut out };
        prelude::run(Some(p.config.clone()), &args, &mut ui).await.unwrap();
    }
    let out = String::from_utf8(out).unwrap();
    assert!(!out.contains("pw-lab"), "{out}");
    assert!(out.contains("your 2 songs") && out.contains("its limit: 768 MB"), "Pitch's memory fits the library: {out}");
    let dir = data.join("services");
    let main = read(&dir.join("compose.yml"));
    for part in ["downloads", "lidarr", "audiomuse", "pitch", "metronome", "ai"] {
        assert!(main.contains(&format!("- {part}.yml")), "{part} in {main}");
    }
    assert!(dir.join("pitch/song_id.py").is_file() && dir.join("metronome/mix_analyzer.py").is_file() && dir.join("voice/dj_voice.py").is_file());
    assert!(private(&dir.join("lidarr.env")) && private(&dir.join("audiomuse.env")));
    let c = conductor::config::Config::load(Some(p.config.clone())).unwrap();
    let local = |u: &Option<String>| u.as_deref().is_some_and(|u| u.starts_with("http://127.0.0.1:"));
    assert!(local(&c.slskd_url) && local(&c.lidarr_url) && local(&c.audiomuse_url) && local(&c.songid_url) && local(&c.ollama_url) && local(&c.dj_voice_url), "{c:?}");
    assert!(read(&dir.join("lidarr.env")).contains(c.lidarr_api_key.as_deref().unwrap()), "Lidarr and Conductor share its key");
    let am = read(&dir.join("audiomuse.env"));
    assert!(am.contains(&format!("API_TOKEN={}", c.audiomuse_token.as_deref().unwrap())) && am.contains("NAVIDROME_URL=http://host.docker.internal:45935"), "{am}");
    assert_eq!(c.mixinfo_dir.as_deref(), Some(data.join("mixinfo").as_path()));
    // AudioMuse reads the library with its own account, not an admin, and its password works
    let pass = am.lines().find_map(|l| l.strip_prefix("NAVIDROME_PASSWORD=")).unwrap().to_string();
    let db = conductor::db::open(&data.join("conductor.db")).await.unwrap();
    let secrets = conductor::auth::Secrets::load_or_create(&data.join("secret.key")).unwrap();
    let u = conductor::auth::verify_password(&db, &secrets, "audiomuse", &pass).await.unwrap().expect("its account");
    assert!(!u.is_admin);
    // every port its own
    let ports: Vec<u16> = [&c.slskd_url, &c.lidarr_url, &c.audiomuse_url, &c.songid_url, &c.dj_voice_url]
        .iter()
        .map(|u| u.as_deref().unwrap().rsplit(':').next().unwrap().parse().unwrap())
        .collect();
    let mut uniq = ports.clone();
    uniq.sort();
    uniq.dedup();
    assert_eq!(uniq.len(), ports.len(), "{ports:?}");
    if prelude::gluetun::has_docker() && !cfg!(windows) {
        prelude::stack::validate(&dir).expect("docker compose accepts it all");
    }

    // and taking one out again leaves the rest
    let mut out = Vec::new();
    {
        let mut ui = Auto { out: &mut out };
        prelude::run(Some(p.config.clone()), &["--yes", "services", "--docker", "lidarr,audiomuse,metronome,ai", "--ai"], &mut ui).await.unwrap();
    }
    let main = read(&dir.join("compose.yml"));
    assert!(!main.contains("pitch.yml") && main.contains("lidarr.yml") && main.contains("downloads.yml"), "{main}");
    let c = conductor::config::Config::load(Some(p.config.clone())).unwrap();
    assert!(c.songid_url.is_none());
}

async fn yes(config: &Path, args: &[&str]) -> String {
    yes_with(config, args, vec![]).await
}

async fn yes_with(config: &Path, args: &[&str], drives: Vec<Drive>) -> String {
    let mut out = Vec::new();
    {
        let mut ui = Auto { out: &mut out };
        prelude::run_with(Some(config.to_path_buf()), args, &mut ui, Some(drives)).await.unwrap();
    }
    String::from_utf8(out).unwrap()
}

/// The music step again: each folder's name and settings stay (they were made up anew: "Music", "Music 2").
#[tokio::test]
async fn the_music_step_again_keeps_the_folders_names() {
    let base = services().await;
    let p = place(&base);
    let (dl, new) = (p.root.join("dl"), p.root.join("new"));
    for d in [&dl, &new] {
        std::fs::create_dir_all(d).unwrap();
        std::fs::write(d.join("b.mp3"), b"x").unwrap();
    }
    let before = format!(
        "import_library = \"Downloads\"\n[[libraries]]\nname = \"Main\"\npath = {:?}\nscan_threads = 4\n[[libraries]]\nname = \"Downloads\"\npath = {:?}\n",
        p.music, dl
    );
    let libs = || -> Vec<(String, PathBuf, Option<usize>)> {
        conductor::config::Config::load(Some(p.config.clone())).unwrap().libraries.into_iter().map(|l| (l.name, l.path, l.scan_threads)).collect()
    };
    let (main, downloads) = (("Main".to_string(), p.music.clone(), Some(4)), ("Downloads".to_string(), dl.clone(), None));
    std::fs::write(&p.config, &before).unwrap();
    scripted(&p.config, &["music"], &["", "", "", "", ""]).await;
    assert_eq!(libs(), [main.clone(), downloads.clone()], "Enter to every question");
    yes(&p.config, &["--yes", "music"]).await;
    assert_eq!(libs(), [main.clone(), downloads.clone()], "--yes");
    // one more folder gets a name of its own
    scripted(&p.config, &["music"], &["", "", "", "", new.to_str().unwrap(), "", ""]).await;
    assert_eq!(libs(), [main.clone(), downloads.clone(), ("Music 3".to_string(), new.clone(), None)]);
    // in another order, and one taken out
    yes(&p.config, &["--yes", "music", "--music", dl.to_str().unwrap()]).await;
    assert_eq!(libs(), [downloads]);
    // one whose place changed is the same folder still: the library goes by the name when its folder has moved
    std::fs::write(&p.config, &before).unwrap();
    scripted(&p.config, &["music"], &[new.to_str().unwrap(), "", p.music.to_str().unwrap(), "", ""]).await;
    assert_eq!(libs().iter().map(|l| (l.0.as_str(), l.1.clone())).collect::<Vec<_>>(), [("Music", new.clone()), ("Main", p.music.clone())]);
    std::fs::write(&p.config, &before).unwrap();
    scripted(&p.config, &["music"], &[new.to_str().unwrap(), "", "", "", ""]).await;
    assert_eq!(libs()[0], ("Main".to_string(), new, Some(4)));
}

/// Without `listen` Conductor answers on this computer only: setup says so, and never opens it to the network by itself.
#[tokio::test]
async fn no_address_set_is_this_computer_only() {
    let base = services().await;
    let p = place(&base);
    let set = || conductor::config::Config::load(Some(p.config.clone())).unwrap().listen.to_string();
    let out = yes(&p.config, &["--yes", "music", "--music", p.music.to_str().unwrap()]).await;
    assert!(out.contains("Address: 127.0.0.1:4533 (this computer only"), "{out}");
    let out = yes(&p.config, &["--yes", "server"]).await;
    assert_eq!(set(), "127.0.0.1:4533", "running setup again changes nothing: {out}");
    // a new server is offered to the devices at home, as always
    let new = p.root.join("new/config.toml");
    let out = yes(&new, &["--yes", "server"]).await;
    assert!(out.contains("Address: 0.0.0.0:4533\n") && read(&new).contains("listen = \"0.0.0.0:4533\""), "{out}");
}

/// A container that doesn't start (Docker stopped, a wrong VPN key) ended the whole setup, before the answers were saved.
#[cfg(unix)]
#[test]
fn a_downloader_that_does_not_start_keeps_the_answers() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let (music, data, bin) = (tmp.path().join("music"), tmp.path().join("data"), tmp.path().join("bin"));
    for d in [&music, &bin] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(music.join("a.mp3"), b"x").unwrap();
    let docker = bin.join("docker");
    std::fs::write(&docker, "#!/bin/sh\ncase \"$*\" in\n\"compose up\"*) echo 'container conductor-gluetun is unhealthy' >&2; exit 1;;\nesac\nexit 0\n").unwrap();
    std::fs::set_permissions(&docker, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default());
    let config = data.join("config.toml");
    let dl = tmp.path().join("dl");
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_conductor"))
        .env("PATH", path)
        .env("CONDUCTOR_VPN_KEY", "a-mistyped-key")
        .args(["--config", config.to_str().unwrap(), "setup", "--yes", "--start", "--music", music.to_str().unwrap(), "--listen", "127.0.0.1:45961"])
        .args(["--downloads", "docker", "--slsk-user", "someone", "--slsk-pass", "pw", "--downloads-dir", dl.to_str().unwrap()])
        .args(["--vpn", "provider", "--vpn-provider", "protonvpn", "--no-domain", "--service", "none"])
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&o.stdout).to_string();
    assert!(o.status.success(), "{out}\n{}", String::from_utf8_lossy(&o.stderr));
    assert!(out.contains("conductor-gluetun is unhealthy") && out.contains("7. Reach Conductor"), "it says so and goes on: {out}");
    let c = conductor::config::Config::load(Some(config)).unwrap();
    assert_eq!((c.vpn.as_str(), c.downloads_require_vpn, c.slskd_url.is_some()), ("gluetun", true, true));
}

/// "No" to what's on takes it out (it left it on, and the summary said so of only some of it).
#[tokio::test]
async fn no_to_what_is_on_turns_it_off() {
    let base = services().await;
    let p = place(&base);
    let cfg = || conductor::config::Config::load(Some(p.config.clone())).unwrap();
    // Enter ("No") to Lidarr, AudioMuse, Pitch and Metronome; Last.fm asks for its key and its secret
    let own = format!("{}listenbrainz_url = \"{base}\"\nlistenbrainz_user = \"me\"\n", read(&p.config));
    std::fs::write(&p.config, own).unwrap();
    let out = scripted(&p.config, &["services"], &["", "y", "tok-lb", "y", "key-lfm", "sec-lfm", "", "", "", "y", "https://jam.invalid", "n"]).await;
    let c = cfg();
    assert!(c.listenbrainz_token.is_some() && c.lastfm_secret.is_some() && c.jam_public_url.is_some(), "{out}");
    assert!(out.contains("Also: ListenBrainz, Last.fm, Ensemble"), "{out}");
    // Enter keeps them
    scripted(&p.config, &["services"], &["", "", "", "", "", "", "", "", "", "", "", "n"]).await;
    assert_eq!(cfg().jam_public_url.as_deref(), Some("https://jam.invalid"));
    let out = scripted(&p.config, &["services"], &["", "n", "n", "", "", "", "n", "n"]).await;
    let c = cfg();
    assert_eq!((c.listenbrainz_token, c.listenbrainz_user, c.lastfm_api_key, c.lastfm_secret, c.jam_public_url), (None, None, None, None, None));
    assert!(out.contains("Also: nothing else"), "{out}");
    // yes, but nothing given: not a blank token (which counted as one)
    scripted(&p.config, &["services"], &["", "y", "", "y", "", "", "", "", "", "y", "", "n"]).await;
    let c = cfg();
    assert_eq!((c.listenbrainz_token, c.lastfm_api_key, c.lastfm_secret, c.jam_public_url), (None, None, None, None));

    // "No VPN" after a proxy: nothing goes through it any more
    let px = proxy().await;
    scripted(&p.config, &["vpn"], &["3", &px, "y", "y"]).await;
    assert!(conductor::net::downloads_proxy(&cfg()).is_some());
    scripted(&p.config, &["vpn"], &["4"]).await;
    let c = cfg();
    assert!(c.vpn == "none" && conductor::net::downloads_proxy(&c).is_none() && conductor::net::metadata_proxy(&c).is_none());
    // one set by hand, without that step, stays unless you say so
    std::fs::write(p.config.with_file_name("secrets.toml"), format!("proxy = \"{px}\"\n")).unwrap();
    yes(&p.config, &["--yes", "vpn"]).await;
    assert!(cfg().proxy.is_some());
    scripted(&p.config, &["vpn"], &["4", "y"]).await;
    assert!(cfg().proxy.is_none());
}

/// `docker compose up -d` starts Caddy again only when its entry changed: with only the Caddyfile changed it went on
/// serving the old domain.
#[tokio::test]
async fn a_changed_domain_reaches_the_running_caddy() {
    let base = services().await;
    let p = place(&base);
    let yml = || read(&p.root.join("data/services/caddy.yml")).lines().filter(|l| !l.starts_with('#')).collect::<Vec<_>>().join("\n");
    yes(&p.config, &["--yes", "domain", "--domain", "old.invalid"]).await;
    let old = yml();
    yes(&p.config, &["--yes", "domain"]).await;
    assert_eq!(yml(), old, "nothing changed: it runs on");
    yes(&p.config, &["--yes", "domain", "--domain", "new.invalid"]).await;
    assert_ne!(yml(), old, "a new domain");
    let new = yml();
    yes(&p.config, &["--yes", "domain", "--jam-domain", "jam.new.invalid"]).await;
    assert_ne!(yml(), new, "a name for Jam");
}

fn port_of(u: &Option<String>) -> u16 {
    let after = u.as_deref().unwrap().rsplit(':').next().unwrap();
    after.split('/').next().unwrap().parse().unwrap()
}

#[tokio::test]
async fn a_run_again_keeps_what_is_running() {
    if cfg!(windows) {
        return; // the VPN container is for Linux
    }
    let base = services().await;
    let p = place(&base);
    let data = p.root.join("data");
    let dir = data.join("services");
    let conf = p.root.join("fake.conf");
    std::fs::write(&conf, "[Interface]\nPrivateKey = KeepTestPrivateKey000000000000000000000000=\nAddress = 10.9.0.2/32\n[Peer]\nPublicKey = KeepTestPublicKey0000000000000000000000000=\nEndpoint = 127.0.0.1:51820\n").unwrap();
    let dl = p.root.join("dl");
    yes(
        &p.config,
        &[
            "--yes", "--music", p.music.to_str().unwrap(), "--data", data.to_str().unwrap(), "--listen", "0.0.0.0:45936", "--vpn", "wireguard", "--wg-conf", conf.to_str().unwrap(),
            "--slsk-user", "someone", "--slsk-pass", "pw-keep", "--downloads-dir", dl.to_str().unwrap(), "--require-vpn", "--docker", "lidarr,audiomuse,pitch,ai", "--ai",
        ],
    )
    .await;
    let first = conductor::config::Config::load(Some(p.config.clone())).unwrap();
    assert_eq!(first.vpn, "gluetun");
    let files = |names: &[&str]| names.iter().map(|n| read(&dir.join(n))).collect::<Vec<_>>();
    let kept = ["vpn.env", "slskd/slskd.yml", "gluetun/auth/config.toml", "audiomuse.env", "lidarr.env"];
    let before = files(&kept);
    // their containers are running: each holds its port (Ollama answers, as it would)
    let urls = [&first.slskd_url, &first.vpn_check_url, &first.lidarr_url, &first.audiomuse_url, &first.songid_url, &first.dj_voice_url];
    let _held: Vec<_> = urls.iter().filter_map(|u| std::net::TcpListener::bind(("127.0.0.1", port_of(u))).ok()).collect();
    let ollama = port_of(&first.ollama_url);
    if let Ok(l) = tokio::net::TcpListener::bind(("127.0.0.1", ollama)).await {
        serve_on(l, |p| (p == "/api/tags").then(|| json!({ "models": [] })));
    }

    // only the downloads step, "set it up for me" again: it stays inside the VPN
    let out = yes(&p.config, &["--yes", "downloads", "--downloads", "docker"]).await;
    assert!(out.contains("stays inside your VPN"), "{out}");
    let c = conductor::config::Config::load(Some(p.config.clone())).unwrap();
    assert_eq!((c.vpn.as_str(), c.downloads_require_vpn, c.vpn_port_sync), ("gluetun", true, first.vpn_port_sync));
    assert!(read(&dir.join("downloads.yml")).contains("network_mode: service:gluetun"));
    assert_eq!((&c.slskd_url, &c.slskd_api_key, &c.vpn_check_url, &c.vpn_check_key), (&first.slskd_url, &first.slskd_api_key, &first.vpn_check_url, &first.vpn_check_key));
    assert_eq!(files(&kept), before, "the same keys and logins");

    // the VPN step again, asking nothing: the current VPN is kept (no .conf needed)
    yes(&p.config, &["--yes", "vpn"]).await;
    // and in a terminal: Enter keeps it; a .conf left blank doesn't end the wizard; blank Soulseek answers keep slskd's
    let out = scripted(&p.config, &["vpn"], &["", "", "", "", "", "", "n", ""]).await;
    assert!(out.contains("Keep the current VPN"), "{out}");
    let out = scripted(&p.config, &["vpn"], &["", "2", "", "", "", "", "", "n", ""]).await;
    assert!(out.contains("✗ no .conf given: the current VPN stays"), "{out}");
    let c = conductor::config::Config::load(Some(p.config.clone())).unwrap();
    assert_eq!((c.vpn.as_str(), &c.slskd_url, &c.slskd_api_key), ("gluetun", &first.slskd_url, &first.slskd_api_key));
    assert_eq!(files(&kept), before);
    assert!(read(&dir.join("slskd/slskd.yml")).contains("pw-keep"));

    // the services again: the same ports, the same keys, our own Ollama still ours
    yes(&p.config, &["--yes", "services", "--docker", "lidarr,audiomuse,pitch,ai", "--ai"]).await;
    let c = conductor::config::Config::load(Some(p.config.clone())).unwrap();
    assert_eq!(
        (&c.lidarr_url, &c.lidarr_api_key, &c.audiomuse_url, &c.audiomuse_token, &c.songid_url, &c.ollama_url, &c.dj_voice_url),
        (&first.lidarr_url, &first.lidarr_api_key, &first.audiomuse_url, &first.audiomuse_token, &first.songid_url, &first.ollama_url, &first.dj_voice_url)
    );
    assert_eq!(files(&kept), before, "AudioMuse's database password, its token and logins, Lidarr's key");
    assert!(read(&dir.join("ai.yml")).contains("conductor-ollama"), "our own Ollama stays in ai.yml");
    if prelude::gluetun::has_docker() {
        prelude::stack::validate(&dir).expect("docker compose accepts it");
    }
}

#[tokio::test]
async fn a_provider_that_needs_its_address() {
    if cfg!(windows) {
        return;
    }
    let base = services().await;
    let p = place(&base);
    let dir = p.root.join("data/services");
    let dl = p.root.join("dl");
    let args = ["--yes", "vpn", "--vpn", "provider", "--vpn-provider", "mullvad", "--vpn-key", "ProviderTestKey", "--slsk-user", "someone", "--slsk-pass", "pw", "--downloads-dir", dl.to_str().unwrap()];
    let out = yes(&p.config, &args).await;
    assert!(out.contains("mullvad needs its WireGuard address too (--vpn-address)"), "{out}");
    assert!(!dir.join("vpn.env").exists(), "nothing half set up");
    let mut with = args.to_vec();
    with.extend(["--vpn-address", "10.64.0.2/32"]);
    let out = yes(&p.config, &with).await;
    assert!(!out.contains("ProviderTestKey"), "{out}");
    let env = read(&dir.join("vpn.env"));
    assert!(env.contains("VPN_SERVICE_PROVIDER=mullvad") && env.contains("WIREGUARD_ADDRESSES=10.64.0.2/32"), "{env}");
    assert!(!read(&dir.join("downloads.yml")).contains("VPN_PORT_FORWARDING: \"on\""), "mullvad has no port forwarding");
}

#[tokio::test]
async fn yes_adds_the_admin_it_is_given() {
    let base = services().await;
    let p = place(&base);
    let data = p.root.join("data");
    yes(&p.config, &["--yes", "server", "--data", data.to_str().unwrap(), "--listen", "127.0.0.1:45937"]).await;
    scripted(&p.config, &["admin"], &["me", "secret12", "secret12"]).await;
    // `conductor setup admin --yes --admin NAME`, the password from the environment
    let run = || {
        let o = std::process::Command::new(env!("CARGO_BIN_EXE_conductor"))
            .args(["--config", p.config.to_str().unwrap(), "setup", "admin", "--yes", "--admin", "second"])
            .env("CONDUCTOR_PASSWORD", "second-pw-1")
            .output()
            .unwrap();
        assert!(o.status.success(), "{o:?}");
        String::from_utf8_lossy(&o.stdout).into_owned()
    };
    let out = run();
    assert!(out.contains("✓ second can sign in") && !out.contains("second-pw-1"), "{out}");
    assert!(run().contains("✓ second is an admin already"));
    let db = conductor::db::open(&data.join("conductor.db")).await.unwrap();
    let admins: Vec<String> = sqlx::query_scalar("SELECT name FROM user WHERE is_admin = 1 ORDER BY name").fetch_all(&db).await.unwrap();
    assert_eq!(admins, ["me", "second"]);
}

#[tokio::test]
async fn user_add_if_missing_leaves_one_that_is_there() {
    // install.ps1 run again (an upgrade) with -Admin: the admin is there already, and that isn't an error
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("config.toml");
    std::fs::write(&config, format!("data_dir = {:?}\n", tmp.path().to_str().unwrap())).unwrap();
    let add = |pw: &str| {
        std::process::Command::new(env!("CARGO_BIN_EXE_conductor"))
            .args(["--config", config.to_str().unwrap(), "user", "add", "me", "--admin", "--if-missing"])
            .env("CONDUCTOR_PASSWORD", pw)
            .output()
            .unwrap()
    };
    assert!(add("first-pw-1").status.success());
    let again = add("second-pw-2");
    assert!(again.status.success() && String::from_utf8_lossy(&again.stdout).contains("there already"), "{again:?}");
    let db = conductor::db::open(&tmp.path().join("conductor.db")).await.unwrap();
    let secrets = conductor::auth::Secrets::load_or_create(&tmp.path().join("secret.key")).unwrap();
    assert!(conductor::auth::verify_password(&db, &secrets, "me", "first-pw-1").await.unwrap().is_some(), "its password unchanged");
}

#[tokio::test]
async fn on_a_domain_with_caddy_then_a_tunnel() {
    let base = services().await;
    let p = place(&base);
    let dir = p.root.join("data/services");
    // (a) your own domain: Caddy in front, HTTPS, Jam at /jam/
    let out = yes(&p.config, &["--yes", "domain", "--domain", "music.invalid", "--domain-email", "me@example.com"]).await;
    assert!(out.contains("music.invalid doesn't point anywhere yet") && out.contains("forward those two"), "{out}");
    let main = read(&dir.join("compose.yml"));
    assert!(main.contains("- caddy.yml"), "{main}");
    let yml = read(&dir.join("caddy.yml"));
    assert!(yml.contains("image: caddy:2") && yml.contains("network_mode: host") && yml.contains("./caddy/data:/data"), "{yml}");
    let caddyfile = read(&dir.join("caddy/Caddyfile"));
    for want in ["email me@example.com", "music.invalid {", "handle /jam/*", "reverse_proxy 127.0.0.1:4535", "reverse_proxy 127.0.0.1:4533"] {
        assert!(caddyfile.contains(want), "{want} in {caddyfile}");
    }
    let c = conductor::config::Config::load(Some(p.config.clone())).unwrap();
    assert_eq!((c.jam_public_url.as_deref(), c.listen.to_string()), (Some("https://music.invalid"), "127.0.0.1:4533".to_string()), "only Caddy reaches it");
    if prelude::gluetun::has_docker() && !cfg!(windows) {
        prelude::stack::validate(&dir).expect("docker compose accepts it");
    }
    // a second name for Jam; and run again with nothing given, it stays
    yes(&p.config, &["--yes", "domain", "--domain", "music.invalid", "--jam-domain", "jam.music.invalid"]).await;
    yes(&p.config, &["--yes", "domain"]).await;
    let caddyfile = read(&dir.join("caddy/Caddyfile"));
    assert!(caddyfile.contains("jam.music.invalid {") && caddyfile.contains("music.invalid {") && caddyfile.contains("email me@example.com"), "{caddyfile}");
    let c = conductor::config::Config::load(Some(p.config.clone())).unwrap();
    assert_eq!(c.jam_public_url.as_deref(), Some("https://jam.music.invalid"));

    // (b) a Cloudflare Tunnel instead: the token only in tunnel.env
    let token = "TunnelTokenForTestsOnly0000";
    let out = yes(&p.config, &["--yes", "domain", "--tunnel-token", token, "--tunnel-host", "music.example.com"]).await;
    assert!(!out.contains(token), "{out}");
    assert!(out.contains("http://127.0.0.1:4535") && out.contains("http://127.0.0.1:4533"), "where the hostname goes: {out}");
    let env = dir.join("tunnel.env");
    assert!(read(&env).contains(&format!("TUNNEL_TOKEN={token}")) && private(&env));
    for f in [p.config.clone(), p.config.with_file_name("secrets.toml"), dir.join("tunnel.yml"), dir.join("compose.yml")] {
        assert!(!read(&f).contains(token), "the token isn't in {}", f.display());
    }
    let yml = read(&dir.join("tunnel.yml"));
    assert!(yml.contains("cloudflare/cloudflared") && yml.contains("tunnel --no-autoupdate run") && yml.contains("env_file: [tunnel.env]") && yml.contains("network_mode: host"), "{yml}");
    assert!(!dir.join("caddy.yml").exists(), "Caddy is out");
    let c = conductor::config::Config::load(Some(p.config.clone())).unwrap();
    assert_eq!(c.jam_public_url.as_deref(), Some("https://music.example.com"));
    if prelude::gluetun::has_docker() && !cfg!(windows) {
        prelude::stack::validate(&dir).expect("docker compose accepts it");
    }
    // and out again
    yes(&p.config, &["--yes", "domain", "--no-domain"]).await;
    assert!(!dir.join("tunnel.yml").exists() && !read(&dir.join("compose.yml")).contains("tunnel"));
}

#[tokio::test]
async fn caddy_points_at_where_conductor_listens() {
    let base = services().await;
    let p = place(&base);
    let dir = p.root.join("data/services");
    // Conductor on one of this computer's addresses: "only Caddy" moves it to 127.0.0.1, and Caddy points there
    std::fs::write(&p.config, format!("{}listen = \"192.0.2.10:4533\"\n", read(&p.config))).unwrap();
    let out = yes(&p.config, &["--yes", "domain", "--domain", "music.invalid", "--domain-email", "me@example.com }\n:80 {"]).await;
    assert!(out.contains("isn't an email address"), "{out}");
    let caddyfile = read(&dir.join("caddy/Caddyfile"));
    assert!(caddyfile.contains("reverse_proxy 127.0.0.1:4533") && !caddyfile.contains("192.0.2.10"), "{caddyfile}");
    assert!(!caddyfile.contains("email") && !caddyfile.contains(":80"), "{caddyfile}");
    let c = conductor::config::Config::load(Some(p.config.clone())).unwrap();
    assert_eq!(c.listen.to_string(), "127.0.0.1:4533");
    // you open it up again yourself: run again, that stays
    let cfg = read(&p.config).replace("127.0.0.1:4533", "0.0.0.0:4533");
    std::fs::write(&p.config, cfg).unwrap();
    yes(&p.config, &["--yes", "domain"]).await;
    let c = conductor::config::Config::load(Some(p.config.clone())).unwrap();
    assert_eq!(c.listen.to_string(), "0.0.0.0:4533");
    assert!(read(&dir.join("caddy/Caddyfile")).contains("reverse_proxy 127.0.0.1:4533"));
}

/// A fake drive: a folder of the test's own.
fn drive(mount: &Path, label: &str, free_gb: u64, usb: bool) -> Drive {
    std::fs::create_dir_all(mount).unwrap();
    Drive {
        // as the drives list has them: plain paths (Windows' canonical \\?\C:\… taken off)
        mount: conductor::prelude::drives::plain(std::fs::canonicalize(mount).unwrap()),
        label: Some(label.into()),
        size: (free_gb * 3) << 30,
        free: free_gb << 30,
        removable: usb,
        kind: usb.then(|| "USB".into()),
        system: false,
    }
}

#[tokio::test]
async fn music_auto_finds_the_music_on_the_drives() {
    let base = services().await;
    let p = place(&base);
    let data = p.root.join("data");
    let big = drive(&p.root.join("drives/big"), "Data", 900, false);
    let usb = drive(&p.root.join("drives/usb"), "Seagate", 100, true);
    let music = usb.mount.join("Music");
    std::fs::create_dir_all(music.join("Alpha")).unwrap();
    for n in 0..3 {
        std::fs::write(music.join(format!("Alpha/{n}.flac")), b"x").unwrap();
    }
    let out = yes_with(&p.config, &["--yes", "music", "--music", "auto", "--data", data.to_str().unwrap()], vec![big, usb]).await;
    assert!(out.contains("Seagate, USB") && out.contains("drive guard"), "{out}");
    let c = conductor::config::Config::load(Some(p.config.clone())).unwrap();
    assert_eq!(c.libraries.len(), 1);
    assert_eq!(c.libraries[0].path, music, "the folder with the songs");
    assert_eq!(c.libraries[0].sentinel.as_deref(), Some(".library-id"), "on a USB drive, the drive guard");
    assert!(music.join(".library-id").is_file());
    // and --music PATH stays as it was: that folder, no drive guard asked for
    yes_with(&p.config, &["--yes", "music", "--music", p.music.to_str().unwrap()], vec![]).await;
    let c = conductor::config::Config::load(Some(p.config.clone())).unwrap();
    assert_eq!((c.libraries[0].path.as_path(), c.libraries[0].sentinel.as_deref()), (p.music.as_path(), None));
}

#[tokio::test]
async fn music_auto_makes_a_folder_on_the_biggest_drive() {
    let base = services().await;
    let p = place(&base);
    let data = p.root.join("data");
    let small = drive(&p.root.join("drives/small"), "Small", 40, false);
    let big = drive(&p.root.join("drives/big"), "Data", 900, false);
    let at = big.mount.clone();
    let args = [
        "--yes", "--music", "auto", "--data", data.to_str().unwrap(), "--listen", "127.0.0.1:45938", "--downloads", "docker", "--slsk-user", "someone", "--slsk-pass", "pw-drive",
    ];
    let out = yes_with(&p.config, &args, vec![small, big]).await;
    assert!(out.contains(&format!("✓ made {}", at.join("Music").display())), "{out}");
    let c = conductor::config::Config::load(Some(p.config.clone())).unwrap();
    assert_eq!(c.libraries[0].path, at.join("Music"));
    assert_eq!(c.libraries[0].sentinel, None, "not a drive that's unplugged");
    // the downloads beside it, on the same drive (not in the data folder)
    assert_eq!(c.slskd_downloads.as_deref(), Some(at.join("Downloads").as_path()));
}

#[tokio::test]
async fn choosing_where_the_music_goes_in_a_terminal() {
    let base = services().await;
    let p = place(&base);
    let a = drive(&p.root.join("drives/a"), "Small", 40, false);
    let usb = drive(&p.root.join("drives/usb"), "Stick", 60, true);
    std::fs::create_dir_all(a.mount.join("Musik")).unwrap();
    std::fs::write(a.mount.join("Musik/1.mp3"), b"x").unwrap();
    let at = usb.mount.clone();
    // the found folder is offered first; choose "make a new one" (2), on the USB drive (the most free: 1), the
    // folder as offered, then the drive guard as offered, and made; no more folders
    let out = scripted_with(&p.config, &["music"], &["2", "1", "", "", "", ""], vec![a, usb]).await;
    assert!(out.contains("is ready for your songs") && !out.contains("Use it anyway"), "{out}");
    assert!(out.contains("Musik (Small) · 1 song · 43 GB free"), "{out}");
    assert!(out.contains("Stick, USB") && out.contains("drive guard"), "{out}");
    let c = conductor::config::Config::load(Some(p.config.clone())).unwrap();
    assert_eq!((c.libraries[0].path.as_path(), c.libraries[0].sentinel.as_deref()), (at.join("Music").as_path(), Some(".library-id")));
    assert!(at.join("Music/.library-id").is_file());
}

#[tokio::test]
async fn music_auto_then_typing_a_path() {
    let base = services().await;
    let p = place(&base);
    let a = drive(&p.root.join("drives/a"), "Empty", 40, false);
    // --music auto in a terminal, then "Type a path": asked plainly (not with "auto" as the folder offered)
    let out = scripted_with(&p.config, &["music", "--music", "auto"], &["2", p.music.to_str().unwrap(), "", ""], vec![a]).await;
    assert!(!out.contains("[auto]") && !out.contains("A music folder is needed"), "{out}");
    let c = conductor::config::Config::load(Some(p.config.clone())).unwrap();
    assert_eq!(c.libraries[0].path, p.music);
}

#[tokio::test]
async fn navidrome_again_on_a_server_in_use() {
    let base = services().await;
    let p = place(&base);
    let data = p.root.join("data");
    yes(&p.config, &["--yes", "music", "--music", p.music.to_str().unwrap()]).await;
    yes(&p.config, &["--yes", "server", "--data", data.to_str().unwrap(), "--listen", "127.0.0.1:45939"]).await;
    let db = conductor::db::open(&data.join("conductor.db")).await.unwrap();
    sqlx::query("INSERT INTO radio (id, name, stream_url) VALUES ('r1', 'Mine', 'http://radio.invalid/')").execute(&db).await.unwrap();
    // a Navidrome import would replace what's here: with --yes it isn't done, and the run goes on (no error)
    let nd = p.root.join("navidrome.db");
    let out = yes(&p.config, &["--yes", "import", "--import-navidrome", nd.to_str().unwrap()]).await;
    assert!(out.contains("nothing changed (to do it: conductor import-navidrome"), "{out}");
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM radio").fetch_one(&db).await.unwrap();
    assert_eq!(n, 1);
}

#[tokio::test]
async fn a_spotify_playlist_brought_in_while_setting_up_a_new_server() {
    // as a new server is set up: the music not scanned yet, then --transpose with --yes. The songs are matched
    // against the music (it's scanned first) and the playlist comes in, without another question.
    let have_ffmpeg = std::process::Command::new("ffmpeg").arg("-version").output().is_ok_and(|o| o.status.success());
    if !have_ffmpeg {
        return;
    }
    let base = services().await;
    let p = place(&base);
    let song = p.music.join("The Stranglers/La Folie/01 Golden Brown.flac");
    std::fs::create_dir_all(song.parent().unwrap()).unwrap();
    let ok = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=330:duration=2"])
        .args(["-metadata", "title=Golden Brown", "-metadata", "artist=The Stranglers", "-metadata", "album=La Folie"])
        .arg(&song)
        .status()
        .unwrap()
        .success();
    assert!(ok);
    let csv = p.root.join("Learn_to_play.csv");
    std::fs::write(
        &csv,
        "\"Track URI\",\"Track Name\",\"Artist Name(s)\",\"Album Name\",\"Duration (ms)\",\"ISRC\"\n\
         \"spotify:track:2AX5E86cn9n2dgioZEjirI\",\"Golden Brown\",\"The Stranglers\",\"La Folie\",\"206760\",\"\"\n\
         \"spotify:track:0000000000000000000000\",\"A Song Nobody Has\",\"Nobody\",\"Nothing\",\"200000\",\"\"\n",
    )
    .unwrap();
    let data = p.root.join("data");
    let exe = env!("CARGO_BIN_EXE_conductor");
    let cfg = p.config.to_str().unwrap();
    let out = std::process::Command::new(exe)
        .args(["--config", cfg, "setup", "--yes", "--music", p.music.to_str().unwrap(), "--data", data.to_str().unwrap()])
        .args(["--listen", "127.0.0.1:0", "--admin", "tester", "--no-downloads", "--vpn", "none", "--no-domain", "--service", "none"])
        .args(["--transpose", csv.to_str().unwrap()])
        .env("CONDUCTOR_PASSWORD", "tester-pw-1")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{text}");
    assert!(text.contains("1 playlists") && text.contains("✓ imported"), "{text}");
    assert!(!text.contains("Also: \n"), "the summary says what else there is, or that there's nothing: {text}");
    let db = conductor::db::open(&data.join("conductor.db")).await.unwrap();
    let rows: Vec<(String, i64)> = sqlx::query_as(
        "SELECT p.name, (SELECT COUNT(*) FROM playlist_entry pe WHERE pe.playlist_id = p.id) FROM playlist p",
    )
    .fetch_all(&db)
    .await
    .unwrap();
    assert_eq!(rows, vec![("Learn to play".to_string(), 1)], "the playlist, with the song this library has");
}

#[test]
fn a_mistyped_command_opens_nothing_and_help_lists_the_commands() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let config = tmp.path().join("config.toml");
    std::fs::write(&config, format!("data_dir = {:?}\n", data.to_str().unwrap())).unwrap();
    let run = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_conductor")).arg("--config").arg(&config).args(args).output().unwrap()
    };
    for args in [&["--help"][..], &["help"]] {
        let o = run(args);
        let out = String::from_utf8_lossy(&o.stdout);
        assert!(o.status.success() && out.contains("conductor backup [FILE]") && out.contains("conductor setup"), "{o:?}");
    }
    let o = run(&["bakcup"]);
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(!o.status.success() && err.contains("unknown command: bakcup") && err.contains("conductor backup [FILE]"), "{o:?}");
    assert!(!data.exists(), "no database made for a command that isn't one");
}

#[tokio::test]
async fn a_new_settings_file_given_keeps_its_data_beside_it() {
    // the Linux package's service: `sudo -u conductor conductor --config /var/lib/conductor/config.toml setup`. The
    // service reads its data from /var/lib/conductor, so that's where setup puts it, not in that user's home folder
    // (~/.local/share/conductor), where the admin made here was never seen by the service
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("var lib/conductor/config.toml");
    yes(&config, &["--yes", "server", "--listen", "127.0.0.1:45940"]).await;
    let c = conductor::config::Config::load(Some(config.clone())).unwrap();
    assert_eq!(c.data_dir, tmp.path().join("var lib/conductor"), "{}", read(&config));
    // one that's there already (made by hand, without data_dir) keeps the usual default: its data isn't moved
    let other = tmp.path().join("other/config.toml");
    std::fs::create_dir_all(other.parent().unwrap()).unwrap();
    std::fs::write(&other, "").unwrap();
    yes(&other, &["--yes", "server", "--listen", "127.0.0.1:45941"]).await;
    assert_eq!(conductor::config::Config::load(Some(other)).unwrap().data_dir, conductor::config::default_data_dir());
}

/// What setup writes, up to a limit: past it, setup is asking the same thing forever.
struct Capped(usize);

impl std::io::Write for Capped {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0 += b.len();
        assert!(self.0 < 100_000, "setup kept asking");
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn answers_that_run_out_end_setup_instead_of_asking_forever() {
    // `conductor setup < /dev/null` (no terminal: a script, a service, CI) asked for the admin's password again and
    // again, writing "At least 6 characters." hundreds of MB a second; now it stops and says what to do instead
    let base = services().await;
    let p = place(&base);
    let data = p.root.join("data");
    yes(&p.config, &["--yes", "server", "--data", data.to_str().unwrap(), "--listen", "127.0.0.1:45942"]).await;
    for (lines, part) in [("me\nshort\n", "admin"), ("", "music")] {
        let mut ui = Term { input: Cursor::new(lines.as_bytes().to_vec()), out: Capped(0), hide: false };
        let r = prelude::run_with(Some(p.config.clone()), &[part], &mut ui, Some(vec![])).await;
        assert!(r.unwrap_err().to_string().contains("--yes"), "{part}: says what to do");
    }
}

/// Another data folder typed in setup: `conductor` and its commands use it afterwards without being told where it is.
#[test]
fn plain_conductor_uses_the_data_folder_chosen_in_setup() {
    use std::io::Write;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let (home, music, data) = (root.join("home"), root.join("music"), root.join("bigdisk").join("conductor"));
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&music).unwrap();
    std::fs::write(music.join("01.flac"), b"x").unwrap();
    let run = |args: &[&str], typed: &[&str]| {
        let mut c = std::process::Command::new(env!("CARGO_BIN_EXE_conductor"));
        c.args(args).env("HOME", &home).env("XDG_DATA_HOME", &home).env("ProgramData", &home).env("CONDUCTOR_PASSWORD", "changed-pw-1").current_dir(root);
        let mut c = c.stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
        c.stdin.take().unwrap().write_all((typed.join("\n") + "\n").as_bytes()).unwrap();
        let o = c.wait_with_output().unwrap();
        (o.status.success(), String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr))
    };
    let place = home.join("conductor/config.toml");
    // the music folder, no sentinel, no more folders, the data folder, the address (then nothing: every offer taken as is)
    let folder = data.to_str().unwrap();
    for part in ["music", "server"] {
        let typed = if part == "music" { vec!["", "", ""] } else { vec![folder, "127.0.0.1:45951"] };
        let (ok, out) = run(&["setup", part, "--music", music.to_str().unwrap()], &typed);
        assert!(ok, "{out}");
    }
    assert!(read(&data.join("config.toml")).contains("[[libraries]]"), "all of the settings moved: {}", read(&data.join("config.toml")));
    let (ok, out) = run(&["user", "add", "me", "--admin"], &[]);
    assert!(ok && data.join("conductor.db").is_file() && !home.join("conductor/conductor.db").exists(), "{out}\n{}", read(&place));
    let (ok, out) = run(&["user", "passwd", "me"], &[]);
    assert!(ok, "{out}");
    // setup again finds the settings too, and a part of it changes them where they are
    let (ok, out) = run(&["setup", "music", "--yes"], &[]);
    assert!(ok && out.contains(&format!("Your settings: {}", data.join("config.toml").display())), "{out}");
    assert_eq!(conductor::config::follow(place.clone()), data.join("config.toml"));
    // the folder isn't there (its drive is off): said so, and no empty server is begun
    std::fs::rename(root.join("bigdisk"), root.join("off")).unwrap();
    let (ok, out) = run(&["backup", root.join("b.zip").to_str().unwrap()], &[]);
    assert!(!ok && out.contains(folder), "{out}");
    assert!(!home.join("conductor/conductor.db").exists() && !data.exists());
    std::fs::rename(root.join("off"), root.join("bigdisk")).unwrap();

    // from before that was so: half the settings in the default place, the rest in the data folder. Setup again with
    // the same folder keeps those, and leaves word
    std::fs::write(&place, "scan_interval_min = 7\n").unwrap();
    let (ok, out) = run(&["setup", "server"], &[folder, ""]);
    assert!(ok, "{out}");
    let all = read(&data.join("config.toml"));
    assert!(all.contains("127.0.0.1:45951") && all.contains("[[libraries]]") && all.contains("scan_interval_min = 7"), "{all}");
    assert_eq!(conductor::config::follow(place.clone()), data.join("config.toml"));

    // a second server set up beside one in the default folder leaves that one's settings alone
    std::fs::write(&place, "listen = \"127.0.0.1:45952\"\n").unwrap();
    let (ok, out) = run(&["setup", "server", "--yes", "--data", root.join("second").to_str().unwrap()], &[]);
    assert!(ok && out.contains("start this one with --config"), "{out}");
    assert_eq!(read(&place), "listen = \"127.0.0.1:45952\"\n");
}

/// Which folder `conductor` finds by itself stays right: a second server set up with --data doesn't take the first one's
/// place, the default folder can be chosen again, and with CONDUCTOR_DATA_DIR (the Docker image) it's that folder.
#[test]
fn setup_leaves_word_of_the_right_data_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let setup = |home: &str, args: &[&str], data_dir: Option<&Path>| {
        let mut c = std::process::Command::new(env!("CARGO_BIN_EXE_conductor"));
        let home = root.join(home);
        std::fs::create_dir_all(&home).unwrap();
        c.args(["setup", "server", "--yes"]).args(args).env("HOME", &home).env("XDG_DATA_HOME", &home).env("ProgramData", &home).current_dir(root);
        match data_dir {
            Some(d) => c.env("CONDUCTOR_DATA_DIR", d),
            None => c.env_remove("CONDUCTOR_DATA_DIR"),
        };
        let o = c.output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).to_string()
    };
    let place = root.join("home").join("conductor").join("config.toml");
    let (first, second) = (root.join("first"), root.join("second"));
    setup("home", &["--data", first.to_str().unwrap()], None);
    assert_eq!(conductor::config::follow(place.clone()), first.join("config.toml"));
    let out = setup("home", &["--data", second.to_str().unwrap()], None);
    assert!(out.contains("start this one with --config"), "{out}");
    assert_eq!(conductor::config::follow(place.clone()), first.join("config.toml"), "still the first");
    // the default folder after all
    setup("home", &["--data", place.parent().unwrap().to_str().unwrap()], None);
    assert_eq!(conductor::config::follow(place.clone()), place, "{}", read(&place));

    // another folder for a server in use: its accounts aren't moved, and that's said
    std::fs::write(place.with_file_name("conductor.db"), "").unwrap();
    let mut c = std::process::Command::new(env!("CARGO_BIN_EXE_conductor"));
    c.args(["setup", "server"]).env("HOME", root.join("home")).env("XDG_DATA_HOME", root.join("home")).env("ProgramData", root.join("home"));
    let mut c = c.env_remove("CONDUCTOR_DATA_DIR").stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).spawn().unwrap();
    std::io::Write::write_all(&mut c.stdin.take().unwrap(), format!("{}\n\n", root.join("third").display()).as_bytes()).unwrap();
    let out = String::from_utf8_lossy(&c.wait_with_output().unwrap().stdout).to_string();
    assert!(out.contains(&format!("they stay in {}", place.parent().unwrap().display())), "{out}");
    assert_eq!(conductor::config::follow(place.clone()), root.join("third/config.toml"));

    // in the container the settings stay in its data folder: a home folder there goes with the container
    let data = root.join("data");
    setup("container", &[], Some(&data));
    assert!(read(&data.join("config.toml")).contains("listen"), "{}", read(&data.join("config.toml")));
    assert!(!root.join("container/conductor").exists());
}
