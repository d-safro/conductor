//! Personal libraries: one set of files on the server, a library per account.
//!
//! - The **shared library** is everything the server had before 1.10 and whatever arrives without someone with
//!   their own library asking for it: files copied into a music folder, Lidarr's albums, songs fetched for accounts
//!   that share the library.
//! - An account either **shares** that library (as every account did before; `user.library_mode = 'shared'`) or has
//!   its **own** (`'own'`): then it sees only the songs it added (`user_track`), in every list, search and mix.
//! - A song fetched only for accounts with their own library is **personal** (`track.personal`): it isn't in the
//!   shared library. Anyone else gets it by adding it, and it's the same file for all of them.
//!
//! A song joins your library when you heart it or rate it 4 or 5 (triggers on `annotation`, so every way a heart is
//! made counts), heart its album, add it to a playlist of yours, or ask for it (`addToLibrary`, a download that
//! arrives). Libraries decide what is listed, not what may be played: any song can be played by its id (a shared
//! playlist, a Jam, a search result marked `inLibrary: false`).

use std::collections::HashSet;

use anyhow::Result;
use serde_json::json;

use crate::{
    api::AppState,
    db::{Db, now},
    live::Audience,
};

/// `s` as an SQL text value.
fn lit(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// What of the server an account's lists show.
#[derive(Clone, Debug, PartialEq)]
pub enum Scope {
    /// Everything: an account that shares the library, on a server where no song is personal.
    All,
    /// The shared library and the personal songs this account added (the account's id, as SQL).
    Shared(String),
    /// Only what this account added.
    Own(String),
}

impl Scope {
    pub async fn of(db: &Db, user_id: &str, own: bool) -> Self {
        if own {
            return Self::Own(lit(user_id));
        }
        let personal: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM track WHERE personal = 1)").fetch_one(db).await.unwrap_or(false);
        if personal { Self::Shared(lit(user_id)) } else { Self::All }
    }

    /// The scope of the account with this id (one that isn't there any more shares the library).
    pub async fn of_user(db: &Db, user_id: &str) -> Self {
        let own: bool = sqlx::query_scalar("SELECT library_mode = 'own' FROM user WHERE id = ?")
            .bind(user_id)
            .fetch_optional(db)
            .await
            .ok()
            .flatten()
            .unwrap_or(false);
        Self::of(db, user_id, own).await
    }

    pub fn is_all(&self) -> bool {
        *self == Self::All
    }

    /// SQL: the song `t` (a table name or alias of `track`) is in the library.
    pub fn track(&self, t: &str) -> String {
        match self {
            Self::All => "1".into(),
            Self::Shared(u) => format!(
                "({t}.personal = 0 OR EXISTS (SELECT 1 FROM user_track sut WHERE sut.user_id = {u} AND sut.track_id = {t}.id))"
            ),
            Self::Own(u) => format!("EXISTS (SELECT 1 FROM user_track sut WHERE sut.user_id = {u} AND sut.track_id = {t}.id)"),
        }
    }

    /// SQL: the album `al` has a song in the library.
    pub fn album(&self, al: &str) -> String {
        match self {
            Self::All => "1".into(),
            _ => format!(
                "EXISTS (SELECT 1 FROM track st WHERE st.album_id = {al}.id AND st.missing_since IS NULL AND {})",
                self.track("st")
            ),
        }
    }

    /// SQL: the number of the album's songs in the library, and their length in ms.
    pub fn album_songs(&self, al: &str) -> (String, String) {
        let of = |what: &str| {
            format!(
                "(SELECT {what} FROM track st WHERE st.album_id = {al}.id AND st.missing_since IS NULL AND {})",
                self.track("st")
            )
        };
        (of("COUNT(*)"), of("COALESCE(SUM(st.duration_ms), 0)"))
    }

    /// SQL: the artist `ar` has an album with a song in the library.
    pub fn artist(&self, ar: &str) -> String {
        match self {
            Self::All => "1".into(),
            _ => format!(
                "EXISTS (SELECT 1 FROM album sa JOIN track st ON st.album_id = sa.id
                          WHERE sa.artist_id = {ar}.id AND st.missing_since IS NULL AND {})",
                self.track("st")
            ),
        }
    }

    /// SQL: how many of the artist's albums have a song in the library.
    pub fn artist_albums(&self, ar: &str) -> String {
        format!("(SELECT COUNT(*) FROM album sa WHERE sa.artist_id = {ar}.id AND sa.song_count > 0 AND {})", self.album("sa"))
    }

    /// Which songs / albums / artists of the server are in the library, for telling them apart in memory (search).
    pub async fn has(&self, db: &Db, kind: Kind) -> Has {
        let (table, alias, cond) = match kind {
            Kind::Song => ("track", "t", self.track("t")),
            Kind::Album => ("album", "al", self.album("al")),
            Kind::Artist => ("artist", "ar", self.artist("ar")),
        };
        let ids = |sql: String| async move {
            sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(sql)).fetch_all(db).await.unwrap_or_default().into_iter().collect()
        };
        match self {
            Self::All => Has::All,
            // few are left out
            Self::Shared(_) => Has::AllBut(ids(format!("SELECT {alias}.id FROM {table} {alias} WHERE NOT ({cond})")).await),
            Self::Own(u) if kind == Kind::Song => Has::Only(ids(format!("SELECT track_id FROM user_track WHERE user_id = {u}")).await),
            Self::Own(_) => Has::Only(ids(format!("SELECT {alias}.id FROM {table} {alias} WHERE {cond}")).await),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Song,
    Album,
    Artist,
}

