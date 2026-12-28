//! Songs whose files get another name or another folder: the same songs, so what's kept by their ids (hearts, plays,
//! playlists, queues) stays theirs.

use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
};

use conductor::{
    config::LibraryConfig,
    db::{self, Db},
    library::{self, ScanReport, ScanStatus},
};

/// A tone of this many tenths of a second with these tags. False without ffmpeg: nothing to test with.
fn tone(path: &Path, tenths: u32, tags: &[&str]) -> bool {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut c = Command::new("ffmpeg");
    c.args(["-v", "error", "-y", "-f", "lavfi", "-i", &format!("sine=frequency=330:duration={}", tenths as f64 / 10.0)]);
    for t in tags {
        c.args(["-metadata", t]);
    }
    c.arg(path).status().is_ok_and(|s| s.success())
}

fn song(path: &Path, title: &str, tenths: u32) -> bool {
    tone(path, tenths, &[&format!("title={title}"), "artist=Alpha", "album=First"])
}

fn when(path: &Path, secs: u64) {
    let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
    std::fs::File::options().write(true).open(path).unwrap().set_modified(t).unwrap();
}

struct Home {
    db: Db,
    dir: tempfile::TempDir,
}

impl Home {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db = db::open(&dir.path().join("conductor.db")).await.unwrap();
        Self { db, dir }
    }
    fn at(&self, p: &str) -> PathBuf {
        self.dir.path().join(p)
    }
    fn mv(&self, a: &str, b: &str) {
        std::fs::create_dir_all(self.at(b).parent().unwrap()).unwrap();
        std::fs::rename(self.at(a), self.at(b)).unwrap();
    }
    /// A start with these music folders (name, folder), and a scan.
    async fn scan(&self, libs: &[(&str, &str)]) -> ScanReport {
        let libs: Vec<LibraryConfig> =
            libs.iter().map(|(n, p)| LibraryConfig { name: (*n).into(), path: self.at(p), sentinel: None, scan_threads: None }).collect();
        let libs = library::ensure_libraries(&self.db, &libs).await.unwrap();
        library::scan(&self.db, &libs, &Arc::new(ScanStatus::default()), false).await.unwrap()
    }
    /// The songs there are: (id, folder/file), by file.
    async fn songs(&self) -> Vec<(String, String)> {
        let rows: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT t.id, l.root_path, t.rel_path FROM track t JOIN library l ON l.id = t.library_id WHERE t.missing_since IS NULL",
        )
        .fetch_all(&self.db)
        .await
        .unwrap();
        let root = self.dir.path().to_string_lossy().to_string();
        let mut out: Vec<(String, String)> =
            rows.into_iter().map(|(id, lib, rel)| (id, format!("{}/{rel}", lib[root.len()..].trim_matches(['/', '\\'])).replace('\\', "/"))).collect();
        out.sort_by(|a, b| a.1.cmp(&b.1));
        out
    }
    async fn files(&self) -> Vec<String> {
        self.songs().await.into_iter().map(|s| s.1).collect()
    }
    async fn id(&self, file: &str) -> String {
        self.songs().await.into_iter().find(|s| s.1 == file).unwrap_or_else(|| panic!("no song at {file}")).0
    }
}

const M: &[(&str, &str)] = &[("Music", "m")];

