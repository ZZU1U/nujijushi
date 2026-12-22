//! Admin authentication: the stateless owner token and its derived cookie,
//! plus named principals with server-side sessions and scoped permissions.

use std::fmt;
use std::sync::Arc;

use axum::extract::{FromRequestParts, Request, State};
use axum::http::{HeaderValue, Method, StatusCode, Uri, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Redirect, Response};

use super::WebState;
use super::access;
use super::app_auth::{self, AppRole, AppSession};
use crate::db::principals::{self, Permission, Permissions};

pub const COOKIE: &str = "nujijushi_session";

#[derive(Clone)]
pub struct AdminAuth {
    pub label: String,
    pub owner: bool,
    pub permissions: Permissions,
    csrf: String,
    /// Raw cookie token only for a named server-side session; never logged.
    session_token: Option<String>,
}

impl AdminAuth {
    fn stateless_owner(label: &str, csrf: String) -> Self {
        Self {
            label: label.to_string(),
            owner: true,
            permissions: Permissions::ALL,
            csrf,
            session_token: None,
        }
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    pub fn owner(&self) -> bool {
        self.owner
    }

    pub fn is_owner(&self) -> bool {
        self.owner
    }

    pub fn permissions(&self) -> Permissions {
        self.permissions
    }

    pub fn has(&self, permission: Permission) -> bool {
        self.owner || self.permissions.contains(permission)
    }

    pub fn csrf(&self) -> &str {
        &self.csrf
    }

    /// The cookie token of a named session, used by logout to revoke it.
    pub(super) fn named_session_token(&self) -> Option<&str> {
        self.session_token.as_deref()
    }

    #[cfg(test)]
    pub(super) fn test_principal(owner: bool, permissions: Permissions) -> Self {
        Self {
            label: if owner { "Owner" } else { "Test admin" }.to_string(),
            owner,
            permissions,
            csrf: "csrf:test".to_string(),
            session_token: None,
        }
    }
}

impl fmt::Debug for AdminAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AdminAuth")
            .field("label", &self.label)
            .field("owner", &self.owner)
            .field("permissions", &self.permissions)
            .finish()
    }
}

impl FromRequestParts<Arc<WebState>> for AdminAuth {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        _state: &Arc<WebState>,
    ) -> std::result::Result<Self, Self::Rejection> {
        parts
            .extensions
            .get::<Self>()
            .cloned()
            .ok_or_else(|| unauthorized_json("Sign in to continue"))
    }
}

enum Credential {
    OwnerCookie,
    OwnerBearer,
    AppAdmin,
    NamedBearer { token_hash: String },
    NamedSession { token: String },
}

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

fn bearer_header_present(headers: &header::HeaderMap) -> bool {
    headers.get_all(header::AUTHORIZATION).iter().any(|value| {
        value.to_str().ok().is_some_and(|value| {
            value
                .split_ascii_whitespace()
                .next()
                .is_some_and(|scheme| scheme.eq_ignore_ascii_case("bearer"))
        })
    })
}

fn credential(
    headers: &header::HeaderMap,
    ws: &WebState,
    allow_bearer: bool,
) -> Option<Credential> {
    if allow_bearer && bearer_header_present(headers) {
        let token = bearer_token(headers)?;
        if let Some(expected) = ws.app.cfg.ui_token.as_deref()
            && !expected.trim().is_empty()
            && constant_time_eq(token, expected.trim())
        {
            return Some(Credential::OwnerBearer);
        }
        if session_from_headers(headers, ws).is_some_and(|session| session.role == AppRole::Admin) {
            return Some(Credential::AppAdmin);
        }
        return Some(Credential::NamedBearer {
            token_hash: principals::hash_token(token),
        });
    }
    let value = cookie_value(headers)?;
    if constant_time_eq(&value, &ws.session) {
        return Some(Credential::OwnerCookie);
    }
    Some(Credential::NamedSession { token: value })
}

/// Deterministic CSRF value for a bearer-authenticated named principal. Bearer
/// clients read it from `GET /api/v1/session`; it is never stored in the DB.
fn bearer_csrf(token_hash: &str) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"nujijushi-admin-bearer-csrf-v1\0");
    hasher.update(token_hash.as_bytes());
    format!("csrf:{}", hasher.finalize().to_hex())
}

