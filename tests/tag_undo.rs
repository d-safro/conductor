//! Taking a change of a song's details back gives the file every tag it had (`undoSongTags`).

use std::{path::Path, process::Command, sync::Arc};

use conductor::{
    api::AppState,
    auth::Secrets,
    config::{Config, LibraryConfig},
    db, library,
    tags::{self, Patch},
};
use lofty::{
    config::WriteOptions,
    file::TaggedFileExt as _,
    prelude::*,
    tag::{ItemValue, TagItem},
};
use serde_json::json;

fn tone(path: &Path, tags: &[(ItemKey, &str)]) -> bool {
    let made = Command::new("ffmpeg").args(["-v", "error", "-y", "-f", "lavfi", "-i", "sine=duration=2", "-metadata", "title=One"]).arg(path).status();
    if !made.is_ok_and(|s| s.success()) {
        eprintln!("ffmpeg not found; skipping");
        return false;
    }
    let mut f = lofty::read_from_path(path).unwrap();
    let t = f.primary_tag_mut().unwrap();
    for (k, v) in tags {
        t.push_unchecked(TagItem::new(k.clone(), ItemValue::Text((*v).into())));
    }
    t.save_to_path(path, WriteOptions::default()).unwrap();
    true
}

fn said(path: &Path) -> Vec<String> {
    let f = lofty::read_from_path(path).unwrap();
    let mut v: Vec<String> = f.primary_tag().unwrap().items().map(|i| format!("{:?}={}", i.key(), i.value().text().unwrap_or(""))).collect();
    // (the order of a song's artists, or its genres, counts; which comes first of an artist and a genre doesn't)
    v.sort_by(|a, b| a.split('=').next().cmp(&b.split('=').next()));
    v
}

#[tokio::test]
async fn undo_gives_back_every_artist_and_genre_and_the_full_date() {
    let dir = tempfile::tempdir().unwrap();
    let music = dir.path().join("music");
    std::fs::create_dir_all(&music).unwrap();
    let other = |n: &str| ItemKey::Unknown(n.to_string());
    let had = [
        (ItemKey::TrackArtist, "Alpha"),
        (ItemKey::TrackArtist, "Guest"),
        (ItemKey::Genre, "Rock"),
        (ItemKey::Genre, "Pop"),
        (ItemKey::RecordingDate, "1994-05-12"),
        (ItemKey::TrackNumber, "3"),
    ];
    let flac = [&had[..], &[(other("ALBUM ARTIST"), "Alpha Band")]].concat();
    if !tone(&music.join("a.flac"), &flac) || !tone(&music.join("a.mp3"), &had) || !tone(&music.join("a.m4a"), &had) {
        return;
    }
    let cfg = Config {
        data_dir: dir.path().join("data"),
        libraries: vec![LibraryConfig { name: "Music".into(), path: music.clone(), sentinel: None, scan_threads: None }],
        ..Config::default()
    };
    std::fs::create_dir_all(&cfg.data_dir).unwrap();
    let pool = db::open(&cfg.data_dir.join("conductor.db")).await.unwrap();
    let secrets = Secrets::load_or_create(&cfg.data_dir.join("secret.key")).unwrap();
    let libs = library::ensure_libraries(&pool, &cfg.libraries).await.unwrap();
    let st = Arc::new(AppState::new(pool, secrets, cfg, libs));
    library::scan(&st.db, &st.libs, &st.scan, false).await.unwrap();
    let new: Patch = [("artist", json!("Else")), ("albumArtist", json!("Else")), ("genre", json!("Jazz")), ("year", json!(2001)), ("track", json!(9))]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
    for name in ["a.flac", "a.mp3", "a.m4a"] {
        let path = music.join(name);
        let id: String = sqlx::query_scalar("SELECT id FROM track WHERE rel_path = ?").bind(name).fetch_one(&st.db).await.unwrap();
        let before = said(&path);
        assert_eq!(name == "a.flac", before.iter().any(|t| t.contains("Alpha Band")), "{name}: {before:?}");
        let artist = library::read_meta(&path).artist;
        assert!(before.iter().any(|t| t == "TrackArtist=Guest") && before.iter().any(|t| t.ends_with("=1994-05-12")), "{name}: {before:?}");
        assert_eq!(tags::set(&st, "tester", &id, &new, false).await.unwrap().kept_here, 0, "{name}");
        assert_eq!(library::read_meta(&path).artist, "Else", "{name}");
        // (what undo would bring back is said as details are)
        let song = tags::song(&st.db, &id).await.unwrap().unwrap();
        let shown = tags::shown(&st, &song).await.unwrap()["before"].clone();
        assert_eq!((shown["artist"].clone(), shown["year"].clone()), (json!(artist), json!(1994)), "{name}: {shown}");
        assert!(shown.as_object().unwrap().keys().all(|k| tags::FIELDS.contains(&k.as_str())), "{name}: {shown}");
        tags::undo(&st, "tester", &id).await.unwrap();
        assert_eq!(said(&path), before, "{name}");
    }
}