#[tokio::test]
async fn a_renamed_or_moved_song_stays_the_same_song() {
    let h = Home::new().await;
    if !song(&h.at("m/A/01 One.flac"), "One", 20) {
        return;
    }
    song(&h.at("m/A/02 Two.flac"), "Two", 20);
    tone(&h.at("m/A/untagged.flac"), 21, &[]);
    h.scan(M).await;
    let (one, two, none) = (h.id("m/A/01 One.flac").await, h.id("m/A/02 Two.flac").await, h.id("m/A/untagged.flac").await);

    // another name, another folder, and a file without tags
    h.mv("m/A/01 One.flac", "m/A/1. One.flac");
    h.mv("m/A/02 Two.flac", "m/B/02 Two.flac");
    h.mv("m/A/untagged.flac", "m/A/named.flac");
    let rep = h.scan(M).await;
    assert_eq!((rep.moved, rep.added, rep.missing), (3, 0, 0), "{rep:?}");
    assert_eq!((h.id("m/A/1. One.flac").await, h.id("m/B/02 Two.flac").await, h.id("m/A/named.flac").await), (one.clone(), two, none));
    assert_eq!(h.songs().await.len(), 3);
    // the next scan has nothing to do
    let rep = h.scan(M).await;
    assert_eq!((rep.moved, rep.added, rep.updated, rep.missing, rep.unchanged), (0, 0, 0, 0, 3), "{rep:?}");

    // another song at the old name is another song, and stays one
    song(&h.at("m/A/01 One.flac"), "Else", 30);
    let rep = h.scan(M).await;
    assert_eq!((rep.moved, rep.added), (0, 1), "{rep:?}");
    let other = h.id("m/A/01 One.flac").await;
    assert_ne!(other, one);
    let rep = h.scan(M).await;
    assert_eq!((rep.added, rep.updated, rep.unchanged), (0, 0, 4), "{rep:?}");

    // back to a name it had
    std::fs::remove_file(h.at("m/A/01 One.flac")).unwrap();
    h.scan(M).await;
    h.mv("m/A/1. One.flac", "m/C/01 One.flac");
    h.scan(M).await;
    h.mv("m/C/01 One.flac", "m/A/1. One.flac");
    h.scan(M).await;
    assert_eq!(h.id("m/A/1. One.flac").await, one);
}

#[tokio::test]
async fn a_song_whose_tags_or_kind_changed_as_it_moved_is_followed_too() {
    let h = Home::new().await;
    let track = |n: u32| format!("track={n}");
    if !tone(&h.at("m/01 One.mp3"), 50, &["title=One", "artist=Alpha", "album=First", &track(1), "genre=Pop"]) {
        return;
    }
    tone(&h.at("m/02 Two.flac"), 50, &["title=Two", "artist=Alpha", "album=First", &track(2)]);
    tone(&h.at("m/03 Three.flac"), 50, &["title=Three", "artist=Alpha", "album=First", &track(3)]);
    h.scan(M).await;
    let (one, two, three) = (h.id("m/01 One.mp3").await, h.id("m/02 Two.flac").await, h.id("m/03 Three.flac").await);
    for f in ["01 One.mp3", "02 Two.flac", "03 Three.flac"] {
        std::fs::remove_file(h.at("m").join(f)).unwrap();
    }
    // an MP3 replaced with a FLAC; a genre added by a tagger that also renamed it; a much longer version, which is
    // another song
    tone(&h.at("m/01 One.flac"), 50, &["title=One", "artist=Alpha", "album=First", &track(1)]);
    tone(&h.at("m/2 - Two.flac"), 50, &["title=Two", "artist=Alpha", "album=First", &track(2), "genre=Rock"]);
    tone(&h.at("m/3 - Three.flac"), 120, &["title=Three", "artist=Alpha", "album=First", &track(3)]);
    let rep = h.scan(M).await;
    assert_eq!((rep.moved, rep.added, rep.missing), (2, 1, 1), "{rep:?}");
    assert_eq!((h.id("m/01 One.flac").await, h.id("m/2 - Two.flac").await), (one, two));
    assert_ne!(h.id("m/3 - Three.flac").await, three);
}