async fn resolve(credential: Option<Credential>, ws: &Arc<WebState>) -> Option<AdminAuth> {
    let credential = credential?;
    match credential {
        Credential::OwnerCookie | Credential::OwnerBearer => {
            Some(AdminAuth::stateless_owner("Owner", ws.csrf.clone()))
        }
        Credential::AppAdmin => Some(AdminAuth::stateless_owner(
            "Telegram admin",
            ws.csrf.clone(),
        )),
        Credential::NamedBearer { token_hash } => {
            let hash = token_hash.clone();
            let now = chrono::Utc::now();
            match ws
                .app
                .db
                .call(move |conn| principals::authenticate_hash(conn, &hash, now))
                .await
            {
                Ok(Some(principal)) => Some(AdminAuth {
                    label: principal.label,
                    owner: false,
                    permissions: principal.permissions,
                    csrf: bearer_csrf(&token_hash),
                    session_token: None,
                }),
                Ok(None) => None,
                Err(err) => {
                    tracing::warn!("admin bearer lookup failed: {err}");
                    None
                }
            }
        }
        Credential::NamedSession { token } => {
            let token_for_db = token.clone();
            let now = chrono::Utc::now();
            let loaded = ws
                .app
                .db
                .call(move |conn| {
                    let Some(session) = principals::lookup_session(conn, &token_for_db, now)?
                    else {
                        return Ok(None);
                    };
                    principals::touch_session(conn, &token_for_db, now)?;
                    Ok(Some(session))
                })
                .await;
            match loaded {
                Ok(Some(session)) => Some(AdminAuth {
                    label: session.principal.label,
                    owner: false,
                    permissions: session.principal.permissions,
                    csrf: session.csrf,
                    session_token: Some(token),
                }),
                Ok(None) => None,
                Err(err) => {
                    tracing::warn!("admin session lookup failed: {err}");
                    None
                }
            }
        }
    }
}

fn unauthorized_json(message: &'static str) -> Response {
    (
        StatusCode::UNAUTHORIZED,
        [(header::CACHE_CONTROL, "no-store")],
        axum::Json(serde_json::json!({"error": message})),
    )
        .into_response()
}

fn forbidden_json(message: String) -> Response {
    let mut response = super::admin::error(StatusCode::FORBIDDEN, message);
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn forbidden_html(login_path: &str, message: String) -> Response {
    let escaped = htmlescape::encode_minimal(&message);
    let login = htmlescape::encode_minimal(login_path);
    let body = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <title>403 Forbidden · nujijushi</title></head>\
         <body><main><h1>403 Forbidden</h1><p>{escaped}</p>\
         <p><a href=\"{login}\">Sign in with another token</a></p></main></body></html>"
    );
    (
        StatusCode::FORBIDDEN,
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        body,
    )
        .into_response()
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
    mut req: Request,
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
    let path = path.to_string();
    let api_bearer = path.starts_with("/api/v1/") || path == "/api/status";
    let has_bearer_header = api_bearer && bearer_header_present(req.headers());
    let credential = credential(req.headers(), &ws, api_bearer);
    let Some(auth) = resolve(credential, &ws).await else {
        if path.starts_with("/api/v1/") || has_bearer_header {
            return unauthorized_json("Sign in to continue");
        }
        let target = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("next", &req.uri().to_string())
            .finish();
        return (
            [(header::CACHE_CONTROL, "no-store")],
            Redirect::to(&ws.url(&format!("/login?{target}"))),
        )
            .into_response();
    };
    let required = access::effective_requirement(req.method(), &path);
    if !access::allows(required, &auth) {
        let message = access::denial_message(required);
        return if path.starts_with("/api/") {
            forbidden_json(message)
        } else {
            forbidden_html(&ws.url("/login"), message)
        };
    }
    req.extensions_mut().insert(auth);
    next.run(req).await
}

fn is_page_access_candidate(method: &Method, path: &str) -> bool {
    matches!(*method, Method::GET | Method::HEAD)
        && !path.starts_with("/api/")
        && !(path == "/app" || path.starts_with("/app/"))
        && path != "/login"
        && path != "/healthz"
        && path != "/metrics"
        && path != crate::bot::WEBHOOK_PATH
        && !path.starts_with("/admin-assets/")
        && !path.starts_with("/browse-media/")
        && !path.starts_with("/media/")
        && !path.starts_with("/thumb/")
}

/// Middleware: authenticated HTML page navigations are checked against the
/// same central permission map before the admin shell is served. Anonymous
/// page requests keep the shell-based sign-in flow they had before.
pub async fn require_page_access(
    State(ws): State<Arc<WebState>>,
    req: Request,
    next: Next,
) -> Response {
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    if !is_page_access_candidate(&method, &path) {
        return next.run(req).await;
    }
    let credential = credential(req.headers(), &ws, false);
    let Some(auth) = resolve(credential, &ws).await else {
        return next.run(req).await;
    };
    let required = access::effective_requirement(&method, &path);
    if !access::allows(required, &auth) {
        return forbidden_html(&ws.url("/login"), access::denial_message(required));
    }
    next.run(req).await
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

    #[test]
    fn named_bearer_csrf_is_stable_per_token_hash() {
        let first = bearer_csrf(&principals::hash_token("token-a"));
        assert_eq!(first, bearer_csrf(&principals::hash_token("token-a")));
        assert_ne!(first, bearer_csrf(&principals::hash_token("token-b")));
        assert!(first.starts_with("csrf:"));
    }

    #[test]
    fn admin_auth_debug_omits_secrets() {
        let auth = AdminAuth {
            label: "Editor".into(),
            owner: false,
            permissions: Permissions::parse("view").unwrap(),
            csrf: "csrf:secret-value".into(),
            session_token: Some("secret-cookie-token".into()),
        };
        let debug = format!("{auth:?}");
        assert!(debug.contains("Editor"));
        assert!(!debug.contains("secret-value"));
        assert!(!debug.contains("secret-cookie-token"));
        assert!(auth.has(Permission::View));
        assert!(!auth.has(Permission::Settings));
    }
}
