//! The web side of Prelude: /setup makes the first admin from a browser. It's open only while there's no admin,
//! and then only from this computer or with the one-time token Conductor makes when it starts (like Jupyter's: shown
//! on its terminal, and by `conductor setup link`; never in a log), so nobody else on the network can claim the
//! server first. Once an admin exists it's closed for good. Everything
//! else is set up with `conductor setup` on the server.

use axum::{
    Json, Router,
    body::to_bytes,
    extract::{ConnectInfo, Request, State},
    http::{StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use serde_json::{Value, json};

use crate::api::Shared;

const PAGE: &str = include_str!("../../web/setup/index.html");

/// The token of the server running now without an admin, kept in its data folder (readable only by Conductor) for
/// `conductor setup link`: it isn't written to the logs.
pub const SETUP_TOKEN: &str = "setup-token";

/// Open: there's no admin yet, and the request is from this computer or has the token.
pub fn allowed(no_users: bool, local: bool, given: Option<&str>, token: &str) -> bool {
    no_users && (local || given.is_some_and(|g| !g.is_empty() && crate::auth::constant_eq(g, token)))
}

/// A name for this computer itself ("localhost", 127.0.0.1, [::1]), with or without a port.
pub fn loopback_host(host: &str) -> bool {
    let name = match host.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or(""),
        None => match host.rsplit_once(':') {
            Some((h, port)) if !h.contains(':') && port.bytes().all(|b| b.is_ascii_digit()) => h,
            _ => host,
        },
    };
    name.eq_ignore_ascii_case("localhost") || name.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// Really from this computer: the connection is, it wasn't passed on by a proxy (a reverse proxy on this computer
/// connects from 127.0.0.1 for everyone it serves), and it was addressed to this computer by name (a web page whose
/// own name was pointed at 127.0.0.1, DNS rebinding, is reached from the browser here but keeps its own Host).
fn local(req: &Request) -> bool {
    let peer = req.extensions().get::<ConnectInfo<std::net::SocketAddr>>().is_some_and(|c| c.0.ip().is_loopback());
    let h = req.headers();
    // (and the headers Cloudflare's tunnel and Tailscale serve add, in case one ever leaves out X-Forwarded-For)
    let proxied = ["forwarded", "x-forwarded-for", "x-forwarded-host", "x-forwarded-proto", "x-real-ip", "cf-connecting-ip", "true-client-ip", "tailscale-user-login"]
        .iter()
        .any(|k| h.contains_key(*k));
    let host = h.get(header::HOST).and_then(|v| v.to_str().ok()).map(String::from).or_else(|| req.uri().authority().map(|a| a.to_string()));
    peer && !proxied && host.as_deref().is_some_and(loopback_host)
}

fn token_of(req: &Request) -> Option<String> {
    req.uri().query().and_then(|q| form_urlencoded::parse(q.as_bytes()).find(|(k, _)| k == "token").map(|(_, v)| v.into_owned()))
}

async fn no_users(st: &Shared) -> bool {
    crate::auth::admin_count(&st.db).await.map(|n| n == 0).unwrap_or(false)
}

/// Not open to this one: because there's an admin, or because there's none and it came without the link. (Docker's
/// port mapping hands on every connection from its own address, so there the server's own browser needs the link too.)
fn closed(no_users: bool) -> Response {
    let why = if no_users {
        "Conductor has no admin yet. From here, making the first one takes the one-time link: run `conductor setup link` on the server \
         (with Docker: docker exec conductor conductor setup link)."
    } else {
        "Conductor is set up: sign in at /admin. (Or run `conductor setup` on the server.)"
    };
    (StatusCode::NOT_FOUND, why).into_response()
}

async fn page(State(st): State<Shared>, req: Request) -> Response {
    let none = no_users(&st).await;
    if !allowed(none, local(&req), token_of(&req).as_deref(), &st.setup_token) {
        return closed(none);
    }
    static C: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| crate::page::csp(PAGE, crate::page::ADMIN_POLICY));
    ([(header::CONTENT_SECURITY_POLICY, C.as_str()), (header::X_FRAME_OPTIONS, "DENY"), (header::CACHE_CONTROL, "no-store")], Html(PAGE))
        .into_response()
}

async fn status(State(st): State<Shared>, req: Request) -> Response {
    let none = no_users(&st).await;
    if !allowed(none, local(&req), token_of(&req).as_deref(), &st.setup_token) {
        return closed(none);
    }
    let libs: Vec<Value> = st
        .libs
        .iter()
        .map(|(_, l)| json!({ "name": l.name, "path": l.path, "connected": crate::library::is_online(l) }))
        .collect();
    Json(json!({ "libraries": libs, "config": st.cfg.config_path })).into_response()
}

async fn admin(State(st): State<Shared>, req: Request) -> Response {
    let none = no_users(&st).await;
    let ok = allowed(none, local(&req), token_of(&req).as_deref(), &st.setup_token);
    let header = req.headers().get("x-conductor").and_then(|v| v.to_str().ok()) == Some("1");
    if !ok {
        return closed(none);
    }
    if !header {
        return (StatusCode::FORBIDDEN, Json(json!({ "error": "missing X-Conductor header" }))).into_response();
    }
    let body: Value = match to_bytes(req.into_body(), 16 << 10).await.ok().and_then(|b| serde_json::from_slice(&b).ok()) {
        Some(v) => v,
        None => return (StatusCode::BAD_REQUEST, Json(json!({ "error": "send {name, password}" }))).into_response(),
    };
    let (name, pw) = (body["name"].as_str().unwrap_or("").trim(), body["password"].as_str().unwrap_or(""));
    if name.is_empty() || pw.chars().count() < 6 {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "a name, and a password of 6 or more characters" }))).into_response();
    }
    // only while there's still nobody: of two sent at once, one is made
    match crate::auth::create_first_admin(&st.db, &st.secrets, name, pw).await {
        Ok(Some(_)) => {
            tracing::info!(user = name, "first admin made at /setup; /setup is closed now");
            let _ = std::fs::remove_file(st.cfg.data_dir.join(SETUP_TOKEN));
            Json(json!({ "ok": true })).into_response()
        }
        Ok(None) => closed(false),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": format!("{e:#}") }))).into_response(),
    }
}