/// A tagger that also renames the files (Picard) writes other quotes, and a disc number where there was none.
#[tokio::test]
async fn a_song_a_tagger_renamed_is_followed() {
    let h = Home::new().await;
    if !tone(&h.at("m/a/dont.flac"), 50, &["title=Don't Stop - Now", "artist=Alpha", "album=It's First", "track=1"]) {
        return;
    }
    h.scan(M).await;
    let one = h.id("m/a/dont.flac").await;
    std::fs::remove_file(h.at("m/a/dont.flac")).unwrap();
    tone(&h.at("m/Alpha/01 Dont.flac"), 50, &["title=Don’t Stop – Now", "artist=Alpha", "album=It’s First", "track=1", "disc=1", "genre=Pop"]);
    let rep = h.scan(M).await;
    assert_eq!((rep.moved, rep.added, rep.missing), (1, 0, 0), "{rep:?}");
    assert_eq!(h.id("m/Alpha/01 Dont.flac").await, one);
}

#[tokio::test]
async fn songs_are_never_followed_by_guessing() {
    let h = Home::new().await;
    if !song(&h.at("m/a/One.flac"), "One", 20) {
        return;
    }
    let copy = |to: &str| {
        std::fs::create_dir_all(h.at(to).parent().unwrap()).unwrap();
        std::fs::copy(h.at("m/a/One.flac"), h.at(to)).unwrap();
    };
    h.scan(M).await;
    let one = h.id("m/a/One.flac").await;
    // a copy beside the song: two songs
    copy("m/b/One.flac");
    let rep = h.scan(M).await;
    assert_eq!((rep.moved, rep.added), (0, 1), "{rep:?}");
    let two = h.id("m/b/One.flac").await;
    assert_ne!(one, two);
    // the song gone and two copies there: either could be it, so neither is
    copy("m/c/1.flac");
    copy("m/c/2.flac");
    std::fs::remove_file(h.at("m/a/One.flac")).unwrap();
    let rep = h.scan(M).await;
    assert_eq!((rep.moved, rep.added, rep.missing), (0, 2, 1), "{rep:?}");
    // its file back: it's back
    h.mv("m/c/1.flac", "m/a/One.flac");
    h.scan(M).await;
    assert_eq!(h.id("m/a/One.flac").await, one);
    // two songs as long as each other and written at the same second, without tags that tell them apart by more
    // than their titles: one gone as the other arrives
    song(&h.at("m/d/x.flac"), "Kick", 20);
    when(&h.at("m/d/x.flac"), 1_700_000_000);
    h.scan(M).await;
    let kick = h.id("m/d/x.flac").await;
    std::fs::remove_file(h.at("m/d/x.flac")).unwrap();
    song(&h.at("m/d/y.flac"), "Toms", 20);
    when(&h.at("m/d/y.flac"), 1_700_000_000);
    h.scan(M).await;
    assert_ne!(h.id("m/d/y.flac").await, kick);
}

#[tokio::test]
async fn a_whole_folder_moved_is_followed_and_a_half_connected_drive_is_left_alone() {
    let h = Home::new().await;
    if !song(&h.at("m/x/0.flac"), "Same", 20) {
        return;
    }
    // thirty files alike: told apart by their names
    for i in 1..30 {
        std::fs::copy(h.at("m/x/0.flac"), h.at(&format!("m/x/{i}.flac"))).unwrap();
    }
    song(&h.at("m/x/other.flac"), "Other", 30);
    h.scan(M).await;
    let before = h.songs().await;
    h.mv("m/x", "m/y");
    let rep = h.scan(M).await;
    assert_eq!((rep.moved, rep.added, rep.missing, rep.skipped_missing_guard), (31, 0, 0, false), "{rep:?}");
    let want: Vec<(String, String)> = before.into_iter().map(|(id, f)| (id, f.replace("/x/", "/y/"))).collect();
    assert_eq!(h.songs().await, want);

    // twenty of them out of reach, and one like them somewhere new: nothing is taken for gone, or for moved
    h.mv("m/y/other.flac", "aside/other.flac");
    for i in 1..20 {
        h.mv(&format!("m/y/{i}.flac"), &format!("aside/{i}.flac"));
    }
    std::fs::create_dir_all(h.at("m/z")).unwrap();
    std::fs::copy(h.at("aside/other.flac"), h.at("m/z/other.flac")).unwrap();
    let rep = h.scan(M).await;
    assert_eq!((rep.moved, rep.added, rep.missing, rep.skipped_missing_guard), (0, 1, 0, true), "{rep:?}");
    h.mv("aside/other.flac", "m/y/other.flac");
    for i in 1..20 {
        h.mv(&format!("aside/{i}.flac"), &format!("m/y/{i}.flac"));
    }
    h.scan(M).await;
    let now = h.songs().await;
    assert_eq!(now.len(), 32);
    assert!(want.iter().all(|s| now.contains(s)), "every song is itself");
}

