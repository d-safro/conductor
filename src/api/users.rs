//! Users over the Subsonic API: `getUser` `getUsers` `createUser` `updateUser` `deleteUser` `changePassword`
//! `getAvatar`, and their own pictures and names (`encore.account`: `setAvatar` `deleteAvatar` `setProfile`, see
//! `crate::profile`) and API keys (`getApiKeys` `deleteApiKey`). Conductor has two kinds of user, admins and everyone else, so the roles follow from that:
//! everyone may stream, download, make playlists and share; admins also manage users and podcasts. Changing other
//! people is for admins; there's always at least one admin left. Someone's picture is chosen only by them: an admin
//! may take it away, or change their name, but never put a picture on someone.

use axum::http::{StatusCode, header};
use serde_json::{Value, json};

use super::{ApiError, Ctx, Reply, empty, ok, raw};
use crate::{auth, profile};

/// A user as getUser shows them.
#[derive(sqlx::FromRow)]
struct Person {
    id: String,
    name: String,
    is_admin: bool,
    own: bool,
    display_name: String,
    avatar_path: Option<String>,
    avatar_changed_at: Option<i64>,
}

const PERSON: &str =
    "SELECT id, name, is_admin, library_mode = 'own' AS own, display_name, avatar_path, avatar_changed_at FROM user";

async fn person(c: &Ctx, name: &str) -> Result<Person, ApiError> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!("{PERSON} WHERE name = ?")))
        .bind(name)
        .fetch_optional(&c.st.db)
        .await?
        .ok_or_else(|| ApiError::not_found("User"))
}

fn user_json(c: &Ctx, u: &Person) -> Value {
    let folders: Vec<i64> = c.st.libs.iter().map(|(id, _)| *id).collect();
    json!({
        // has a library of its own instead of sharing the server's (encore.library)
        "ownLibrary": u.own,
        // the name they chose ("": none, show the username) and their picture's token ("": the drawn one), for
        // getAvatar's address as `v=` (encore.account)
        "displayName": u.display_name,
        "avatar": profile::token(u.avatar_path.as_deref(), u.avatar_changed_at),
        "username": u.name, "email": "", "scrobblingEnabled": true, "adminRole": u.is_admin, "settingsRole": true,
        "downloadRole": true, "uploadRole": false, "playlistRole": true, "coverArtRole": true, "commentRole": false,
        "podcastRole": u.is_admin, "streamRole": true, "jukeboxRole": false, "shareRole": c.st.cfg.jam_public_url.is_some(),
        "videoConversionRole": false, "folder": folders,
    })
}

/// tokenInfo (OpenSubsonic, with apiKeyAuthentication): whose API key the app signed in with.
pub async fn token_info(c: &Ctx) -> Result<Reply, ApiError> {
    c.p.req("apiKey")?;
    ok(json!({ "tokenInfo": { "username": c.user.name } }))
}

fn need_admin(c: &Ctx) -> Result<(), ApiError> {
    if c.user.is_admin { Ok(()) } else { Err(ApiError::new(50, "Only admins can manage users")) }
}

/// A password as sent: plain or `enc:` + hex (Subsonic).
fn plain(p: &str) -> Option<String> {
    match p.strip_prefix("enc:") {
        Some(h) => hex::decode(h).ok().and_then(|b| String::from_utf8(b).ok()),
        None => Some(p.to_string()),
    }
}

/// `password`, the new one.
fn password(c: &Ctx) -> Result<String, ApiError> {
    let p = plain(c.p.req("password")?).ok_or_else(|| ApiError::new(10, "password: bad enc: value"))?;
    if p.chars().count() < 6 {
        return Err(ApiError::new(10, "The password needs at least 6 characters"));
    }
    Ok(p)
}

/// Someone changing their own password must know it: being signed in isn't enough, since a token and its salt are in
/// every address an app asks for (a log, a cast link), and whoever found one could take the account over. It's in
/// `currentPassword`, or in `p` when the app signs in with the password itself.
fn need_current_password(c: &Ctx) -> Result<(), ApiError> {
    let Some(sent) = c.p.get("currentPassword").or(c.p.get("p")).filter(|p| !p.is_empty()) else {
        return Err(ApiError::new(
            10,
            "Changing your password needs your current one, and this app didn't send it. Update the app, or ask your server's admin to set a new one.",
        ));
    };
    // counted per account, whatever the address (as pairApprove's codes are)
    if c.st.login_fails.blocked("current", &Default::default(), &c.user.id, auth::ADMIN_TRIES) {
        return Err(ApiError::new(50, "Too many wrong passwords. Try again in a few minutes."));
    }
    if plain(sent).is_some_and(|p| auth::constant_eq(&p, &c.st.secrets.decrypt(&c.user.password_enc).unwrap_or_default())) {
        return Ok(());
    }
    c.st.login_fails.failed("current", &Default::default(), &c.user.id, true);
    Err(ApiError::new(50, "That isn't your current password"))
}

