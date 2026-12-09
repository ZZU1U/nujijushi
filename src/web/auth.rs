//! Admin authentication using the UI token or its derived session cookie.

use axum::extract::{Request, State};
use axum::http::{Method, Uri, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Redirect, Response};
use std::sync::Arc;

use super::WebState;
use super::app_auth::{self, AppRole, AppSession};

pub const COOKIE: &str = "nujijushi_session";

/// `key:hash(token)` - deterministic per token, no state needed.
pub fn derive(token: &str, purpose: &str) -> String {
    derive_at(token, purpose, "")
}

pub(super) fn derive_at(token: &str, purpose: &str, base_path: &str) -> String {
    let mut hasher = blake3::Hasher::new();
    // Keep existing root sessions valid and scope new mounts independently.
    if !base_path.is_empty() {
        hasher.update(b"nujijushi-web-base-path\0");
        hasher.update(base_path.as_bytes());
        hasher.update(b"\0");
    }
    hasher.update(b"nujijushi-ui-v1");
    hasher.update(purpose.as_bytes());
    hasher.update(token.as_bytes());
    format!("{purpose}:{}", hasher.finalize().to_hex())
}

/// Raw 32-byte key for the stateless mobile-app credentials. This is separate
/// from the cookie values so a token can never be replayed as a session cookie.
pub(super) fn key_at(token: &str, purpose: &str, base_path: &str) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    if !base_path.is_empty() {
        hasher.update(b"nujijushi-web-base-path\0");
        hasher.update(base_path.as_bytes());
        hasher.update(b"\0");
    }
    hasher.update(b"nujijushi-app-key-v1\0");
    hasher.update(purpose.as_bytes());
    hasher.update(b"\0");
    hasher.update(token.as_bytes());
    *hasher.finalize().as_bytes()
}

pub fn constant_time_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub fn cookie_value(headers: &header::HeaderMap) -> Option<String> {
    read_cookie(headers, COOKIE).map(str::to_owned)
}

pub(super) fn read_cookie<'a>(headers: &'a header::HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get(header::COOKIE)?
        .to_str()
        .ok()?
        .split(';')
        .filter_map(|part| part.trim().split_once('='))
        .find_map(|(key, value)| (key == name).then_some(value))
}

pub fn check(req: &Request, ws: &WebState) -> bool {
    cookie_value(req.headers())
        .map(|value| constant_time_eq(&value, &ws.session))
        .unwrap_or(false)
}

fn bearer_token(headers: &header::HeaderMap) -> Option<&str> {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let token = values
        .next()
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split_once(' '))
        .filter(|(scheme, token)| scheme.eq_ignore_ascii_case("bearer") && !token.is_empty())
        .map(|(_, token)| token);
    if values.next().is_some() {
        return None;
    }
    token
}

/// A sealed Mini App session from the Authorization header, whatever its role.
pub(super) fn session_from_headers(
    headers: &header::HeaderMap,
    ws: &WebState,
) -> Option<AppSession> {
    let token = bearer_token(headers)?;
    app_auth::verify_session(&ws.app_session_key, token, chrono::Utc::now().timestamp())
}

fn check_bearer(req: &Request, ws: &WebState) -> bool {
    let Some(token) = bearer_token(req.headers()) else {
        return false;
    };
    ws.app
        .cfg
        .ui_token
        .as_deref()
        .is_some_and(|expected| constant_time_eq(token, expected.trim()))
        || session_from_headers(req.headers(), ws)
            .is_some_and(|session| session.role == AppRole::Admin)
}

/// A media ticket in `?t=` authenticates `<img>` and `<video>` URLs, which
/// cannot set an Authorization header inside the Telegram web view.
fn media_ticket(req: &Request) -> Option<String> {
    if !matches!(*req.method(), Method::GET | Method::HEAD) {
        return None;
    }
    let path = req.uri().path();
    if !(path.starts_with("/thumb/") || path.starts_with("/media/")) {
        return None;
    }
    url::form_urlencoded::parse(req.uri().query()?.as_bytes())
        .find_map(|(key, value)| (key == "t" && !value.is_empty()).then(|| value.into_owned()))
}

/// A thumb ticket in `?t=` shows catalogue thumbnails to signed-in guests,
/// who never receive a media ticket.
fn thumb_ticket(req: &Request) -> Option<String> {
    if !matches!(*req.method(), Method::GET | Method::HEAD) {
        return None;
    }
    if !req.uri().path().starts_with("/thumb/") {
        return None;
    }
    url::form_urlencoded::parse(req.uri().query()?.as_bytes())
        .find_map(|(key, value)| (key == "t" && !value.is_empty()).then(|| value.into_owned()))
}