#[tokio::test]
async fn a_song_moved_to_another_music_folder_is_followed() {
    const TWO: &[(&str, &str)] = &[("Music", "m"), ("More", "n")];
    let h = Home::new().await;
    if !song(&h.at("m/One.flac"), "One", 20) {
        return;
    }
    song(&h.at("m/Stays.flac"), "Stays", 30);
    song(&h.at("n/Two.flac"), "Two", 20);
    song(&h.at("n/Stays.flac"), "Stays too", 30);
    h.scan(TWO).await;
    let (one, two) = (h.id("m/One.flac").await, h.id("n/Two.flac").await);
    // each to the other, whichever is looked at first
    h.mv("m/One.flac", "n/a/One.flac");
    h.mv("n/Two.flac", "m/a/Two.flac");
    let rep = h.scan(TWO).await;
    assert_eq!((rep.moved, rep.added, rep.missing), (2, 0, 0), "{rep:?}");
    assert_eq!((h.id("n/a/One.flac").await, h.id("m/a/Two.flac").await), (one.clone(), two));
    // gone in one scan and back somewhere else in a later one
    h.mv("n/a/One.flac", "aside.flac");
    h.scan(TWO).await;
    assert_eq!(h.files().await.len(), 3);
    h.mv("aside.flac", "m/b/One.flac");
    h.scan(TWO).await;
    assert_eq!(h.id("m/b/One.flac").await, one);
}

#[tokio::test]
async fn a_fix_kept_on_the_server_moves_with_its_song() {
    let h = Home::new().await;
    if !song(&h.at("m/One.flac"), "One", 20) {
        return;
    }
    h.scan(M).await;
    let one = h.id("m/One.flac").await;
    sqlx::query("INSERT INTO tag_edit (track_id, fields_json, before_json, in_file, at) VALUES (?, '{\"title\":\"Uno\"}', '{\"title\":\"One\"}', 0, 1)")
        .bind(&one)
        .execute(&h.db)
        .await
        .unwrap();
    sqlx::query("UPDATE track SET title = 'Uno' WHERE id = ?").bind(&one).execute(&h.db).await.unwrap();
    // (a song Conductor filed: where it filed it goes along)
    sqlx::query("INSERT INTO request (key, title, artists_json, status, rel, local_id, asked_at) VALUES ('dz-t-1', 'One', '[]', 'done', 'One.flac', ?, 1)")
        .bind(&one)
        .execute(&h.db)
        .await
        .unwrap();
    h.mv("m/One.flac", "m/a/One.flac");
    h.scan(M).await;
    assert_eq!(h.id("m/a/One.flac").await, one);
    let (title, rel): (String, String) =
        sqlx::query_as("SELECT t.title, r.rel FROM track t JOIN request r ON r.local_id = t.id").fetch_one(&h.db).await.unwrap();
    assert_eq!((title.as_str(), rel.as_str()), ("Uno", "a/One.flac"));
}

fn copy_folder(from: &Path, to: &Path) {
    for e in walkdir::WalkDir::new(from) {
        let e = e.unwrap();
        let to = to.join(e.path().strip_prefix(from).unwrap());
        if e.file_type().is_dir() {
            std::fs::create_dir_all(to).unwrap();
        } else {
            std::fs::copy(e.path(), to).unwrap();
        }
    }
}