/// The ids in a library (see [`Scope::has`]).
pub enum Has {
    All,
    AllBut(HashSet<String>),
    Only(HashSet<String>),
}

impl Has {
    pub fn has(&self, id: &str) -> bool {
        match self {
            Self::All => true,
            Self::AllBut(out) => !out.contains(id),
            Self::Only(ids) => ids.contains(id),
        }
    }
    pub fn is_all(&self) -> bool {
        matches!(self, Self::All)
    }
}

/// Tell the account's apps its library changed (they fetch it again).
pub fn changed(st: &AppState, user_id: &str) {
    st.live.publish("library", Audience::User(user_id.to_string()), json!({}));
}

/// Put these songs in the account's library. Songs that aren't there (or are gone) are skipped, and so are songs of
/// the shared library for an account that shares it (they're in its library as it is). Returns how many joined.
pub async fn add_tracks(db: &Db, user_id: &str, track_ids: &[String]) -> Result<u64> {
    let mut added = 0;
    let at = now();
    let mut tx = db.begin().await?;
    for id in track_ids {
        added += sqlx::query(
            "INSERT OR IGNORE INTO user_track (user_id, track_id, added_at)
             SELECT u.id, t.id, ?3 FROM track t JOIN user u ON u.id = ?1
              WHERE t.id = ?2 AND t.missing_since IS NULL AND (u.library_mode = 'own' OR t.personal = 1)",
        )
        .bind(user_id)
        .bind(id)
        .bind(at)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    }
    tx.commit().await?;
    Ok(added)
}

/// `add_tracks`, and the account's apps hear when anything joined.
pub async fn add_and_tell(st: &AppState, user_id: &str, track_ids: &[String]) -> Result<u64> {
    let n = add_tracks(&st.db, user_id, track_ids).await?;
    if n > 0 {
        changed(st, user_id);
    }
    Ok(n)
}

/// The songs on the server that an id stands for: a song, an album's songs, or an artist's (theirs and the ones on
/// their albums). None: no such song, album or artist.
pub async fn tracks_of(db: &Db, id: &str) -> Result<Option<Vec<String>>> {
    let song: Option<String> =
        sqlx::query_scalar("SELECT id FROM track WHERE id = ? AND missing_since IS NULL").bind(id).fetch_optional(db).await?;
    if let Some(s) = song {
        return Ok(Some(vec![s]));
    }
    let album: Vec<String> =
        sqlx::query_scalar("SELECT id FROM track WHERE album_id = ? AND missing_since IS NULL").bind(id).fetch_all(db).await?;
    if !album.is_empty() {
        return Ok(Some(album));
    }
    let artist: Vec<String> = sqlx::query_scalar(
        "SELECT t.id FROM track t JOIN album al ON al.id = t.album_id
          WHERE (t.artist_id = ?1 OR al.artist_id = ?1) AND t.missing_since IS NULL",
    )
    .bind(id)
    .fetch_all(db)
    .await?;
    Ok(if artist.is_empty() { None } else { Some(artist) })
}

