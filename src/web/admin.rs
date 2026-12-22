//! Browser navigation shell and the same-origin admin API.

use std::sync::Arc;

use axum::{
    Json,
    extract::{Path, Request, State},
    http::{HeaderValue, Method, StatusCode, header},
    middleware::Next,
    response::{Html, IntoResponse, Response},
};
use serde::Serialize;

use super::{WebState, routes::job_views};

include!(concat!(env!("OUT_DIR"), "/admin_assets.rs"));

const MISSING_ASSETS: &str = "The React admin was not bundled. Run npm ci --prefix webui and npm run build --prefix webui, then rebuild nujijushi.";
const MISSING_APP_ASSETS: &str = "The mobile app was not bundled. Run npm ci --prefix webui and npm run build --prefix webui, then rebuild nujijushi.";

const ADMIN_CSP: &str = "default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; \
     script-src 'self'; connect-src 'self'; font-src 'self'; frame-ancestors 'none'; \
     base-uri 'self'; form-action 'self'";
// Telegram Web loads the app in an iframe, so only the app document relaxes
// framing. Scripts stay same-origin apart from the official Telegram SDK.
const APP_CSP: &str = "default-src 'self'; img-src 'self' data: blob:; media-src 'self'; \
     style-src 'self' 'unsafe-inline'; script-src 'self' https://telegram.org; \
     connect-src 'self'; font-src 'self'; frame-ancestors 'self' https://*.telegram.org; \
     base-uri 'self'; form-action 'self'";

pub(super) fn assets_available() -> bool {
    SHELL.is_some()
}

pub(super) fn app_available() -> bool {
    APP_SHELL.is_some()
}

fn app_page(path: &str) -> bool {
    path == "/app" || path.starts_with("/app/")
}

fn serve_shell(shell: &str, ws: &WebState) -> Response {
    let shell = shell
        .replace(
            "=\"./assets/",
            &format!("=\"{}", ws.url("/admin-assets/assets/")),
        )
        .replacen(
            "name=\"nujijushi-base-path\" content=\"\"",
            &format!(
                "name=\"nujijushi-base-path\" content=\"{}\"",
                ws.base_path()
            ),
            1,
        );
    ([(header::CACHE_CONTROL, "no-store")], Html(shell)).into_response()
}

fn missing_shell(message: &'static str) -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        [(header::CACHE_CONTROL, "no-store")],
        message,
    )
        .into_response()
}

#[derive(Serialize)]
struct ActionResult<'a> {
    message: &'a str,
    job_ids: Vec<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    location: Option<&'a str>,
}

pub(super) fn action_result(location: &str, message: &str) -> Response {
    accepted(location, message, Vec::new())
}

pub(super) fn accepted(location: &str, message: &str, job_ids: Vec<i64>) -> Response {
    let status = if job_ids.is_empty() {
        StatusCode::OK
    } else {
        StatusCode::ACCEPTED
    };
    let location = super::auth::local_page(location).map(|_| location);
    (
        status,
        Json(ActionResult {
            message,
            job_ids,
            location,
        }),
    )
        .into_response()
}

#[derive(Serialize)]
struct ErrorResponse {
    error: String,
}

pub(super) fn error(status: StatusCode, message: impl Into<String>) -> Response {
    (
        status,
        Json(ErrorResponse {
            error: message.into(),
        }),
    )
        .into_response()
}

fn ui_page(path: &str) -> bool {
    matches!(
        path,
        "/" | "/login"
            | "/posts"
            | "/artists"
            | "/channels"
            | "/jobs"
            | "/import"
            | "/duplicates"
            | "/access"
            | "/users"
            | "/settings"
    ) || match path.split('/').collect::<Vec<_>>().as_slice() {
        ["", "artists", id]
        | ["", "posts", id]
        | ["", "posts", id, "delete"]
        | ["", "channels", id, "edit" | "queue" | "preview" | "delete"] => {
            id.parse::<i64>().is_ok()
        }
        _ => false,
    }
}

/// A browser navigating to a page, as opposed to `fetch`, an `<img>` or a
/// stylesheet asking for a same-origin resource.
fn browser_navigation_accepts(accept: Option<&str>) -> bool {
    accept.is_some_and(|value| value.contains("text/html"))
}

fn document_navigation(req: &Request) -> bool {
    matches!(*req.method(), Method::GET | Method::HEAD)
        && browser_navigation_accepts(
            req.headers()
                .get(header::ACCEPT)
                .and_then(|value| value.to_str().ok()),
        )
}

/// Paths that are resources, not browser screens: they must keep their own
/// (usually JSON) responses instead of receiving the admin shell.
fn resource_path(path: &str) -> bool {
    [
        "/api/",
        "/admin-assets/",
        "/thumb/",
        "/media/",
        "/browse-media/",
    ]
    .iter()
    .any(|prefix| path.starts_with(prefix))
        || matches!(path, "/healthz" | "/metrics")
}