#[tokio::test]
async fn music_copied_to_another_folder_is_the_same_music() {
    let h = Home::new().await;
    if !song(&h.at("m/A/One.flac"), "One", 20) {
        return;
    }
    song(&h.at("m/A/Two.flac"), "Two", 20);
    tone(&h.at("m/A/untagged.flac"), 21, &[]);
    h.scan(M).await;
    let before = h.songs().await;
    // copied to a bigger drive (the files have the time of the copy), and the settings pointed there, with the old
    // folder still in its place
    copy_folder(&h.at("m"), &h.at("big"));
    for f in ["One", "Two", "untagged"] {
        when(&h.at(&format!("big/A/{f}.flac")), 1_700_000_000);
    }
    let rep = h.scan(&[("Music", "big")]).await;
    assert_eq!((rep.moved, rep.added, rep.missing), (3, 0, 0), "{rep:?}");
    let want: Vec<(String, String)> = before.iter().map(|(id, f)| (id.clone(), f.replacen("m/", "big/", 1))).collect();
    assert_eq!(h.songs().await, want, "each song once, in the new folder, with its id");
    // the old folder deleted later: nothing changes
    std::fs::remove_dir_all(h.at("m")).unwrap();
    h.scan(&[("Music", "big")]).await;
    assert_eq!(h.songs().await, want);
}

#[tokio::test]
async fn a_folder_taken_out_of_the_settings_takes_its_songs_with_it() {
    let h = Home::new().await;
    if !song(&h.at("m/One.flac"), "One", 20) {
        return;
    }
    song(&h.at("n/Two.flac"), "Two", 30);
    h.scan(&[("Music", "m"), ("More", "n")]).await;
    let two = h.id("n/Two.flac").await;
    // (another folder isn't connected: which songs are left can't be told yet)
    let rep = h.scan(&[("Music", "m"), ("Else", "nowhere")]).await;
    assert_eq!((rep.missing, h.files().await.len()), (0, 2), "{rep:?}");
    let rep = h.scan(M).await;
    assert_eq!((rep.missing, h.files().await), (1, vec!["m/One.flac".to_string()]), "{rep:?}");
    // no music folders at all (settings that weren't found, say): nothing is decided
    h.scan(&[]).await;
    assert_eq!(h.files().await.len(), 1);
    // back in the settings: its songs are back as they were
    h.scan(&[("Music", "m"), ("More", "n")]).await;
    assert_eq!(h.id("n/Two.flac").await, two);
}