/// What `remove_tracks` did.
#[derive(Default)]
pub struct Removed {
    /// taken out of the account's library
    pub removed: Vec<String>,
    /// songs of the shared library, which an account that shares it can't take out of its own
    pub shared: Vec<String>,
}

/// Take these songs out of the account's library (their hearts go with them: a hearted song is in the library).
/// The files stay: they're everyone's. Playlists keep the songs.
pub async fn remove_tracks(db: &Db, user_id: &str, track_ids: &[String]) -> Result<Removed> {
    let own: bool = sqlx::query_scalar("SELECT library_mode = 'own' FROM user WHERE id = ?")
        .bind(user_id)
        .fetch_optional(db)
        .await?
        .unwrap_or(false);
    let mut out = Removed::default();
    let mut tx = db.begin().await?;
    for id in track_ids {
        let gone = sqlx::query("DELETE FROM user_track WHERE user_id = ? AND track_id = ?")
            .bind(user_id)
            .bind(id)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        let personal: Option<bool> =
            sqlx::query_scalar("SELECT personal FROM track WHERE id = ?").bind(id).fetch_optional(&mut *tx).await?;
        if !own && personal == Some(false) {
            out.shared.push(id.clone());
            continue;
        }
        if gone > 0 {
            sqlx::query("UPDATE annotation SET starred_at = NULL WHERE user_id = ? AND item_kind = 'track' AND item_id = ?")
                .bind(user_id)
                .bind(id)
                .execute(&mut *tx)
                .await?;
            out.removed.push(id.clone());
        }
    }
    // an album none of whose songs are left isn't a liked album any more
    sqlx::query(
        "UPDATE annotation SET starred_at = NULL
          WHERE user_id = ?1 AND item_kind = 'album' AND starred_at IS NOT NULL
            AND (SELECT library_mode FROM user WHERE id = ?1) = 'own'
            AND NOT EXISTS (SELECT 1 FROM track t JOIN user_track ut ON ut.track_id = t.id AND ut.user_id = ?1
                             WHERE t.album_id = annotation.item_id AND t.missing_since IS NULL)
            AND EXISTS (SELECT 1 FROM track t WHERE t.album_id = annotation.item_id)",
    )
    .bind(user_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(out)
}

/// How an account that gets its own library starts.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Start {
    /// with the shared library as it is now (nothing disappears for it; from here on it grows by itself)
    Shared,
    /// with what is its own: the songs it hearted or rated 4 or 5, its liked albums, the songs of its playlists
    Mine,
}