/// Middleware: everything except the login page and static assets requires a session.
pub async fn require_session(
    State(ws): State<Arc<WebState>>,
    req: Request,
    next: Next,
) -> Response {
    let path = req.uri().path();
    // Monitoring endpoints expose only health, build metadata and counts.
    if path == "/login"
        || path == "/api/v1/login"
        || path == "/api/v1/app/session"
        || path.starts_with("/admin-assets/")
        || path == "/metrics"
        || path == "/healthz"
        || path == crate::bot::WEBHOOK_PATH
    {
        return next.run(req).await;
    }
    // A catalogue media URL is a capability: its per-file ticket is checked by
    // the image handler, which also re-checks that the file still belongs to a
    // browsable post. No cookie or bearer can travel with <img>/<video> in the
    // Telegram web view, so never turn a missing session into a login redirect
    // that the browser would render as a broken image.
    if path.starts_with("/browse-media/") {
        return next.run(req).await;
    }
    if thumb_ticket(&req).is_some_and(|ticket| {
        app_auth::verify_thumb_ticket(&ws.app_media_key, &ticket, chrono::Utc::now().timestamp())
    }) {
        return next.run(req).await;
    }
    if media_ticket(&req).is_some_and(|ticket| {
        app_auth::verify_media_ticket(&ws.app_media_key, &ticket, chrono::Utc::now().timestamp())
    }) {
        return next.run(req).await;
    }
    // A guest token is good for the guest dashboard and the channel
    // catalogue. Admin routes below
    // keep checking for an admin token (or the UI token/cookie).
    if (path == "/api/v1/app/me"
        || path.starts_with("/api/v1/app/me/")
        || path.starts_with("/api/v1/app/browse"))
        && session_from_headers(req.headers(), &ws).is_some()
    {
        return next.run(req).await;
    }
    let api = path.starts_with("/api/v1/") || path == "/api/status";
    let has_bearer_header = api
        && req
            .headers()
            .get_all(header::AUTHORIZATION)
            .iter()
            .any(|value| {
                value.to_str().ok().is_some_and(|value| {
                    value
                        .split_ascii_whitespace()
                        .next()
                        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("bearer"))
                })
            });
    let authorized = if has_bearer_header {
        check_bearer(&req, &ws)
    } else {
        check(&req, &ws)
    };
    if authorized {
        return next.run(req).await;
    }
    if path.starts_with("/api/v1/") || has_bearer_header {
        return (
            axum::http::StatusCode::UNAUTHORIZED,
            [(header::CACHE_CONTROL, "no-store")],
            axum::Json(serde_json::json!({"error": "Sign in to continue"})),
        )
            .into_response();
    }
    let target = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("next", &req.uri().to_string())
        .finish();
    (
        [(header::CACHE_CONTROL, "no-store")],
        Redirect::to(&ws.url(&format!("/login?{target}"))),
    )
        .into_response()
}

pub(super) fn local_page(value: &str) -> Option<Uri> {
    if !value.starts_with('/') || value.starts_with("//") || value.contains('\\') {
        return None;
    }
    let uri = value.parse::<Uri>().ok()?;
    (uri.scheme().is_none() && uri.authority().is_none()).then_some(uri)
}

pub(super) fn cookie(name: &str, value: &str, path: &str, max_age: u32, secure: bool) -> String {
    let mut cookie =
        format!("{name}={value}; Path={path}; HttpOnly; SameSite=Strict; Max-Age={max_age}");
    if secure {
        cookie.push_str("; Secure");
    }
    cookie
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derived_values_are_stable_and_distinct() {
        let a = derive("secret", "session");
        assert_eq!(a, derive("secret", "session"));
        assert_ne!(a, derive("secret", "csrf"));
        assert_ne!(a, derive("other", "session"));
        assert_ne!(a, derive_at("secret", "session", "/archive"));
        assert!(a.starts_with("session:"));
    }

    #[test]
    fn compares_in_constant_time() {
        assert!(constant_time_eq("abc", "abc"));
        assert!(!constant_time_eq("abc", "abd"));
        assert!(!constant_time_eq("abc", "ab"));
    }

    #[test]
    fn app_keys_are_scoped_and_stable() {
        let key = key_at("secret", "app-session", "");
        assert_eq!(key, key_at("secret", "app-session", ""));
        assert_ne!(key, key_at("secret", "app-media", ""));
        assert_ne!(key, key_at("other", "app-session", ""));
        assert_ne!(key, key_at("secret", "app-session", "/archive"));
    }

    #[test]
    fn cookies_can_be_marked_secure() {
        let plain = cookie("n", "v", "/", 60, false);
        assert!(!plain.contains("Secure"), "{plain}");
        assert!(plain.contains("HttpOnly") && plain.contains("SameSite=Strict"));
        let secure = cookie("n", "v", "/", 60, true);
        assert!(secure.contains("; Secure"), "{secure}");
    }
}