#[tokio::test]
async fn songs_listed_twice_since_a_move_are_put_right() {
    let h = Home::new().await;
    if !song(&h.at("m/One.flac"), "One", 20) {
        return;
    }
    song(&h.at("m/Two.flac"), "Two", 30);
    song(&h.at("m/Only here.flac"), "Only here", 40);
    h.scan(M).await;
    let (one, two) = (h.id("m/One.flac").await, h.id("m/Two.flac").await);
    // the state an earlier Conductor left: every song there twice, once in the old folder
    copy_folder(&h.at("m"), &h.at("big"));
    std::fs::remove_file(h.at("big/Only here.flac")).unwrap();
    let rep = h.scan(&[("Music", "m"), ("Big", "big")]).await;
    assert_eq!((rep.moved, rep.added), (0, 2), "while both folders are used they're two songs each: {rep:?}");
    let (one2, two2) = (h.id("big/One.flac").await, h.id("big/Two.flac").await);
    let sql = |q: String| {
        let db = h.db.clone();
        async move { sqlx::raw_sql(sqlx::AssertSqlSafe(q)).execute(&db).await.unwrap() }
    };
    sql(format!(
        "INSERT INTO user (id, name, password_enc, created_at) VALUES ('u', 'u', '', 1);
         INSERT INTO annotation (user_id, item_kind, item_id, play_count, last_played, rating, starred_at) VALUES
            ('u', 'track', '{one}', 5, 100, 4, 50), ('u', 'track', '{one2}', 2, 200, 0, NULL), ('u', 'track', '{two}', 1, 10, 0, 60);
         INSERT INTO play (user_id, track_id, played_at) VALUES ('u', '{one}', 100), ('u', '{one2}', 200);
         INSERT INTO playlist (id, owner_id, name, created_at, updated_at) VALUES ('p', 'u', 'P', 1, 1);
         INSERT INTO playlist_entry (playlist_id, position, track_id) VALUES ('p', 0, '{two}'), ('p', 1, '{one}');
         INSERT INTO play_queue (user_id, track_ids, current, changed_at) VALUES ('u', '[\"{one}\",\"{two2}\"]', '{one}', 1);"
    ))
    .await;
    let rep = h.scan(&[("Big", "big")]).await;
    assert_eq!((rep.added, rep.missing), (0, 3), "{rep:?}");
    assert_eq!(h.songs().await, [(one2.clone(), "big/One.flac".to_string()), (two2.clone(), "big/Two.flac".to_string())]);
    type Kept = (String, i64, Option<i64>, i64, Option<i64>);
    let kept: Vec<Kept> = sqlx::query_as("SELECT item_id, play_count, last_played, rating, starred_at FROM annotation ORDER BY play_count DESC")
        .fetch_all(&h.db)
        .await
        .unwrap();
    assert_eq!(kept, [(one2.clone(), 7, Some(200), 4, Some(50)), (two2.clone(), 1, Some(10), 0, Some(60))]);
    let plays: Vec<String> = sqlx::query_scalar("SELECT track_id FROM play").fetch_all(&h.db).await.unwrap();
    assert_eq!(plays, [one2.clone(), one2.clone()]);
    let list: Vec<String> = sqlx::query_scalar("SELECT track_id FROM playlist_entry ORDER BY position").fetch_all(&h.db).await.unwrap();
    assert_eq!(list, [two2.clone(), one2.clone()]);
    let queue: (String, String) = sqlx::query_as("SELECT track_ids, current FROM play_queue").fetch_one(&h.db).await.unwrap();
    assert_eq!(queue, (format!("[\"{one2}\",\"{two2}\"]"), one2));
}

#[tokio::test]
async fn a_file_seen_while_it_was_still_being_copied_is_the_same_song_too() {
    let h = Home::new().await;
    if !song(&h.at("m/One.flac"), "One", 20) {
        return;
    }
    song(&h.at("m/Two.flac"), "Two", 60);
    h.scan(M).await;
    let two = h.id("m/Two.flac").await;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO user (id, name, password_enc, created_at) VALUES ('u', 'u', '', 1);
         INSERT INTO annotation (user_id, item_kind, item_id, play_count, starred_at) VALUES ('u', 'track', '{two}', 5, 50);"
    )))
    .execute(&h.db)
    .await
    .unwrap();
    // the settings point at the new folder already, and half of a song is there
    std::fs::create_dir_all(h.at("big")).unwrap();
    std::fs::copy(h.at("m/One.flac"), h.at("big/One.flac")).unwrap();
    let whole = std::fs::read(h.at("m/Two.flac")).unwrap();
    std::fs::write(h.at("big/Two.flac"), &whole[..whole.len() / 2]).unwrap();
    h.scan(&[("Music", "big")]).await;
    // the rest arrives
    std::fs::write(h.at("big/Two.flac"), &whole).unwrap();
    h.scan(&[("Music", "big")]).await;
    let kept: Vec<(String, i64, Option<i64>)> =
        sqlx::query_as("SELECT item_id, play_count, starred_at FROM annotation").fetch_all(&h.db).await.unwrap();
    assert_eq!(kept, [(h.id("big/Two.flac").await, 5, Some(50))], "its heart and plays are on the song that's listed");
}