/// Give an account its own library, or have it share the server's again. Going back to sharing keeps what it
/// added (its personal songs stay in its library).
pub async fn set_mode(db: &Db, user_id: &str, own: bool, start: Start) -> Result<()> {
    let mut tx = db.begin().await?;
    let was: Option<bool> =
        sqlx::query_scalar("SELECT library_mode = 'own' FROM user WHERE id = ?").bind(user_id).fetch_optional(&mut *tx).await?;
    let Some(was) = was else { anyhow::bail!("no such user") };
    if own && !was {
        let at = now();
        if start == Start::Shared {
            sqlx::query(
                "INSERT OR IGNORE INTO user_track (user_id, track_id, added_at)
                 SELECT ?1, id, ?2 FROM track WHERE personal = 0 AND missing_since IS NULL",
            )
            .bind(user_id)
            .bind(at)
            .execute(&mut *tx)
            .await?;
        } else {
            sqlx::query(
                "INSERT OR IGNORE INTO user_track (user_id, track_id, added_at)
                 SELECT ?1, t.id, ?2 FROM track t
                  WHERE t.missing_since IS NULL AND (
                        t.id IN (SELECT item_id FROM annotation WHERE user_id = ?1 AND item_kind = 'track'
                                    AND (starred_at IS NOT NULL OR rating >= 4))
                     OR t.album_id IN (SELECT item_id FROM annotation WHERE user_id = ?1 AND item_kind = 'album'
                                          AND starred_at IS NOT NULL)
                     OR t.id IN (SELECT e.track_id FROM playlist_entry e JOIN playlist p ON p.id = e.playlist_id
                                  WHERE p.owner_id = ?1 AND p.rules_json IS NULL
                                    AND p.id NOT IN (SELECT playlist_id FROM mix_playlist)
                                    AND p.id NOT IN (SELECT value FROM setting WHERE key = 'trial_playlist:' || ?1)))",
            )
            .bind(user_id)
            .bind(at)
            .execute(&mut *tx)
            .await?;
        }
    }
    sqlx::query("UPDATE user SET library_mode = ? WHERE id = ?")
        .bind(if own { "own" } else { "shared" })
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// A song Conductor fetched has just arrived as `track_id`: when everyone who asked for it (a heart, a playlist, a
/// play that put it on trial, a mix) has their own library, it's personal, not part of the shared library.
pub async fn arrived(st: &AppState, key: &str, track_id: &str) -> Result<()> {
    let (asked, sharing): (i64, i64) = sqlx::query_as(
        "WITH who(id) AS (SELECT user_id FROM request_want WHERE key = ?1
                          UNION SELECT trial_user FROM request WHERE key = ?1 AND trial_user IS NOT NULL)
         SELECT COUNT(*), COALESCE(SUM(u.library_mode != 'own'), 0) FROM who JOIN user u ON u.id = who.id",
    )
    .bind(key)
    .fetch_one(&st.db)
    .await?;
    if asked > 0 && sharing == 0 {
        sqlx::query("UPDATE track SET personal = 1 WHERE id = ?").bind(track_id).execute(&st.db).await?;
        tracing::debug!(key, track = track_id, "a personal song (asked for only by accounts with their own library)");
    }
    Ok(())
}

/// What an account's library holds, and the server.
pub async fn counts(db: &Db, scope: &Scope) -> Result<(i64, i64, i64, i64)> {
    let server: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM track WHERE missing_since IS NULL").fetch_one(db).await?;
    if scope.is_all() {
        let albums: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM album WHERE song_count > 0").fetch_one(db).await?;
        let artists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM artist WHERE album_count > 0").fetch_one(db).await?;
        return Ok((server, albums, artists, server));
    }
    let one = |sql: String| async move { sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(sql)).fetch_one(db).await };
    let songs = one(format!("SELECT COUNT(*) FROM track t WHERE t.missing_since IS NULL AND {}", scope.track("t"))).await?;
    let albums = one(format!("SELECT COUNT(*) FROM album al WHERE al.song_count > 0 AND {}", scope.album("al"))).await?;
    let artists = one(format!("SELECT COUNT(*) FROM artist ar WHERE ar.album_count > 0 AND {}", scope.artist("ar"))).await?;
    Ok((songs, albums, artists, server))
}

/// Personal songs in nobody's library, on trial for nobody and in no playlist: whoever asked for them took them out
/// again, or their account is gone. Listed for admins (Podium), who can delete them or put them in the shared library.
pub const UNCLAIMED: &str = "t.personal = 1 AND t.missing_since IS NULL
    AND NOT EXISTS (SELECT 1 FROM user_track ut JOIN user u ON u.id = ut.user_id WHERE ut.track_id = t.id)
    AND NOT EXISTS (SELECT 1 FROM request r WHERE r.local_id = t.id AND r.trial = 1)
    AND NOT EXISTS (SELECT 1 FROM playlist_entry e WHERE e.track_id = t.id)";

pub async fn unclaimed(db: &Db) -> Result<Vec<String>> {
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT t.id FROM track t WHERE {UNCLAIMED} ORDER BY t.id")))
        .fetch_all(db)
        .await?)
}

/// Personal songs become part of the shared library (admins).
pub async fn share(db: &Db, track_ids: &[String]) -> Result<u64> {
    let mut n = 0;
    for id in track_ids {
        n += sqlx::query("UPDATE track SET personal = 0 WHERE id = ? AND personal = 1").bind(id).execute(db).await?.rows_affected();
    }
    Ok(n)
}
