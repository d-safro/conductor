//! Variables passed on blank, as a Docker compose file does with the lines of its .env nobody filled in: the setting
//! isn't set by them (its own test program: environment variables are shared by a whole process).

use conductor::config::Config;

#[test]
fn a_blank_variable_leaves_the_setting_alone() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    std::fs::write(&cfg, "listenbrainz_user = \"me\"\njam_public_url = \"https://jam.example\"\ncovers_fetch = false\ncatalog = false\nscan_interval_min = 30\n").unwrap();
    std::fs::write(dir.path().join("secrets.toml"), "listenbrainz_token = \"lb\"\nlastfm_api_key = \"fm\"\nslskd_api_key = \"sl\"\n").unwrap();
    // SAFETY: this test program has this one test; nothing else reads the environment meanwhile
    unsafe {
        for name in [
            "LISTENBRAINZ_USER", "LISTENBRAINZ_TOKEN", "LASTFM_API_KEY", "JAM_PUBLIC_URL", "SLSKD_API_KEY", "LIDARR_API_KEY", "AUDIOMUSE_TOKEN", "COVERS",
            "CATALOG", "SCAN_INTERVAL_MIN", "VPN",
        ] {
            std::env::set_var(format!("CONDUCTOR_{name}"), "");
        }
        std::env::set_var("CONDUCTOR_JAM_LISTEN", ""); // here blank says something: no Jam listener
    }
    // what's in the files (saved in Podium) counts
    let c = Config::load(Some(cfg)).unwrap();
    assert_eq!((c.listenbrainz_user.as_deref(), c.listenbrainz_token.as_deref()), (Some("me"), Some("lb")));
    assert_eq!((c.lastfm_api_key.as_deref(), c.slskd_api_key.as_deref()), (Some("fm"), Some("sl")));
    assert_eq!(c.jam_public_url.as_deref(), Some("https://jam.example"));
    assert_eq!((c.covers_fetch, c.catalog, c.scan_interval_min), (false, false, 30));
    assert_eq!(c.jam_listen, "");
    // and with nothing there, nothing is set ("Linked in the server's settings" with no account)
    std::fs::create_dir(dir.path().join("new")).unwrap();
    let cfg = dir.path().join("new").join("config.toml");
    std::fs::write(&cfg, "").unwrap();
    let c = Config::load(Some(cfg)).unwrap();
    assert_eq!((c.listenbrainz_token, c.lastfm_api_key, c.jam_public_url, c.lidarr_api_key, c.audiomuse_token), (None, None, None, None, None));
    assert_eq!(c.vpn, "none");
}