pub(super) async fn navigation(
    State(ws): State<Arc<WebState>>,
    req: Request,
    next: Next,
) -> Response {
    if matches!(*req.method(), Method::GET | Method::HEAD) {
        let page = req.uri().path().trim_end_matches('/');
        let page = if page.is_empty() { "/" } else { page };
        let page = page.to_string();
        if app_page(&page) {
            return match APP_SHELL {
                Some(shell) => serve_shell(shell, &ws),
                None => missing_shell(MISSING_APP_ASSETS),
            };
        }
        if ui_page(&page) {
            return match SHELL {
                Some(shell) => serve_shell(shell, &ws),
                None => missing_shell(MISSING_ASSETS),
            };
        }
        // Every other browser navigation is the SPA's own "not found" screen.
        // API clients and resource requests keep the fallback below them.
        if document_navigation(&req)
            && !resource_path(&page)
            && let Some(shell) = SHELL
        {
            return serve_shell(shell, &ws);
        }
    }
    next.run(req).await
}

pub(super) async fn asset(Path(name): Path<String>) -> Response {
    let Some((_, content)) = ASSETS.iter().find(|(key, _)| *key == name) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mime = if name.ends_with(".js") {
        "text/javascript; charset=utf-8"
    } else if name.ends_with(".css") {
        "text/css; charset=utf-8"
    } else {
        "application/octet-stream"
    };
    (
        [
            (header::CONTENT_TYPE, mime),
            (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
        ],
        *content,
    )
        .into_response()
}

pub(super) async fn job(State(ws): State<Arc<WebState>>, Path(id): Path<i64>) -> Response {
    match ws
        .app
        .db
        .call(move |conn| {
            let Some(job) = crate::db::jobs::get(conn, id)? else {
                return Ok(None);
            };
            Ok(job_views(conn, &[job], chrono::Utc::now())?.pop())
        })
        .await
    {
        Ok(Some(job)) => Json(job).into_response(),
        Ok(None) => error(StatusCode::NOT_FOUND, "Job not found"),
        Err(err) => super::routes::WebError::from(err).into_response(),
    }
}

pub(super) async fn api_headers(req: Request, next: Next) -> Response {
    let mut response = next.run(req).await;
    let status = response.status();
    if !status.is_success()
        && !response
            .headers()
            .get(header::CONTENT_TYPE)
            .is_some_and(|value| value.as_bytes().starts_with(b"application/json"))
    {
        response = error(
            status,
            status.canonical_reason().unwrap_or("Request failed"),
        );
    }
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

/// Response hardening for the browser UI and its JSON API. Inline styles are
/// allowed because the job progress bar sets a width; scripts stay same-origin.
pub(super) async fn security_headers(req: Request, next: Next) -> Response {
    let app = app_page(req.uri().path());
    let mut response = next.run(req).await;
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(if app { APP_CSP } else { ADMIN_CSP }),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    if !app {
        headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    }
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("same-origin"),
    );
    response
}

#[cfg(test)]
mod tests {
    use super::{browser_navigation_accepts, resource_path, ui_page};

    #[test]
    fn every_admin_link_resolves_to_the_browser_shell() {
        for path in [
            "/",
            "/login",
            "/posts",
            "/posts/7",
            "/posts/7/delete",
            "/artists/7",
            "/artists",
            "/channels",
            "/channels/7/edit",
            "/channels/7/queue",
            "/channels/7/preview",
            "/channels/7/delete",
            "/jobs",
            "/import",
            "/duplicates",
            "/access",
            "/users",
            "/settings",
        ] {
            assert!(ui_page(path), "{path} should serve the admin shell");
        }
        for path in [
            "/posts/abc",
            "/artists/abc",
            // the watched-feeds screen moved into the Artists hub
            "/watches",
            "/channels/abc/edit",
            "/channels/7/delete/more",
            "/setup",
        ] {
            assert!(!ui_page(path), "{path} is not an admin page");
        }
    }

    #[test]
    fn api_and_resource_paths_keep_their_own_responses() {
        for path in [
            "/api/v1/posts",
            "/api/status",
            "/admin-assets/assets/admin.js",
            "/thumb/abc",
            "/media/abc",
            "/browse-media/abc",
            "/healthz",
            "/metrics",
        ] {
            assert!(resource_path(path), "{path} is a resource");
        }
        for path in ["/posts", "/channels/7/delete", "/not-found"] {
            assert!(!resource_path(path), "{path} is a page path");
        }
    }

    #[test]
    fn only_document_requests_get_the_shell_fallback() {
        assert!(browser_navigation_accepts(Some(
            "text/html,application/xhtml+xml,*/*"
        )));
        assert!(!browser_navigation_accepts(Some("application/json")));
        assert!(!browser_navigation_accepts(Some("*/*")));
        assert!(!browser_navigation_accepts(None));
    }
}