pub(super) async fn find(c: &Ctx, name: &str) -> Result<(String, String, bool), ApiError> {
    sqlx::query_as("SELECT id, name, is_admin FROM user WHERE name = ?")
        .bind(name)
        .fetch_optional(&c.st.db)
        .await?
        .ok_or_else(|| ApiError::not_found("User"))
}

async fn own_library(c: &Ctx, user_id: &str) -> Result<bool, ApiError> {
    Ok(sqlx::query_scalar("SELECT library_mode = 'own' FROM user WHERE id = ?").bind(user_id).fetch_optional(&c.st.db).await?.unwrap_or(false))
}

async fn admins(c: &Ctx) -> Result<i64, ApiError> {
    Ok(sqlx::query_scalar("SELECT COUNT(*) FROM user WHERE is_admin = 1").fetch_one(&c.st.db).await?)
}

pub async fn get_user(c: &Ctx) -> Result<Reply, ApiError> {
    let name = c.p.get("username").unwrap_or(&c.user.name);
    if !name.eq_ignore_ascii_case(&c.user.name) && !c.user.is_admin {
        return Err(ApiError::new(50, "Only admins can see other users"));
    }
    let u = person(c, name).await?;
    ok(json!({ "user": user_json(c, &u) }))
}

pub async fn get_users(c: &Ctx) -> Result<Reply, ApiError> {
    need_admin(c)?;
    let rows: Vec<Person> =
        sqlx::query_as(sqlx::AssertSqlSafe(format!("{PERSON} ORDER BY name COLLATE NOCASE"))).fetch_all(&c.st.db).await?;
    let list: Vec<Value> = rows.iter().map(|u| user_json(c, u)).collect();
    ok(json!({ "users": { "user": list } }))
}

pub async fn create_user(c: &Ctx) -> Result<Reply, ApiError> {
    need_admin(c)?;
    let name = c.p.req("username")?.trim().to_string();
    if name.is_empty() || name.chars().count() > 64 || name.chars().any(char::is_control) {
        return Err(ApiError::new(10, "username: 1 to 64 characters"));
    }
    let pass = password(c)?;
    if find(c, &name).await.is_ok() {
        return Err(ApiError::new(0, "There's already a user with that name"));
    }
    let admin = c.p.bool("adminRole").unwrap_or(false);
    // `ownLibrary=true`: the account starts with an empty library of its own; else it shares the server's, as
    // every account did before 1.10 (encore.library)
    let own = c.p.bool("ownLibrary").unwrap_or(false);
    auth::create_user_with(&c.st.db, &c.st.secrets, &name, &pass, admin, own).await?;
    tracing::info!(user = %name, admin, own_library = own, by = %c.user.name, "user created");
    empty()
}

pub async fn update_user(c: &Ctx) -> Result<Reply, ApiError> {
    need_admin(c)?;
    let (id, name, was_admin) = find(c, c.p.req("username")?).await?;
    if c.p.get("password").is_some() {
        let pass = password(c)?;
        if id == c.user.id {
            need_current_password(c)?;
        }
        auth::set_password(&c.st.db, &c.st.secrets, &name, &pass).await?;
    }
    if let Some(admin) = c.p.bool("adminRole")
        && admin != was_admin
    {
        if !admin && admins(c).await? <= 1 {
            return Err(ApiError::new(50, "That's the only admin: make someone else an admin first"));
        }
        sqlx::query("UPDATE user SET is_admin = ? WHERE id = ?").bind(admin).bind(&id).execute(&c.st.db).await?;
    }
    if let Some(own) = c.p.bool("ownLibrary")
        && own != own_library(c, &id).await?
    {
        // (a library of their own starts as the shared one is now, unless `libraryStart=mine`: see setLibrary)
        let start = if c.p.get("libraryStart") == Some("mine") { crate::shelf::Start::Mine } else { crate::shelf::Start::Shared };
        crate::shelf::set_mode(&c.st.db, &id, own, start).await?;
        crate::shelf::changed(&c.st, &id);
    }
    empty()
}

pub async fn delete_user(c: &Ctx) -> Result<Reply, ApiError> {
    need_admin(c)?;
    let (id, name, admin) = find(c, c.p.req("username")?).await?;
    if id == c.user.id {
        return Err(ApiError::new(50, "You can't delete yourself"));
    }
    if admin && admins(c).await? <= 1 {
        return Err(ApiError::new(50, "That's the only admin"));
    }
    let picture = profile::picture_file(&c.st, &id).await;
    sqlx::query("DELETE FROM user WHERE id = ?").bind(&id).execute(&c.st.db).await?;
    if let Some(p) = picture {
        let _ = tokio::fs::remove_file(p).await;
    }
    tracing::info!(user = %name, by = %c.user.name, "user deleted");
    empty()
}

