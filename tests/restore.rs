//! `conductor restore FILE --force` with the settings on another disk than the data.

use std::path::Path;

/// A server's folder in use and a backup of it, its config.toml in `settings`; then that backup restored over it.
async fn restored_over(data: &Path, settings: &Path) -> anyhow::Result<conductor::backup::Restored> {
    std::fs::create_dir_all(data).unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let config = settings.join("config.toml");
    let text = format!("data_dir = {:?}\nlisten = \"127.0.0.1:{port}\"\n", data.to_str().unwrap());
    std::fs::write(&config, format!("{text}trial_per_day = 3\n")).unwrap();
    let cfg = conductor::config::Config::load(Some(config.clone())).unwrap();
    let db = conductor::db::open(&data.join("conductor.db")).await.unwrap();
    std::fs::write(data.join("secret.key"), b"k").unwrap();
    let zip = data.with_file_name("b.zip");
    conductor::backup::make(&cfg, &db, &zip).await.unwrap();
    db.close().await;
    // changed since, and with a secret the backup doesn't have
    std::fs::write(&config, format!("{text}trial_per_day = 5\n")).unwrap();
    std::fs::write(settings.join("secrets.toml"), "lastfm_api_key = \"later\"\n").unwrap();
    let r = conductor::backup::restore(&cfg, &zip, true)?;
    let now = conductor::config::Config::load(Some(config)).unwrap();
    assert_eq!((now.trial_per_day, now.lastfm_api_key), (3, None), "the backup's settings");
    let aside = r.moved_aside.clone().unwrap();
    let kept = |n: &str| std::fs::read_to_string(aside.join(n)).unwrap();
    assert!(kept("config.toml").contains("trial_per_day = 5") && kept("secrets.toml").contains("later"), "what was there is kept");
    assert!(aside.join("conductor.db").is_file() && data.join("conductor.db").is_file());
    Ok(r)
}

#[tokio::test]
async fn settings_on_the_same_disk() {
    let d = tempfile::tempdir().unwrap();
    let etc = d.path().join("etc");
    std::fs::create_dir_all(&etc).unwrap();
    restored_over(&d.path().join("data"), &etc).await.unwrap();
}

/// They were moved aside with a rename, which can't leave a disk: "is Conductor still running?", and nothing restored.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn settings_on_another_disk() {
    use std::os::unix::fs::MetadataExt;
    let d = tempfile::tempdir().unwrap();
    let Ok(shm) = tempfile::tempdir_in("/dev/shm") else { return };
    if d.path().metadata().unwrap().dev() == shm.path().metadata().unwrap().dev() {
        eprintln!("skipping: one disk only");
        return;
    }
    restored_over(&d.path().join("data"), shm.path()).await.unwrap();
}