pub fn routes() -> Router<Shared> {
    Router::new().route("/setup", get(page)).route("/setup/api/status", get(status)).route("/setup/api/admin", post(admin))
}

#[cfg(test)]
mod tests {
    #[test]
    fn who_may_set_up() {
        use super::allowed;
        assert!(allowed(true, true, None, "t"));
        assert!(!allowed(true, false, None, "t"), "from elsewhere: only with the token");
        assert!(allowed(true, false, Some("t"), "t"));
        assert!(!allowed(true, false, Some("x"), "t"));
        assert!(!allowed(true, false, Some(""), ""));
        assert!(!allowed(false, true, Some("t"), "t"), "closed once someone has an account");
    }

    #[test]
    fn passed_on_by_a_proxy_is_never_from_this_computer() {
        use axum::{extract::ConnectInfo, http::Request};
        let req = |extra: Option<(&str, &str)>| {
            let mut b = Request::builder().uri("/setup").header("host", "127.0.0.1:4533");
            if let Some((k, v)) = extra {
                b = b.header(k, v);
            }
            let mut r = b.body(axum::body::Body::empty()).unwrap();
            r.extensions_mut().insert(ConnectInfo(std::net::SocketAddr::from(([127, 0, 0, 1], 50000))));
            r
        };
        assert!(super::local(&req(None)));
        // Caddy, a Cloudflare Tunnel, Tailscale serve: they all connect from 127.0.0.1 for everyone
        for h in ["x-forwarded-for", "forwarded", "x-forwarded-proto", "cf-connecting-ip", "true-client-ip", "tailscale-user-login"] {
            assert!(!super::local(&req(Some((h, "203.0.113.9")))), "{h}");
        }
    }

    #[test]
    fn this_computers_names() {
        use super::loopback_host;
        for h in ["localhost", "LOCALHOST:4533", "127.0.0.1", "127.0.0.1:4533", "127.9.9.9:80", "[::1]", "[::1]:4533", "::1"] {
            assert!(loopback_host(h), "{h}");
        }
        for h in ["", "evil.example", "evil.example:4533", "localhost.evil.example", "192.168.1.5:4533", "[::2]:4533", "127.0.0.1.evil.example"] {
            assert!(!loopback_host(h), "{h}");
        }
    }
}