pub async fn change_password(c: &Ctx) -> Result<Reply, ApiError> {
    let name = c.p.req("username")?;
    if !name.eq_ignore_ascii_case(&c.user.name) && !c.user.is_admin {
        return Err(ApiError::new(50, "Only admins can change someone else's password"));
    }
    let (id, name, _) = find(c, name).await?;
    let pass = password(c)?;
    if id == c.user.id {
        need_current_password(c)?;
    }
    auth::set_password(&c.st.db, &c.st.secrets, &name, &pass).await?;
    empty()
}

/// Someone's picture: the one they chose (JPEG), else a plain one drawn from their name (PNG); see
/// `profile::picture`. `size` 32 to 512. Anyone signed in may see anyone's. The ETag follows the picture's token, so
/// an app asking again with If-None-Match gets 304.
pub async fn get_avatar(c: &Ctx) -> Result<Reply, ApiError> {
    let name = c.p.get("username").unwrap_or(&c.user.name);
    let u = person(c, name).await?;
    let size = c.p.int("size").map(|n| n.clamp(32, 512) as u32);
    let p = profile::picture(&c.st, &u.name, u.avatar_path.as_deref(), u.avatar_changed_at, size, &c.headers).await?;
    let headers = [(header::CONTENT_TYPE, p.kind.to_string()), (header::CACHE_CONTROL, "private, max-age=86400".into()), (header::ETAG, p.etag)];
    match p.bytes {
        Some(b) => Ok(raw(StatusCode::OK, &headers, b.into())),
        None => Ok(raw(StatusCode::NOT_MODIFIED, &headers[1..], axum::body::Body::empty())),
    }
}

/// The user a call is about: `username` (an admin, for someone else) or the caller. `what`: the error for someone
/// else's without being an admin.
async fn whose(c: &Ctx, admins: bool, what: &str) -> Result<Person, ApiError> {
    let name = c.p.get("username").filter(|n| !n.is_empty()).unwrap_or(&c.user.name);
    if !name.eq_ignore_ascii_case(&c.user.name) && !(admins && c.user.is_admin) {
        return Err(ApiError::new(50, what));
    }
    person(c, name).await
}

/// The API keys someone's apps sign in with: which is which (never the key itself). Yourself; admins anyone.
pub async fn get_api_keys(c: &Ctx) -> Result<Reply, ApiError> {
    let u = whose(c, true, "Only admins can see someone else's API keys").await?;
    let keys = auth::api_keys(&c.st.db, &u.id).await?;
    ok(json!({ "apiKeys": { "apiKey": keys.iter().map(auth::ApiKey::json).collect::<Vec<_>>() } }))
}

/// `id`, of getApiKeys: that key stops working at once. Yourself; admins anyone.
pub async fn delete_api_key(c: &Ctx) -> Result<Reply, ApiError> {
    let u = whose(c, true, "Only admins can remove someone else's API keys").await?;
    if !auth::delete_api_key(&c.st.db, &u.id, c.p.req("id")?).await? {
        return Err(ApiError::not_found("API key"));
    }
    tracing::info!(user = %u.name, by = %c.user.name, "API key removed");
    empty()
}

/// `POST`, the picture as the body (the login in the address). Only for yourself: admins can take someone's picture
/// away (deleteAvatar), never choose one for them.
pub async fn set_avatar(c: &Ctx) -> Result<Reply, ApiError> {
    let u = whose(c, false, "You can only choose your own picture").await?;
    let body = c.body.clone();
    let jpeg = tokio::task::spawn_blocking(move || profile::square_jpeg(&body))
        .await
        .map_err(anyhow::Error::from)?
        .map_err(|e| ApiError::new(10, e.message()))?;
    profile::set_picture(&c.st, &u.id, &u.name, &jpeg).await?;
    tracing::info!(user = %u.name, "picture changed");
    ok(json!({ "user": user_json(c, &person(c, &u.name).await?) }))
}

/// Back to the drawn picture. Yourself; admins anyone.
pub async fn delete_avatar(c: &Ctx) -> Result<Reply, ApiError> {
    let u = whose(c, true, "Only admins can take away someone else's picture").await?;
    profile::remove_picture(&c.st, &u.id, &u.name).await?;
    if u.id != c.user.id {
        tracing::info!(user = %u.name, by = %c.user.name, "picture taken away");
    }
    ok(json!({ "user": user_json(c, &person(c, &u.name).await?) }))
}

/// `displayName`: the name to show (0 to 64 characters; "" takes it away, and apps show the username). Yourself;
/// admins anyone.
pub async fn set_profile(c: &Ctx) -> Result<Reply, ApiError> {
    let u = whose(c, true, "Only admins can change someone else's name").await?;
    if let Some(n) = c.p.get("displayName") {
        let n = profile::clean_name(n).map_err(|m| ApiError::new(10, m))?;
        profile::set_name(&c.st, &u.id, &u.name, &n).await?;
    }
    ok(json!({ "user": user_json(c, &person(c, &u.name).await?) }))
}
