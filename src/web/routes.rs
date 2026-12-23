//! HTTP handlers.
use crate::db::sql::{Connection, TransactionBehavior};

use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
    sync::Arc,
};

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Form, Json, Router, middleware};
use serde_json::{Value, json};

use super::WebState;
use super::admin::{accepted, action_result};
use super::auth::{self, AdminAuth};
use super::data::*;
use super::forms;
use super::forms::{
    AppLoginForm, ChannelForm, FormMap, ImportForm, JobPageQuery, LoginForm, POST_PAGE_SIZES,
    PostDelete, PostDetailQuery, PostEdit, PostFilter, PostSort, PostTagAction, QueueAction,
    post_page_size,
};
use crate::db::{
    artists as artist_db, channels as channel_db, jobs as job_db, mirrors as mirror_db,
    posts as post_db, prune as prune_db, queue as queue_db, tags as tag_db, watches as watch_db,
};
use crate::error::Error;
use crate::model::{
    Attribution, Author, Channel, NsfwPolicy, ParseMode, PostState, QueueState, Rating, TagStyle,
};
use crate::state::AppState;

pub struct WebError(Error);

impl From<Error> for WebError {
    fn from(err: Error) -> Self {
        WebError(err)
    }
}

impl IntoResponse for WebError {
    fn into_response(self) -> Response {
        let (status, message) = match &self.0 {
            Error::Invalid(message) => (StatusCode::BAD_REQUEST, message.to_string()),
            Error::NotFound(message) => (StatusCode::NOT_FOUND, message.to_string()),
            _ => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "The server could not complete this request".into(),
            ),
        };
        if status.is_server_error() {
            tracing::warn!("web request failed: {}", self.0);
        }
        super::admin::error(status, message)
    }
}

pub(super) type WebResult<T> = std::result::Result<T, WebError>;

pub fn router(ws: Arc<WebState>) -> Router {
    let api = Router::new()
        .route("/dashboard", get(dashboard))
        .route("/posts", get(posts_page).post(posts_bulk))
        .route("/posts/new", get(posts_new))
        .route("/posts/{id}", get(post_page).post(post_update))
        .route("/artists", get(artists_index).post(artist_create))
        .route("/artists/{id}", get(artist_page))
        .route("/artists/{id}/profile", post(artist_profile_action))
        .route("/artists/{id}/tags", post(artist_tags_action))
        .route("/artists/{id}/watches", post(artist_watches_action))
        .route(
            "/artists/{id}/source-suggestions",
            post(artist_source_suggestion_action),
        )
        .route("/artist-merges", get(artist_merge_review))
        .route("/artist-merges/merge", post(artist_merge_batch))
        .route("/artist-merges/dismiss", post(artist_merge_dismiss))
        .route("/artist-merges/restore", post(artist_merge_restore))
        .route(
            "/artists/{id}/merge",
            get(artist_merge_candidates).post(artist_merge_action),
        )
        .route(
            "/artists/{id}/accounts",
            get(artist_account_search).post(artist_account_action),
        )
        .route(
            "/posts/{id}/delete",
            get(post_delete_page).post(post_delete),
        )
        .route("/posts/{id}/tags", post(post_tag_action))
        .route("/tags/autocomplete", get(tag_autocomplete))
        .route("/posts/{id}/queue", post(post_queue))
        .route("/posts/{id}/media", post(super::media_merges::action))
        .route(
            "/posts/{id}/tag-suggestions",
            post(super::tag_suggestions::action),
        )
        .route(
            "/posts/{id}/rating-suggestion",
            post(super::rating_suggestions::action),
        )
        .route("/posts/{id}/similar", get(super::embeddings::similar))
        .route("/embeddings/search", get(super::embeddings::search))
        .route(
            "/watches",
            get(super::curation::watches_page).post(super::curation::create_watch),
        )
        .route("/watches/{id}/check", post(super::curation::check_watch))
        .route("/watches/resolve", post(super::curation::resolve_watch))
        .route("/watches/{id}/toggle", post(super::curation::toggle_watch))
        .route("/watches/{id}/remove", post(super::curation::remove_watch))
        .route("/duplicates", get(super::curation::duplicates_page))
        .route("/duplicates/dismiss", post(super::curation::dismiss))
        .route("/duplicates/retry", post(super::curation::retry_duplicates))
        .route(
            "/duplicates/reindex",
            post(super::curation::reindex_duplicates),
        )
        .route(
            "/recurring",
            get(super::recurring::list)
                .post(super::recurring::create)
                .delete(super::recurring::delete),
        )
        .route("/channels", get(channels_page).post(channel_create))
        .route(
            "/channels/{id}/edit",
            get(channel_edit_page).post(channel_update),
        )
        .route(
            "/channels/{id}/template-preview",
            post(channel_template_preview),
        )
        .route("/channels/{id}/queue", get(queue_page))
        .route(
            "/channels/{id}/delete",
            get(super::channel_delete::page).post(super::channel_delete::delete),
        )
        .route("/channels/{id}/flush", post(flush_action))
        .route("/channels/{id}/schedule", post(channel_schedule))
        .route(
            "/channels/{id}/preview",
            get(preview_page).post(super::setup::start_scheduling),
        )
        .route("/setup/queue", post(super::setup::queue_post))
        .route("/queue/action", post(queue_action))
        .route("/publish", post(publish_action))
        .route("/storage/drain", post(storage_drain))
        .route("/storage/cleanup", get(cleanup_preview).post(cleanup_apply))
        .route("/storage/prune", get(prune_preview).post(prune_apply))
        .route(
            "/storage/rejected-media",
            get(rejected_media_preview).post(rejected_media_apply),
        )
        .route("/jobs", get(jobs_page))
        .route("/jobs/new", get(jobs_new))
        .route("/jobs/retry", post(jobs_retry))
        .route("/import", get(import_page).post(import_submit))
        .route("/sources", get(source_posts_page))
        .route("/sources/{id}", get(source_post_details))
        .route(
            "/access",
            get(super::access::list).post(super::access::update),
        )
        .route("/users", get(users_page).post(users_action))
        .route("/settings", get(settings_page).post(settings_save))
        .route(
            "/settings/config",
            get(super::config::config_page).post(super::config::config_save),
        )
        .route("/settings/storage", get(storage_stats))
        .route("/approval/model", get(approval_model))
        .route("/approval/retrain", post(approval_retrain))
        .route("/logout", post(logout))
        .route("/session", get(session))
        .route("/login", get(login_challenge).post(login_submit))
        .route("/app/session", post(app_session))
        .route("/app/me", get(super::app_me::page))
        .route("/app/browse", get(super::browse::catalogue))
        .route("/app/browse/channels", get(super::browse::channels))
        .route("/posts/cards", get(posts_more))
        .route("/jobs/{id}/status", get(super::admin::job))
        .route("/channels/{id}/queue/status", get(super::queue_status::get))
        .fallback(|| async {
            super::admin::error(StatusCode::NOT_FOUND, "Admin endpoint not found")
        })
        .layer(middleware::from_fn(super::admin::api_headers));

    let app = Router::new()
        .nest("/api/v1", api)
        .route("/api/status", get(api_status))
        .route("/healthz", get(health))
        .route("/admin-assets/assets/{name}", get(super::admin::asset))
        .route("/metrics", get(metrics_endpoint))
        .route(crate::bot::WEBHOOK_PATH, post(webhook))
        .route("/thumb/{hash}", get(thumb))
        .route("/media/{hash}", get(media))
        .route("/browse-media/{hash}", get(super::browse::media))
        .layer(middleware::from_fn_with_state(
            ws.clone(),
            auth::require_session,
        ))
        .layer(middleware::from_fn_with_state(
            ws.clone(),
            super::admin::navigation,
        ))
        .layer(middleware::from_fn_with_state(
            ws.clone(),
            auth::require_page_access,
        ))
        .layer(middleware::from_fn(super::admin::security_headers))
        .with_state(ws.clone());
    if ws.base_path().is_empty() {
        app
    } else {
        Router::new().nest_service(ws.base_path(), app)
    }
}

pub(super) fn check_csrf(auth: &AdminAuth, provided: &str) -> WebResult<()> {
    if auth::constant_time_eq(provided, auth.csrf()) {
        Ok(())
    } else {
        Err(WebError(Error::invalid("invalid form token (stale page?)")))
    }
}

// ------------------------------------------------------------ approval model

/// Owner-only status of the approval-likelihood model. The central access map
/// grants this route to the owner only.
async fn approval_model(
    State(ws): State<Arc<WebState>>,
) -> WebResult<Json<crate::db::approval_models::ModelStatus>> {
    let status = ws
        .app
        .db
        .call(|conn| crate::db::approval_models::model_status(conn))
        .await?;
    Ok(Json(status))
}

/// Owner-only synchronous retrain. It only updates the approval model and its
/// status; it never queues a job or changes a post state.
async fn approval_retrain(
    State(ws): State<Arc<WebState>>,
    auth: AdminAuth,
    Form(form): Form<FormMap>,
) -> WebResult<Response> {
    check_csrf(&auth, forms::field(&form, "csrf").unwrap_or_default())?;
    let outcome = ws
        .app
        .db
        .call(|conn| crate::db::approval_models::retrain(conn))
        .await?;
    Ok(Json(ApprovalRetrainView {
        message: outcome.message,
        location: "/settings",
        job_ids: Vec::new(),
        changed: outcome.changed,
        status: outcome.decision.as_str(),
        model: outcome.status,
    })
    .into_response())
}

// ---------------------------------------------------------------- auth

#[derive(serde::Serialize)]
struct PrincipalView<'a> {
    label: &'a str,
    owner: bool,
    permissions: Vec<&'static str>,
}

#[derive(serde::Serialize)]
struct SessionView<'a> {
    csrf: &'a str,
    principal: PrincipalView<'a>,
}

#[derive(serde::Serialize)]
struct ChallengeView<'a> {
    csrf: &'a str,
}

async fn session(auth: AdminAuth) -> Response {
    let permissions: Vec<&'static str> = auth.permissions.iter().map(|p| p.as_str()).collect();
    Json(SessionView {
        csrf: auth.csrf(),
        principal: PrincipalView {
            label: auth.label(),
            owner: auth.owner,
            permissions,
        },
    })
    .into_response()
}

const LOGIN_COOKIE: &str = "nujijushi_login";
const LOGIN_PATH: &str = "/api/v1/login";

async fn login_challenge(State(ws): State<Arc<WebState>>) -> Response {
    let csrf = crate::config::random_token();
    let cookie = auth::cookie(
        LOGIN_COOKIE,
        &csrf,
        &ws.url(LOGIN_PATH),
        600,
        ws.secure_cookies,
    );
    (
        [(header::SET_COOKIE, cookie)],
        Json(ChallengeView { csrf: &csrf }),
    )
        .into_response()
}

async fn login_submit(
    State(ws): State<Arc<WebState>>,
    headers: HeaderMap,
    Form(form): Form<LoginForm>,
) -> Response {
    if form.csrf.is_empty()
        || !auth::read_cookie(&headers, LOGIN_COOKIE)
            .is_some_and(|expected| auth::constant_time_eq(&form.csrf, expected))
    {
        return super::admin::error(StatusCode::FORBIDDEN, "Sign-in expired. Try again.");
    }
    let target = form
        .next
        .as_deref()
        .filter(|path| auth::local_page(path).is_some())
        .unwrap_or("/");
    let expected = ws.app.cfg.ui_token.as_deref().unwrap_or_default();
    let owner = auth::constant_time_eq(form.token.trim(), expected.trim());
    let session_token = if owner {
        ws.session.clone()
    } else {
        let token_hash = crate::db::principals::hash_token(form.token.trim());
        let now = chrono::Utc::now();
        let created = ws
            .app
            .db
            .call(move |conn| {
                let Some(principal) =
                    crate::db::principals::authenticate_hash(conn, &token_hash, now)?
                else {
                    return Ok(None);
                };
                let session = crate::db::principals::create_session(conn, principal.id, now)?;
                Ok(Some(session))
            })
            .await;
        match created {
            Ok(Some(session)) => session.token,
            Ok(None) => return super::admin::error(StatusCode::UNAUTHORIZED, "Wrong UI token"),
            Err(err) => return WebError::from(err).into_response(),
        }
    };
    let mut response = action_result(target, "Signed in");
    let cookies = [
        auth::cookie(
            auth::COOKIE,
            &session_token,
            session_path(&ws),
            2_592_000,
            ws.secure_cookies,
        ),
        auth::cookie(LOGIN_COOKIE, "", &ws.url(LOGIN_PATH), 0, ws.secure_cookies),
    ];
    for cookie in cookies {
        if let Ok(value) = HeaderValue::from_str(&cookie) {
            response.headers_mut().append(header::SET_COOKIE, value);
        }
    }
    response
}

#[derive(serde::Serialize)]
struct AppUserView {
    id: i64,
    label: String,
}

#[derive(serde::Serialize)]
struct AppSessionView {
    token: String,
    csrf: String,
    media_ticket: String,
    expires_in: i64,
    role: &'static str,
    user: AppUserView,
}

/// Sign the mobile app in from Telegram's signed `initData`.
///
/// This is an authentication endpoint like `/login`, not an admin action: it
/// takes no CSRF field and is reachable without a session. Admins receive a
/// token for the whole admin API; guests receive a token for their own
/// submissions dashboard only. Banned/unknown users get their Telegram id so
/// the owner can add them.
async fn app_session(State(ws): State<Arc<WebState>>, Form(form): Form<AppLoginForm>) -> Response {
    let Some(bot_token) = ws
        .app
        .cfg
        .bot_token
        .as_deref()
        .map(str::trim)
        .filter(|token| !token.is_empty())
    else {
        return super::admin::error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Telegram sign-in needs [telegram] bot_token",
        );
    };
    let now = chrono::Utc::now().timestamp();
    let user = match super::app_auth::validate_init_data(&form.init_data, bot_token, now) {
        Ok(user) => user,
        Err(err) => {
            tracing::warn!(reason = %err, "mobile app sign-in rejected");
            return super::admin::error(
                StatusCode::UNAUTHORIZED,
                "This Telegram sign-in is invalid or expired. Reopen the app from Telegram.",
            );
        }
    };
    let access = crate::bot::access::Access::new(ws.app.cfg.access.clone());
    let bot_user = crate::tg::botapi::BotUser {
        id: user.id,
        username: user.username.clone(),
        first_name: user.first_name.clone(),
        is_bot: false,
    };
    let role = match access.resolve(&ws.app, &bot_user).await {
        Ok(role) => role,
        Err(err) => return WebError::from(err).into_response(),
    };
    if matches!(role, crate::bot::access::Role::Banned) {
        return super::admin::error(
            StatusCode::FORBIDDEN,
            format!(
                "This app is for archive members. Your Telegram ID is {}. \
                 Ask the owner to add it to [access] guests or admins.",
                user.id
            ),
        );
    }
    let admin = role.is_admin();
    let app_role = if admin {
        super::app_auth::AppRole::Admin
    } else {
        super::app_auth::AppRole::Guest
    };
    let token = match super::app_auth::mint_session(&ws.app_session_key, user.id, app_role, now) {
        Ok(token) => token,
        Err(err) => return WebError::from(err).into_response(),
    };
    // Only admins get archive-wide media access. Guests see metadata about
    // their own submissions, never arbitrary blobs.
    let media_ticket = if admin {
        match super::app_auth::mint_media_ticket(&ws.app_media_key, now) {
            Ok(ticket) => ticket,
            Err(err) => return WebError::from(err).into_response(),
        }
    } else {
        String::new()
    };
    Json(AppSessionView {
        token,
        csrf: ws.csrf.clone(),
        media_ticket,
        expires_in: super::app_auth::SESSION_TTL_SECS,
        role: if admin { "admin" } else { "guest" },
        user: AppUserView {
            id: user.id,
            label: bot_user.label(),
        },
    })
    .into_response()
}

fn session_path(ws: &WebState) -> &str {
    if ws.base_path().is_empty() {
        "/"
    } else {
        ws.base_path()
    }
}

async fn logout(
    State(ws): State<Arc<WebState>>,
    auth: AdminAuth,
    Form(form): Form<FormMap>,
) -> WebResult<Response> {
    check_csrf(&auth, forms::field(&form, "csrf").unwrap_or_default())?;
    if let Some(token) = auth.named_session_token() {
        let token = token.to_string();
        ws.app
            .db
            .call(move |conn| crate::db::principals::delete_session(conn, &token))
            .await?;
    }
    let mut response = action_result("/login", "");
    if let Ok(cookie) = HeaderValue::from_str(&auth::cookie(
        auth::COOKIE,
        "",
        session_path(&ws),
        0,
        ws.secure_cookies,
    )) {
        response.headers_mut().insert(header::SET_COOKIE, cookie);
    }
    Ok(response)
}

// ---------------------------------------------------------------- metrics

async fn health() -> Response {
    let dirty = option_env!("NUJIJUSHI_DIRTY").map(|value| value == "true");
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({
            "status": "ok",
            "version": crate::VERSION,
            "revision": option_env!("NUJIJUSHI_REVISION"),
            "dirty": dirty,
        })),
    )
        .into_response()
}

/// Prometheus scrape endpoint. It sits outside the cookie gate because a scraper
/// has no session: it exposes counts only, never titles, captions or tokens.
async fn metrics_endpoint(State(ws): State<Arc<WebState>>) -> Response {
    match crate::metrics::render(&ws.app).await {
        Ok(body) => (
            [(
                axum::http::header::CONTENT_TYPE,
                "text/plain; version=0.0.4; charset=utf-8",
            )],
            body,
        )
            .into_response(),
        Err(err) => {
            tracing::error!("metrics render failed: {err}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}
// ---------------------------------------------------------------- webhook

/// Telegram delivery endpoint. Authenticated by the secret header instead of
/// the UI cookie, so only the `[bot] mode = "webhook"` path ever answers here.
async fn webhook(
    State(ws): State<Arc<WebState>>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let Some(expected) = ws.webhook_secret.as_deref() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let provided = headers
        .get("x-telegram-bot-api-secret-token")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if !auth::constant_time_eq(provided, expected) {
        tracing::warn!("rejected a webhook call with a bad secret");
        return StatusCode::FORBIDDEN.into_response();
    }
    if ws.app.transport.is_none() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let bot = match crate::bot::Bot::new(&ws.app).await {
        Ok(bot) => bot,
        Err(err) => {
            tracing::error!("webhook: cannot build the bot: {err}");
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
    };
    match bot.handle_webhook_body(&body).await {
        Ok(()) => StatusCode::OK.into_response(),
        Err(err @ Error::Telegram(_)) => {
            // a malformed update will never get better: tell Telegram not to retry
            tracing::warn!("webhook update rejected: {err}");
            StatusCode::BAD_REQUEST.into_response()
        }
        Err(err) => {
            // internal failure: let Telegram redeliver
            tracing::error!("webhook update failed: {err}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

// ---------------------------------------------------------------- media

pub(super) fn safe_hash(hash: &str) -> bool {
    !hash.is_empty() && hash.len() <= 80 && hash.chars().all(|c| c.is_ascii_alphanumeric())
}

const THUMB_CACHE: &str = "private, max-age=86400";

async fn thumb(
    State(ws): State<Arc<WebState>>,
    Path(hash): Path<String>,
    request_headers: HeaderMap,
) -> Response {
    let missing = (StatusCode::NOT_FOUND, [(header::CACHE_CONTROL, "no-store")]);
    if !safe_hash(&hash) {
        return missing.into_response();
    }
    let Ok(bytes) = tokio::fs::read(ws.app.blobs.thumb_path(&hash)).await else {
        return missing.into_response();
    };
    // The URL identifies the source blob. Validate the actual WebP in case a
    // thumbnail is regenerated with a different encoder or size.
    let tag = blake3::hash(&bytes).to_hex();
    let response = if thumbnail_matches(&request_headers, tag.as_str()) {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        ([(header::CONTENT_TYPE, "image/webp")], bytes).into_response()
    };
    (
        [
            (header::CACHE_CONTROL, THUMB_CACHE),
            (header::VARY, "Cookie"),
        ],
        [(header::ETAG, format!("\"{tag}\""))],
        response,
    )
        .into_response()
}

fn thumbnail_matches(headers: &HeaderMap, tag: &str) -> bool {
    headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .any(|value| {
            // Compare the opaque part of each entity tag, including weak tags.
            // A quoted value may itself contain commas.
            value.trim() == "*"
                || value
                    .split_inclusive('"')
                    .skip(1)
                    .step_by(2)
                    .any(|candidate| candidate.strip_suffix('"') == Some(tag))
        })
}

/// Restorable sinks the running server can read from right now.
///
/// This is the runtime list, not the configuration names: a sink whose HTTP
/// client could not be built cannot serve a file, so it is not offered as one.
fn readable_sinks(app: &AppState) -> Vec<Box<dyn crate::storage::Sink>> {
    crate::storage::sinks(app)
        .into_iter()
        .filter(|sink| sink.restorable())
        .collect()
}

fn sink_names(sinks: &[Box<dyn crate::storage::Sink>]) -> Vec<&'static str> {
    sinks.iter().map(|sink| sink.name()).collect()
}

pub(super) fn media_missing() -> Response {
    (StatusCode::NOT_FOUND, [(header::CACHE_CONTROL, "no-store")]).into_response()
}

/// The generic upstream/integrity failure. The response never carries a sink
/// error, an endpoint or an object key.
pub(super) fn media_failure(status: StatusCode) -> Response {
    (
        status,
        [(header::CACHE_CONTROL, "no-store")],
        "The archived file could not be read",
    )
        .into_response()
}

fn media_response(ext: &str, bytes: Vec<u8>, mirrored: bool) -> Response {
    let mime = crate::blob::mime_for(ext).unwrap_or("application/octet-stream");
    let mut response = ([(header::CONTENT_TYPE, mime)], bytes).into_response();
    if mirrored {
        // The bytes were read from a storage sink for this authenticated
        // request only: never let a shared cache keep or replay them.
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, no-store"),
        );
    }
    response
}

/// The admin media route: cookie, UI token or media ticket authorizes it.
async fn media(State(ws): State<Arc<WebState>>, Path(hash): Path<String>) -> Response {
    if !safe_hash(&hash) {
        return media_missing();
    }
    serve_archived(&ws, &hash).await
}

/// Serve one archived blob by content hash to a caller that has already
/// decided the viewer may read it: local first, then the exact object key a
/// restorable sink's ledger recorded for this content hash.
///
/// Remote bytes are verified against the content hash before they are sent and
/// are never written back to the blob store, so viewing a full-size archived
/// file neither rehydrates it nor lifts local reclamation. A missing ledger
/// candidate is a 404; an unreadable or mismatching upstream copy is a 502 so
/// the caller can tell "not archived there" from "read failed".
pub(super) async fn serve_archived(ws: &WebState, hash: &str) -> Response {
    let lookup = hash.to_string();
    let ext = match ws
        .app
        .db
        .call(move |conn| prune_db::blob_ext(conn, &lookup))
        .await
    {
        Ok(ext) => ext,
        Err(err) => {
            tracing::error!(hash = %hash, "cannot read the blob catalogue: {err}");
            return media_failure(StatusCode::INTERNAL_SERVER_ERROR);
        }
    };
    let Some(ext) = ext else {
        return media_missing();
    };
    match tokio::fs::read(ws.app.blobs.path_for(hash, &ext)).await {
        Ok(bytes) => return media_response(&ext, bytes, false),
        // a reclaimed local copy is expected; the sink may still hold it
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            tracing::warn!(hash = %hash, "cannot read local media: {err}");
            return media_failure(StatusCode::INTERNAL_SERVER_ERROR);
        }
    }

    let sinks = readable_sinks(&ws.app);
    if sinks.is_empty() {
        return media_missing();
    }
    let names = sink_names(&sinks);
    let lookup = hash.to_string();
    let copies = match ws
        .app
        .db
        .call(move |conn| mirror_db::copies_of_hash(conn, &lookup, &names))
        .await
    {
        Ok(copies) => copies,
        Err(err) => {
            tracing::error!(hash = %hash, "cannot read the mirror ledger: {err}");
            return media_failure(StatusCode::INTERNAL_SERVER_ERROR);
        }
    };
    if copies.is_empty() {
        return media_missing();
    }

    // Prefer the sink order the configuration returned; within a sink the
    // ledger's ordered keys are tried exactly as recorded.
    for sink in &sinks {
        for copy in copies.iter().filter(|copy| copy.sink == sink.name()) {
            match sink.fetch(&copy.object_key).await {
                Ok(bytes) => {
                    if blake3::hash(&bytes).to_hex().as_str() != hash {
                        tracing::warn!(
                            hash = %hash,
                            sink = sink.name(),
                            "stored bytes do not match the ledger content hash"
                        );
                        continue;
                    }
                    return media_response(&ext, bytes, true);
                }
                Err(_) => {
                    // Sink errors may carry endpoint URLs or response bodies;
                    // the sink name and content hash are enough to diagnose it.
                    tracing::warn!(
                        hash = %hash,
                        sink = sink.name(),
                        "cannot read mirrored media from a storage sink"
                    );
                }
            }
        }
    }
    media_failure(StatusCode::BAD_GATEWAY)
}

// ---------------------------------------------------------------- dashboard

async fn dashboard(State(ws): State<Arc<WebState>>) -> WebResult<Json<DashboardPage>> {
    let app = &ws.app;
    let (stats, posts, delivered) = app
        .db
        .call(|conn| {
            let posts = post_db::count(conn, None)?;
            let stats = DashboardStats {
                posts,
                approved: post_db::count(conn, Some(PostState::Approved))?,
                queued: queue_db::count_all(conn, QueueState::Queued)?,
                sent: queue_db::count_successful_sends(conn)?,
                unknown: queue_db::count_all(conn, QueueState::Unknown)?,
            };
            Ok((stats, posts, queue_db::has_confirmed_delivery(conn)?))
        })
        .await?;

    let channels = app.db.call(|conn| channel_db::list(conn)).await?;
    let now = chrono::Utc::now();
    let mut channel_views = Vec::new();
    let mut setup_channels = Vec::new();
    for channel in &channels {
        let channel_id = channel.id;
        let since = crate::queue::scheduler::local_day_start(channel, now);
        let (counts, sent_today) = app
            .db
            .call(move |conn| {
                Ok((
                    queue_db::counts(conn, channel_id)?,
                    queue_db::sends_since(conn, channel_id, since)?,
                ))
            })
            .await?;
        let count = |state: QueueState| {
            counts
                .iter()
                .find(|(name, _)| name == state.as_str())
                .map_or(0, |(_, n)| *n)
        };
        let queued = count(QueueState::Queued);
        setup_channels.push(super::setup::ChannelProgress {
            id: channel.id,
            active: channel.enabled && !channel.paused,
            queued: queued > 0,
            held: count(QueueState::Held) > 0,
            sending: count(QueueState::Sending) > 0,
            sent: count(QueueState::Sent) > 0,
        });
        // when the next post would go out, if the scheduler is running
        let next_at = if queued > 0 {
            crate::queue::scheduler::upcoming_slots(channel, now, sent_today, queued, 1)
                .into_iter()
                .next()
                .map(|slot| slot.to_rfc3339())
        } else {
            None
        };
        channel_views.push(DashboardChannel {
            publishing: count(QueueState::Sending) > 0,
            id: channel.id,
            title: channel.title.clone(),
            tg_id: channel.tg_id.clone(),
            queued,
            interval: channel.interval_minutes,
            nsfw_policy: channel.nsfw_policy.as_str(),
            paused: channel.paused,
            enabled: channel.enabled,
            balance_queue: channel.balance_queue,
            auto_cover: channel.auto_cover,
            failures: channel.consecutive_failures,
            next: crate::tg::publish::next_slot_hint(channel, now, sent_today, queued),
            next_at,
            tz: channel.tz.clone(),
            reason: crate::queue::scheduler::slot_reason(channel, now, sent_today),
        });
    }

    let sends = crate::tg::audit::recent(app, 8).await?;
    let send_views: Vec<SendView> = sends
        .iter()
        .map(|send| SendView {
            channel_id: send.channel_id,
            channel: channels
                .iter()
                .find(|channel| channel.id == send.channel_id)
                .map(|channel| channel.title.clone())
                .unwrap_or_else(|| format!("channel #{}", send.channel_id)),
            post_id: send.post_id,
            ok: send.ok,
            at: send
                .sent_at
                .with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string(),
            at_iso: send.sent_at.to_rfc3339(),
            ids: send.tg_message_ids.clone(),
            error: send.error.clone(),
        })
        .collect();

    let mirrors = app
        .db
        .call(|conn| crate::db::mirrors::summary(conn))
        .await?;
    let mut storage_views: Vec<SinkView> = Vec::new();
    for sink in crate::storage::sinks(app) {
        let counts: Vec<&(String, String, i64)> = mirrors
            .iter()
            .filter(|(name, _, _)| name == sink.name())
            .collect();
        let get = |state: &str| {
            counts
                .iter()
                .filter(|(_, name, _)| name == state)
                .map(|(_, _, count)| *count)
                .sum::<i64>()
        };
        storage_views.push(SinkView {
            name: sink.name().to_string(),
            location: sink.describe(),
            done: get("done"),
            pending: get("pending"),
            failed: get("failed"),
            blocked: get("blocked"),
        });
    }

    let job_views = app
        .db
        .call(move |conn| job_views(conn, &job_db::list(conn, 6)?, now))
        .await?;

    let unknown = app
        .db
        .call(|conn| queue_db::unconfirmed(conn, None))
        .await?;

    let scheduler = scheduler_view(app, now).await?;
    let setup = super::setup::view(
        &app.cfg,
        posts > 0,
        delivered,
        &setup_channels,
        !scheduler.stale,
    );
    Ok(Json(DashboardPage {
        stats,
        channels: channel_views,
        sends: send_views,
        jobs: job_views,
        recent_unknown: unknown,
        storage: storage_views,
        scheduler,
        setup,
    }))
}

// ---------------------------------------------------------------- posts

#[derive(serde::Deserialize)]
struct TagAutocompleteQuery {
    q: Option<String>,
    post_id: Option<i64>,
}

#[derive(serde::Serialize)]
struct TagMatch {
    name: String,
    count: i64,
}

async fn tag_autocomplete(
    State(ws): State<Arc<WebState>>,
    Query(query): Query<TagAutocompleteQuery>,
) -> WebResult<Json<Vec<TagMatch>>> {
    let Some(q) = query.q.filter(|q| !q.trim().is_empty()) else {
        return Ok(Json(Vec::new()));
    };
    let tags = ws
        .app
        .db
        .call(move |conn| tag_db::autocomplete(conn, &q, query.post_id))
        .await?;
    Ok(Json(
        tags.into_iter()
            .map(|(name, count)| TagMatch { name, count })
            .collect(),
    ))
}

#[derive(serde::Deserialize)]
struct NewPostsQuery {
    after: i64,
    #[serde(flatten)]
    filter: PostFilter,
}

#[derive(serde::Serialize)]
struct NewPostsView {
    count: i64,
}

/// Cheap filter-aware probe for the posts grid's "new posts" bar.
async fn posts_new(
    State(ws): State<Arc<WebState>>,
    Query(mut query): Query<NewPostsQuery>,
) -> WebResult<Json<NewPostsView>> {
    let sort = query.filter.post_sort().map_err(Error::invalid)?;
    if sort == PostSort::Recommended {
        query.filter.state = Some(PostState::New.as_str().to_string());
    }
    let filter = grid_filter(&query.filter, 1);
    let after = query.after;
    let count = ws
        .app
        .db
        .call(move |conn| post_db::count_newer(conn, &filter, after))
        .await?;
    Ok(Json(NewPostsView { count }))
}

async fn posts_page(
    State(ws): State<Arc<WebState>>,
    Query(mut query): Query<PostFilter>,
) -> WebResult<Json<PostsPage>> {
    let app = &ws.app;
    let sort = query.post_sort().map_err(Error::invalid)?;
    let per_page = query
        .per_page
        .as_deref()
        .and_then(post_page_size)
        .unwrap_or(POST_PAGE_SIZES[0]);
    let requested_page = query.page.unwrap_or(1);
    if sort == PostSort::Recommended {
        // Recommended only ever lists unreviewed posts: force `state=new`
        // while preserving every other filter.
        query.state = Some(PostState::New.as_str().to_string());
    }
    let filter = grid_filter(&query, per_page);
    let (cards, mut decorations, scores, total, archive_total, page, page_count, next_cursor) = app
        .db
        .call(move |conn| {
            let tx = conn.transaction()?;
            let total = post_db::count_cards(&tx, &filter)?;
            let archive_total = post_db::count(&tx, None)?;
            let page_count = (total.saturating_add(per_page - 1) / per_page).max(1);
            let page = requested_page.clamp(1, page_count);
            let (cards, next, scores) = match sort {
                PostSort::Newest => {
                    let page_filter = post_db::PostFilter {
                        offset: (page - 1) * per_page,
                        ..filter
                    };
                    let cards = post_db::cards(&tx, &page_filter)?;
                    let next = if page < page_count {
                        next_card_cursor(&tx, &cards)?
                    } else {
                        None
                    };
                    let scores = score_cards(&tx, &cards)?;
                    (cards, next, scores)
                }
                PostSort::Recommended => {
                    let ranked = rank_recommended(&tx, &filter)?;
                    let offset = ((page - 1) * per_page) as usize;
                    let end = (offset + per_page as usize).min(ranked.len());
                    let slice = ranked.get(offset..end).unwrap_or(&[]);
                    let cards = slice.iter().map(|item| item.card.clone()).collect();
                    let scores = slice_scores(slice);
                    let next = if page < page_count {
                        slice.last().map(recommended_cursor)
                    } else {
                        None
                    };
                    (cards, next, scores)
                }
            };
            let decorations = grid_decorations(&tx, &cards)?;
            tx.commit()?;
            Ok((
                cards,
                decorations,
                scores,
                total,
                archive_total,
                page,
                page_count,
                next,
            ))
        })
        .await?;
    let active_tags = query
        .selected_tags()
        .into_iter()
        .filter_map(|tag| tag_db::normalize(&tag))
        .collect::<Vec<_>>();
    let sources = app.db.call(|conn| post_db::sources(conn)).await?;
    let (tags, channels, default_channel) = app
        .db
        .call({
            let active_tags = active_tags.clone();
            move |conn| {
                let mut tags = tag_db::most_used(conn, 30)?;
                for tag in active_tags.iter().rev() {
                    tags.retain(|(name, _)| name != tag);
                    let count = tag_db::visible_count(conn, tag)?;
                    tags.insert(0, (tag.clone(), count));
                }
                let channels = channel_db::list(conn)?;
                let default = crate::db::web_queue_default(conn, &channels)?;
                Ok((tags, channels, default))
            }
        })
        .await?;
    let cards = grid_card_views(cards, &mut decorations, &query, &scores);

    Ok(Json(PostsPage {
        cards,
        total,
        archive_total,
        page_number: page,
        page_count,
        per_page,
        next_cursor,
        default_channel,
        page_sizes: POST_PAGE_SIZES,
        grid_url: query.page_url(page, per_page),
        previous_page: (page > 1).then(|| query.page_url(page - 1, per_page)),
        next_page: (page < page_count).then(|| query.page_url(page + 1, per_page)),
        sources,
        top_tags: tags
            .iter()
            .map(|(tag, count)| TagCount {
                tag: tag.clone(),
                count: *count,
                url: query.tag_url(Some(tag)),
                active: active_tags.contains(tag),
            })
            .collect::<Vec<_>>(),
        clear_tag_url: query.tag_url(None),
        channels: channels.iter().map(ChannelChoice::from).collect(),
        states: PostState::all()
            .iter()
            .map(|s| s.as_str())
            .collect::<Vec<_>>(),
        filters: FiltersView {
            state: query.state,
            source: query.source,
            tag: query.tag.clone(),
            nsfw: query.nsfw,
            ai: query.ai,
            sent: query.sent,
            search: query.search,
        },
        setup: query.setup,
        embeddings_enabled: app.cfg.embeddings.enabled,
    }))
}

fn grid_filter(query: &PostFilter, limit: i64) -> post_db::PostFilter {
    post_db::PostFilter {
        state: query
            .state
            .as_deref()
            .filter(|s| !s.is_empty() && *s != "all")
            .and_then(PostState::try_parse),
        source: query.source.clone().filter(|s| !s.is_empty()),
        tags: query.selected_tags(),
        nsfw: match query.nsfw.as_deref() {
            Some("yes") => Some(true),
            Some("no") => Some(false),
            _ => None,
        },
        ai_generated: match query.ai.as_deref() {
            Some("yes") => Some(true),
            Some("no") => Some(false),
            _ => None,
        },
        // the grid is about "what is still to publish": sent posts are hidden
        // unless asked for, and `?sent=all` brings them back
        sent: match query.sent.as_deref() {
            Some("yes") => post_db::SentFilter::Sent,
            Some("all") => post_db::SentFilter::Any,
            Some("not_queued") => post_db::SentFilter::NotQueued,
            _ => post_db::SentFilter::NotSent,
        },
        // rejected posts are the curator's "no": the grid hides them unless the
        // state filter asks for something (`?state=all`, `?state=rejected`)
        without_rejected: matches!(query.state.as_deref(), None | Some("")),
        author_id: None,
        author_ids: Vec::new(),
        search: query.search.clone().filter(|s| !s.is_empty()),
        limit,
        offset: 0,
    }
}

fn next_card_cursor(
    conn: &Connection,
    cards: &[crate::model::PostCard],
) -> crate::error::Result<Option<String>> {
    cards
        .last()
        .map(|card| post_db::card_cursor(conn, card.id))
        .transpose()
}

#[derive(Default)]
struct CardDecoration {
    tags: Vec<String>,
    queue: Vec<CardBadge>,
}

fn grid_decorations(
    conn: &Connection,
    cards: &[crate::model::PostCard],
) -> crate::error::Result<HashMap<i64, CardDecoration>> {
    let ids: Vec<_> = cards.iter().map(|card| card.id).collect();
    let mut out = HashMap::<i64, CardDecoration>::new();
    for (post, channel_id, channel, state) in queue_db::card_states(conn, &ids)? {
        out.entry(post).or_default().queue.push(CardBadge {
            class: state.as_str(),
            label: queue_state_label(state),
            channel,
            channel_id,
        });
    }
    for (post, tag) in tag_db::card_tags(conn, &ids)? {
        out.entry(post).or_default().tags.push(tag);
    }
    Ok(out)
}

fn grid_card_views(
    cards: Vec<crate::model::PostCard>,
    decorations: &mut HashMap<i64, CardDecoration>,
    query: &PostFilter,
    scores: &HashMap<i64, crate::approval::ApprovalEstimate>,
) -> Vec<PostCardView> {
    cards
        .into_iter()
        .map(|card| {
            let decoration = decorations.remove(&card.id).unwrap_or_default();
            let ai_generated = decoration
                .tags
                .iter()
                .any(|tag| tag == tag_db::AI_GENERATED);
            let approval = scores.get(&card.id).map(ApprovalView::from);
            PostCardView {
                id: card.id,
                source: card.source,
                title: card.title,
                rating: card.rating.as_str(),
                state: card.state.as_str(),
                artist: card.author_name,
                artist_id: card.author_id,
                submitted_by: card.submitted_by,
                submitter: card.submitter,
                submitter_guest: card.submitter_guest,
                media_count: card.media_count,
                thumb: card.thumb_hash,
                nsfw: card.nsfw,
                ai_generated,
                snippet: card.snippet,
                pushed: card.pushed,
                delivered: card.delivered,
                queue_badges: decoration.queue,
                tags: decoration
                    .tags
                    .into_iter()
                    .map(|tag| CardTag {
                        url: query.tag_url(Some(&tag)),
                        name: tag,
                    })
                    .collect(),
                approval,
                imported: card
                    .imported_at
                    .with_timezone(&chrono::Local)
                    .format("%m-%d %H:%M")
                    .to_string(),
                imported_at: card.imported_at.to_rfc3339(),
            }
        })
        .collect()
}

/// Project saved-post rows into the regular grid card view with queue badges,
/// tags and the approval meter. Used by semantic search and similar posts.
pub(super) fn card_views_for_posts(
    conn: &Connection,
    cards: Vec<crate::model::PostCard>,
    query: &PostFilter,
) -> crate::error::Result<Vec<PostCardView>> {
    if cards.is_empty() {
        return Ok(Vec::new());
    }
    let mut decorations = grid_decorations(conn, &cards)?;
    let scores = score_cards(conn, &cards)?;
    Ok(grid_card_views(cards, &mut decorations, query, &scores))
}

async fn posts_more(
    State(ws): State<Arc<WebState>>,
    Query(mut query): Query<PostFilter>,
) -> WebResult<Json<CardsPage>> {
    const BATCH: usize = 24;
    let sort = query.post_sort().map_err(Error::invalid)?;
    if sort == PostSort::Recommended {
        query.state = Some(PostState::New.as_str().to_string());
    }
    let filter = grid_filter(&query, (BATCH + 1) as i64);
    let raw_cursor = query.cursor.clone();
    let (cards, mut decorations, scores, next_cursor) = ws
        .app
        .db
        .call(move |conn| {
            let tx = conn.transaction()?;
            let (cards, next, scores) = match sort {
                PostSort::Newest => {
                    let cursor = raw_cursor
                        .as_deref()
                        .and_then(parse_card_cursor)
                        .ok_or_else(|| {
                            Error::invalid("Invalid posts cursor. Reload Posts and try again.")
                        })?;
                    let mut cards = post_db::cards_before(&tx, &filter, Some(cursor))?;
                    let more = cards.len() > BATCH;
                    cards.truncate(BATCH);
                    let next = if more {
                        next_card_cursor(&tx, &cards)?
                    } else {
                        None
                    };
                    let scores = score_cards(&tx, &cards)?;
                    (cards, next, scores)
                }
                PostSort::Recommended => {
                    let cursor = raw_cursor
                        .as_deref()
                        .and_then(parse_recommended_cursor)
                        .ok_or_else(|| {
                            Error::invalid("Invalid posts cursor. Reload Posts and try again.")
                        })?;
                    let ranked = rank_recommended(&tx, &filter)?;
                    let mut after: Vec<_> = ranked
                        .into_iter()
                        .filter(|item| recommended_after(item, &cursor))
                        .collect();
                    let more = after.len() > BATCH;
                    after.truncate(BATCH);
                    let next = if more {
                        after.last().map(recommended_cursor)
                    } else {
                        None
                    };
                    let scores = slice_scores(&after);
                    let cards = after.into_iter().map(|item| item.card).collect();
                    (cards, next, scores)
                }
            };
            let decorations = grid_decorations(&tx, &cards)?;
            tx.commit()?;
            Ok((cards, decorations, scores, next))
        })
        .await?;
    Ok(Json(CardsPage {
        cards: grid_card_views(cards, &mut decorations, &query, &scores),
        next_cursor,
    }))
}

fn parse_card_cursor(cursor: &str) -> Option<(String, i64)> {
    let (time, id) = cursor.split_once('|')?;
    chrono::DateTime::parse_from_rfc3339(time).ok()?;
    Some((time.to_owned(), id.parse().ok()?))
}

#[derive(Debug, Clone, Copy)]
enum RecommendedRank {
    Probability(f64),
    Unestimated,
}

#[derive(Debug, Clone, Copy)]
struct RecommendedCursor {
    rank: RecommendedRank,
    imported_at: chrono::DateTime<chrono::Utc>,
    id: i64,
}

struct RankedCard {
    card: crate::model::PostCard,
    estimate: Option<crate::approval::ApprovalEstimate>,
}

impl RankedCard {
    fn rank(&self) -> RecommendedRank {
        match &self.estimate {
            Some(estimate) => RecommendedRank::Probability(estimate.probability),
            None => RecommendedRank::Unestimated,
        }
    }
}

fn compare_rank(a: RecommendedRank, b: RecommendedRank) -> Ordering {
    match (a, b) {
        (RecommendedRank::Probability(a), RecommendedRank::Probability(b)) => a.total_cmp(&b),
        (RecommendedRank::Probability(_), RecommendedRank::Unestimated) => Ordering::Greater,
        (RecommendedRank::Unestimated, RecommendedRank::Probability(_)) => Ordering::Less,
        (RecommendedRank::Unestimated, RecommendedRank::Unestimated) => Ordering::Equal,
    }
}

fn score_cards(
    conn: &Connection,
    cards: &[crate::model::PostCard],
) -> crate::error::Result<HashMap<i64, crate::approval::ApprovalEstimate>> {
    if cards.is_empty() {
        return Ok(HashMap::new());
    }
    let ids: Vec<i64> = cards.iter().map(|card| card.id).collect();
    crate::db::approval_models::score_posts(conn, &ids)
}

fn slice_scores(cards: &[RankedCard]) -> HashMap<i64, crate::approval::ApprovalEstimate> {
    cards
        .iter()
        .filter_map(|item| {
            item.estimate
                .clone()
                .map(|estimate| (item.card.id, estimate))
        })
        .collect()
}

/// Rank every matching candidate for the Recommended view: highest predicted
/// approval probability first, then newest import and highest id. Candidates
/// without an estimate (cold start below the heuristic minimum) follow in the
/// same newest-first order because there is no probability to rank them by.
fn rank_recommended(
    conn: &Connection,
    filter: &post_db::PostFilter,
) -> crate::error::Result<Vec<RankedCard>> {
    let cards = post_db::cards_all(conn, filter)?;
    if cards.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<i64> = cards.iter().map(|card| card.id).collect();
    let mut estimates = crate::db::approval_models::score_posts(conn, &ids)?;
    let mut ranked: Vec<RankedCard> = cards
        .into_iter()
        .map(|card| {
            let estimate = estimates.remove(&card.id);
            RankedCard { card, estimate }
        })
        .collect();
    ranked.sort_by(|a, b| {
        compare_rank(b.rank(), a.rank())
            .then_with(|| b.card.imported_at.cmp(&a.card.imported_at))
            .then_with(|| b.card.id.cmp(&a.card.id))
    });
    Ok(ranked)
}

fn recommended_cursor(item: &RankedCard) -> String {
    let rank = match item.rank() {
        RecommendedRank::Probability(probability) => format!("{:016x}", probability.to_bits()),
        RecommendedRank::Unestimated => "none".to_string(),
    };
    format!(
        "{rank}|{}|{}",
        item.card.imported_at.to_rfc3339(),
        item.card.id
    )
}

fn parse_recommended_cursor(cursor: &str) -> Option<RecommendedCursor> {
    let mut parts = cursor.splitn(3, '|');
    let rank = parts.next()?;
    let imported_at = parts.next()?;
    let id = parts.next()?.parse::<i64>().ok()?;
    if id <= 0 {
        return None;
    }
    let imported_at = chrono::DateTime::parse_from_rfc3339(imported_at)
        .ok()?
        .with_timezone(&chrono::Utc);
    let rank = if rank == "none" {
        RecommendedRank::Unestimated
    } else {
        if rank.len() != 16 {
            return None;
        }
        let bits = u64::from_str_radix(rank, 16).ok()?;
        let probability = f64::from_bits(bits);
        if !probability.is_finite() || !(0.0..=1.0).contains(&probability) {
            return None;
        }
        RecommendedRank::Probability(probability)
    };
    Some(RecommendedCursor {
        rank,
        imported_at,
        id,
    })
}

fn recommended_after(item: &RankedCard, cursor: &RecommendedCursor) -> bool {
    match compare_rank(item.rank(), cursor.rank) {
        Ordering::Less => true,
        Ordering::Greater => false,
        Ordering::Equal => (item.card.imported_at, item.card.id) < (cursor.imported_at, cursor.id),
    }
}

#[derive(Clone, Copy, Default, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum ArtistArchiveView {
    #[default]
    Saved,
    Sources,
}

#[derive(serde::Deserialize)]
struct ArtistPageQuery {
    #[serde(default)]
    view: ArtistArchiveView,
    cursor: Option<String>,
    limit: Option<i64>,
    search: Option<String>,
    tag: Option<String>,
    state: Option<String>,
    source: Option<String>,
    nsfw: Option<String>,
    ai: Option<String>,
    sent: Option<String>,
}

impl ArtistPageQuery {
    fn selected_tags(&self) -> Vec<String> {
        forms::selected_tags(self.tag.as_deref())
    }
}

/// The saved-view filter for the artist archive. Unlike the curation grid, the
/// archive keeps every saved state (rejected/archived included) and every sent
/// post unless the query asks otherwise; empty or unrecognised values are
/// ignored, which leaves the historical all-posts feed intact.
fn artist_saved_filter(query: &ArtistPageQuery, limit: i64) -> post_db::PostFilter {
    post_db::PostFilter {
        state: query
            .state
            .as_deref()
            .filter(|state| !state.is_empty() && *state != "all")
            .and_then(PostState::try_parse),
        source: query.source.clone().filter(|source| !source.is_empty()),
        tags: query.selected_tags(),
        nsfw: match query.nsfw.as_deref() {
            Some("yes") => Some(true),
            Some("no") => Some(false),
            _ => None,
        },
        ai_generated: match query.ai.as_deref() {
            Some("yes") => Some(true),
            Some("no") => Some(false),
            _ => None,
        },
        sent: match query.sent.as_deref() {
            Some("yes") => post_db::SentFilter::Sent,
            Some("not_queued") => post_db::SentFilter::NotQueued,
            // absent, `all` and junk keep the archive's sent history
            _ => post_db::SentFilter::Any,
        },
        without_rejected: false,
        search: query
            .search
            .clone()
            .filter(|search| !search.trim().is_empty()),
        limit,
        ..Default::default()
    }
}

#[derive(serde::Serialize)]
struct ArtistArchivePage {
    artist: ArtistView,
    profile: ArtistProfileView,
    accounts: Vec<ArtistView>,
    watch_suggestions: Vec<WatchSuggestion>,
    /// Watched feeds attached to any account in the artist's group.
    watches: Vec<WatchView>,
    /// Shared artist tags, or null when the account cannot carry them.
    artist_tags: Option<Vec<String>>,
    can_edit_tags: bool,
    /// Latest public bio supplied by a source account, rendered as plain text.
    source_description: Option<String>,
    /// Supported profile links found in descriptions, not yet watched.
    source_suggestions: Vec<ArtistSourceSuggestionView>,
    dismissed_source_suggestions: Vec<ArtistSourceSuggestionView>,
    view: ArtistArchiveView,
    saved: Vec<PostCardView>,
    sources: Vec<ArtistSourceView>,
    next_cursor: Option<String>,
}

#[derive(serde::Serialize)]
struct ArtistSourceSuggestionView {
    id: i64,
    account_id: i64,
    source: String,
    url: String,
    /// "source" for an imported bio, "profile" for the curated description.
    origin: String,
}

#[derive(serde::Serialize)]
struct ArtistProfileView {
    name: Option<String>,
    description: String,
    main_source: String,
    gallery_enabled: bool,
}

#[derive(serde::Serialize)]
struct WatchSuggestion {
    account_id: i64,
    name: String,
    source: &'static str,
    url: String,
    watch_id: Option<i64>,
}

fn artist_watches(
    conn: &Connection,
    accounts: &[Author],
    now: chrono::DateTime<chrono::Utc>,
) -> crate::error::Result<(Vec<WatchView>, Vec<WatchSuggestion>)> {
    let ids: Vec<_> = accounts.iter().map(|account| account.id).collect();
    let mut seen = HashSet::new();
    let mut suggestions: Vec<_> = accounts
        .iter()
        .filter_map(|account| {
            let feed = crate::source::watch::Feed::for_author(account)?;
            seen.insert(feed.url.clone()).then(|| WatchSuggestion {
                account_id: account.id,
                name: account.display().chars().take(100).collect(),
                source: feed.source(),
                url: feed.url,
                watch_id: None,
            })
        })
        .collect();
    let urls: Vec<_> = suggestions.iter().map(|s| s.url.clone()).collect();
    let mut watches = watch_db::for_artist(conn, &ids, &urls)?;
    // Keep an unassigned feed's checkpoint and settings; don't offer to
    // duplicate or silently take a feed already owned by another artist.
    suggestions.retain_mut(|suggestion| {
        let Some(existing) = watches.iter().find(|watch| watch.url == suggestion.url) else {
            return true;
        };
        suggestion.watch_id = Some(existing.id);
        existing.author_id.is_none()
    });
    watches.retain(|watch| watch.author_id.is_some_and(|id| ids.contains(&id)));
    Ok((
        super::curation::watch_views(conn, watches, now)?,
        suggestions,
    ))
}

fn artist_view(artist: &Author) -> ArtistView {
    ArtistView {
        id: artist.id,
        name: artist.display(),
        source: artist.source.clone(),
        source_id: artist.source_id.clone(),
        url: artist_db::profile::account_url(artist),
    }
}

async fn artist_page(
    State(ws): State<Arc<WebState>>,
    Path(id): Path<i64>,
    Query(query): Query<ArtistPageQuery>,
) -> WebResult<Json<ArtistArchivePage>> {
    let limit = query.limit.unwrap_or(24).clamp(1, 60);
    // The filters only narrow the saved view; the sources view keeps its own
    // integer cursor. Both keep the historical all-posts feed when unset.
    let filter = artist_saved_filter(&query, limit + 1);
    let gallery_enabled = ws.app.cfg.artist_gallery_url.is_some();
    let now = chrono::Utc::now();
    let page = ws
        .app
        .db
        .call(move |conn| {
            let tx = conn.transaction()?;
            let artist = artist_db::get(&tx, id)?;
            let accounts = artist_db::accounts(&tx, &artist)?;
            let profile = artist_db::profile::load(&tx, id)?;
            let owner = accounts
                .iter()
                .find(|a| a.id == profile.artist_id)
                .ok_or_else(|| Error::other("Artist profile owner is not a member"))?;
            let mut artist = artist_view(owner);
            if let Some(name) = &profile.name {
                artist.name.clone_from(name);
            }
            let (watches, watch_suggestions) = artist_watches(&tx, &accounts, now)?;
            let main_source = if let Some(account) = profile.main_account_id {
                format!("account:{account}")
            } else if let Some(watch) = profile.main_watch_id {
                format!("watch:{watch}")
            } else {
                String::new()
            };
            let artist_tags = tag_db::for_artist(&tx, artist.id)?;
            let source_description = artist_db::sources::source_description(&tx, id)?
                .map(|text| crate::text::plain_if_markup(&text));
            let source_suggestions = artist_db::sources::for_artist(&tx, id)?;
            let invalid_cursor =
                || Error::invalid("Invalid artist archive cursor. Reload and try again.");
            let (saved, sources, next_cursor) = match query.view {
                ArtistArchiveView::Saved => {
                    let cursor = query
                        .cursor
                        .as_deref()
                        .map(|cursor| parse_card_cursor(cursor).ok_or_else(invalid_cursor))
                        .transpose()?;
                    // Unlike the curation grid, the artist archive includes all saved states.
                    let mut cards = artist_db::saved_with_filter(&tx, &accounts, &filter, cursor)?;
                    let more = cards.len() > limit as usize;
                    cards.truncate(limit as usize);
                    let next = if more {
                        next_card_cursor(&tx, &cards)?
                    } else {
                        None
                    };
                    let mut decorations = grid_decorations(&tx, &cards)?;
                    let scores = score_cards(&tx, &cards)?;
                    let cards =
                        grid_card_views(cards, &mut decorations, &PostFilter::default(), &scores);
                    (cards, Vec::new(), next)
                }
                ArtistArchiveView::Sources => {
                    let before = query
                        .cursor
                        .as_deref()
                        .map(|cursor| cursor.parse::<i64>().map_err(|_| invalid_cursor()))
                        .transpose()?;
                    let mut sources = artist_db::sources_in(&tx, &accounts, before, limit + 1)?;
                    let more = sources.len() > limit as usize;
                    sources.truncate(limit as usize);
                    let next = if more {
                        sources.last().map(|source| source.id.to_string())
                    } else {
                        None
                    };
                    let sources = sources
                        .into_iter()
                        .map(|source| ArtistSourceView {
                            id: source.id,
                            source: source.source,
                            source_id: source.source_id,
                            title: source.title.as_deref().map(crate::text::plain_if_markup),
                            url: crate::source::safe_author_url(source.url.as_deref()),
                            rating: source.rating,
                            imported_at: source.imported_at,
                            archive_only: source.saved_post_id.is_none(),
                            saved_post_id: source.saved_post_id,
                        })
                        .collect();
                    (Vec::new(), sources, next)
                }
            };
            tx.commit()?;
            Ok(ArtistArchivePage {
                artist,
                profile: ArtistProfileView {
                    name: profile.name,
                    description: profile.description,
                    main_source,
                    gallery_enabled,
                },
                accounts: accounts.iter().map(artist_view).collect(),
                watch_suggestions,
                watches,
                artist_tags: Some(artist_tags),
                can_edit_tags: true,
                source_description,
                source_suggestions: source_suggestions
                    .suggested
                    .into_iter()
                    .map(|item| ArtistSourceSuggestionView {
                        id: item.id,
                        account_id: item.account_id,
                        source: item.source,
                        url: item.url,
                        origin: item.origin,
                    })
                    .collect(),
                dismissed_source_suggestions: source_suggestions
                    .dismissed
                    .into_iter()
                    .map(|item| ArtistSourceSuggestionView {
                        id: item.id,
                        account_id: item.account_id,
                        source: item.source,
                        url: item.url,
                        origin: item.origin,
                    })
                    .collect(),
                view: query.view,
                saved,
                sources,
                next_cursor,
            })
        })
        .await?;
    Ok(Json(page))
}

#[derive(serde::Deserialize)]
struct ArtistProfileForm {
    #[serde(default)]
    csrf: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    main_source: String,
    #[serde(default)]
    view: ArtistArchiveView,
}

async fn artist_profile_action(
    State(ws): State<Arc<WebState>>,
    Path(id): Path<i64>,
    auth: AdminAuth,
    Form(form): Form<ArtistProfileForm>,
) -> WebResult<Response> {
    use artist_db::profile::MainSource;
    check_csrf(&auth, &form.csrf)?;
    let main = if form.main_source.is_empty() {
        MainSource::Default
    } else {
        let invalid = || Error::invalid("Invalid artist caption link");
        let (kind, raw) = form.main_source.split_once(':').ok_or_else(invalid)?;
        let id = raw
            .parse::<i64>()
            .ok()
            .filter(|id| *id > 0)
            .ok_or_else(invalid)?;
        match kind {
            "account" => MainSource::Account(id),
            "watch" => MainSource::Watch(id),
            _ => return Err(invalid().into()),
        }
    };
    let owner = ws
        .app
        .db
        .call(move |conn| artist_db::profile::save(conn, id, &form.name, &form.description, main))
        .await?;
    let query = match form.view {
        ArtistArchiveView::Saved => "",
        ArtistArchiveView::Sources => "?view=sources",
    };
    Ok(action_result(
        &format!("/artists/{owner}{query}"),
        "Artist profile saved",
    ))
}

#[derive(serde::Deserialize)]
struct ArtistAccountQuery {
    #[serde(default)]
    q: String,
}

#[derive(serde::Serialize)]
struct ArtistAccountMatches {
    accounts: Vec<ArtistView>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum ArtistSourceSuggestionAction {
    Activate,
    Dismiss,
    Restore,
}

#[derive(serde::Deserialize)]
struct ArtistSourceSuggestionForm {
    #[serde(default)]
    csrf: String,
    action: ArtistSourceSuggestionAction,
    suggestion_id: i64,
}

/// Activate or hide a source suggestion found in an artist description.
/// Suggestions never create jobs; activation creates the enabled watched feed.
async fn artist_source_suggestion_action(
    State(ws): State<Arc<WebState>>,
    Path(id): Path<i64>,
    auth: AdminAuth,
    Form(form): Form<ArtistSourceSuggestionForm>,
) -> WebResult<Response> {
    check_csrf(&auth, &form.csrf)?;
    let message = ws
        .app
        .db
        .call(move |conn| {
            artist_db::get(conn, id)?;
            match form.action {
                ArtistSourceSuggestionAction::Activate => {
                    artist_db::sources::activate(conn, id, form.suggestion_id)
                }
                ArtistSourceSuggestionAction::Dismiss => {
                    artist_db::sources::set_dismissed(conn, id, form.suggestion_id, true)
                }
                ArtistSourceSuggestionAction::Restore => {
                    artist_db::sources::set_dismissed(conn, id, form.suggestion_id, false)
                }
            }
        })
        .await?;
    Ok(action_result(&format!("/artists/{id}"), &message))
}

#[derive(serde::Serialize)]
struct ArtistMergeCandidateView {
    id: i64,
    name: String,
    sources: Vec<String>,
    accounts: i64,
    saved: i64,
    matching_artwork: i64,
    same_name: bool,
}

impl ArtistMergeCandidateView {
    fn from_db(candidate: artist_db::MergeCandidate) -> Self {
        Self {
            id: candidate.id,
            name: candidate.name,
            sources: candidate.sources,
            accounts: candidate.accounts,
            saved: candidate.saved,
            matching_artwork: candidate.matching_artwork,
            same_name: candidate.same_name,
        }
    }
}

#[derive(serde::Serialize)]
struct ArtistMergeView {
    candidates: Vec<ArtistMergeCandidateView>,
    remaining_accounts: i64,
}

#[derive(serde::Serialize)]
struct ArtistMergeReviewGroupView {
    keeper: ArtistMergeCandidateView,
    candidates: Vec<ArtistMergeCandidateView>,
    accounts: i64,
    hidden_by_limit: bool,
}

#[derive(serde::Serialize)]
struct ArtistMergeDismissalView {
    artist_id: i64,
    other_id: i64,
    artist_name: String,
    other_name: String,
}

#[derive(serde::Serialize)]
struct ArtistMergeReviewView {
    groups: Vec<ArtistMergeReviewGroupView>,
    dismissed: Vec<ArtistMergeDismissalView>,
}

async fn artist_merge_review(
    State(ws): State<Arc<WebState>>,
) -> WebResult<Json<ArtistMergeReviewView>> {
    let (groups, dismissed) = ws
        .app
        .db
        .call(|conn| {
            Ok((
                artist_db::merge_review::merge_suggestions(conn)?,
                artist_db::merge_review::dismissed(conn)?,
            ))
        })
        .await?;
    Ok(Json(ArtistMergeReviewView {
        groups: groups
            .into_iter()
            .map(|group| ArtistMergeReviewGroupView {
                keeper: ArtistMergeCandidateView::from_db(group.keeper),
                candidates: group
                    .candidates
                    .into_iter()
                    .map(ArtistMergeCandidateView::from_db)
                    .collect(),
                accounts: group.accounts,
                hidden_by_limit: group.hidden_by_limit,
            })
            .collect(),
        dismissed: dismissed
            .into_iter()
            .map(|pair| ArtistMergeDismissalView {
                artist_id: pair.artist_id,
                other_id: pair.other_id,
                artist_name: pair.artist_name,
                other_name: pair.other_name,
            })
            .collect(),
    }))
}

#[derive(serde::Deserialize)]
struct ArtistMergeBatchForm {
    #[serde(default)]
    csrf: String,
    artist_id: i64,
    #[serde(default)]
    artist_ids: String,
}

async fn artist_merge_batch(
    State(ws): State<Arc<WebState>>,
    auth: AdminAuth,
    Form(form): Form<ArtistMergeBatchForm>,
) -> WebResult<Response> {
    check_csrf(&auth, &form.csrf)?;
    let mut ids = Vec::new();
    for raw in form
        .artist_ids
        .split(',')
        .filter(|raw| !raw.trim().is_empty())
    {
        let id = raw
            .trim()
            .parse::<i64>()
            .ok()
            .filter(|id| *id > 0)
            .ok_or_else(|| Error::invalid("Choose valid artists to merge"))?;
        ids.push(id);
    }
    if ids.is_empty() {
        return Err(Error::invalid("Choose at least one artist to merge").into());
    }
    let keeper_id = form.artist_id;
    let outcome = ws
        .app
        .db
        .call(move |conn| artist_db::merge_review::merge_selection(conn, keeper_id, &ids))
        .await?;
    let accounts = if outcome.accounts == 1 {
        "1 account".to_string()
    } else {
        format!("{} accounts", outcome.accounts)
    };
    Ok(action_result(
        "/artists",
        &format!("Merged {accounts} into {}", outcome.name),
    ))
}

#[derive(serde::Deserialize)]
struct ArtistMergePairForm {
    #[serde(default)]
    csrf: String,
    artist_id: i64,
    other_artist_id: i64,
}

async fn artist_merge_dismiss(
    State(ws): State<Arc<WebState>>,
    auth: AdminAuth,
    Form(form): Form<ArtistMergePairForm>,
) -> WebResult<Response> {
    check_csrf(&auth, &form.csrf)?;
    let (artist_id, other_id) = (form.artist_id, form.other_artist_id);
    let message = ws
        .app
        .db
        .call(move |conn| artist_db::merge_review::dismiss(conn, artist_id, other_id))
        .await?;
    Ok(action_result("/artists", &message))
}

async fn artist_merge_restore(
    State(ws): State<Arc<WebState>>,
    auth: AdminAuth,
    Form(form): Form<ArtistMergePairForm>,
) -> WebResult<Response> {
    check_csrf(&auth, &form.csrf)?;
    let (artist_id, other_id) = (form.artist_id, form.other_artist_id);
    let message = ws
        .app
        .db
        .call(move |conn| artist_db::merge_review::restore(conn, artist_id, other_id))
        .await?;
    Ok(action_result("/artists", &message))
}

#[derive(serde::Deserialize)]
struct ArtistMergeQuery {
    #[serde(default)]
    q: String,
}

async fn artist_merge_candidates(
    State(ws): State<Arc<WebState>>,
    Path(id): Path<i64>,
    Query(query): Query<ArtistMergeQuery>,
) -> WebResult<Json<ArtistMergeView>> {
    let search = query.q.trim().to_string();
    let limit = if search.is_empty() { 12 } else { 20 };
    let view = ws
        .app
        .db
        .call(move |conn| {
            artist_db::get(conn, id)?;
            let profile = artist_db::profile::load(conn, id)?;
            let owner = artist_db::get(conn, profile.artist_id)?;
            let account_count = artist_db::accounts(conn, &owner)?.len() as i64;
            let candidates = artist_db::merge_candidates(conn, id, &search, limit)?;
            Ok(ArtistMergeView {
                candidates: candidates
                    .into_iter()
                    .map(ArtistMergeCandidateView::from_db)
                    .collect(),
                remaining_accounts: (artist_db::MAX_ACCOUNTS as i64 - account_count).max(0),
            })
        })
        .await?;
    Ok(Json(view))
}

#[derive(serde::Deserialize)]
struct ArtistMergeForm {
    #[serde(default)]
    csrf: String,
    artist_id: i64,
    #[serde(default)]
    view: ArtistArchiveView,
}

async fn artist_merge_action(
    State(ws): State<Arc<WebState>>,
    Path(id): Path<i64>,
    auth: AdminAuth,
    Form(form): Form<ArtistMergeForm>,
) -> WebResult<Response> {
    check_csrf(&auth, &form.csrf)?;
    let outcome = ws
        .app
        .db
        .call(move |conn| artist_db::merge_artist(conn, id, form.artist_id))
        .await?;
    let accounts = if outcome.accounts == 1 {
        "1 account".to_string()
    } else {
        format!("{} accounts", outcome.accounts)
    };
    let message = format!("Merged {accounts} into {}", outcome.name);
    let query = match form.view {
        ArtistArchiveView::Saved => "",
        ArtistArchiveView::Sources => "?view=sources",
    };
    Ok(action_result(
        &format!("/artists/{}{query}", outcome.artist_id),
        &message,
    ))
}

async fn artist_account_search(
    State(ws): State<Arc<WebState>>,
    Path(id): Path<i64>,
    Query(query): Query<ArtistAccountQuery>,
) -> WebResult<Json<ArtistAccountMatches>> {
    let accounts = ws
        .app
        .db
        .call(move |conn| {
            let artist = artist_db::get(conn, id)?;
            let matches = artist_db::search_accounts(conn, &artist, query.q.trim())?;
            Ok(matches.iter().map(artist_view).collect())
        })
        .await?;
    Ok(Json(ArtistAccountMatches { accounts }))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum ArtistAccountAction {
    Link,
    Unlink,
}

#[derive(serde::Deserialize)]
struct ArtistAccountForm {
    #[serde(default)]
    csrf: String,
    action: ArtistAccountAction,
    account_id: i64,
    #[serde(default)]
    view: ArtistArchiveView,
}

async fn artist_account_action(
    State(ws): State<Arc<WebState>>,
    Path(id): Path<i64>,
    auth: AdminAuth,
    Form(form): Form<ArtistAccountForm>,
) -> WebResult<Response> {
    check_csrf(&auth, &form.csrf)?;
    let message = ws
        .app
        .db
        .call(move |conn| match form.action {
            ArtistAccountAction::Link => {
                artist_db::link_account(conn, id, form.account_id)?;
                Ok("Artist account linked")
            }
            ArtistAccountAction::Unlink => {
                artist_db::unlink_account(conn, id, form.account_id)?;
                Ok("Artist account unlinked")
            }
        })
        .await?;
    let query = match form.view {
        ArtistArchiveView::Saved => "",
        ArtistArchiveView::Sources => "?view=sources",
    };
    Ok(action_result(&format!("/artists/{id}{query}"), message))
}

#[derive(serde::Deserialize)]
struct ArtistCreateForm {
    #[serde(default)]
    csrf: String,
    #[serde(default)]
    name: String,
}

/// Create a name-only manual artist from the Artists index. All watched
/// sources are added on the resulting artist page, exactly like an imported
/// account, so no source is primed as the "main" one.
async fn artist_create(
    State(ws): State<Arc<WebState>>,
    auth: AdminAuth,
    Form(form): Form<ArtistCreateForm>,
) -> WebResult<Response> {
    check_csrf(&auth, &form.csrf)?;
    let name = form.name.trim().to_string();
    let id = ws
        .app
        .db
        .call({
            let name = name.clone();
            move |conn| artist_db::create_manual(conn, &name)
        })
        .await?;
    Ok(action_result(
        &format!("/artists/{id}"),
        &format!("Artist \"{name}\" created"),
    ))
}

#[derive(serde::Deserialize)]
struct ArtistIndexQuery {
    #[serde(default)]
    q: String,
    #[serde(default)]
    platform: String,
    #[serde(default)]
    watched: String,
    cursor: Option<i64>,
    limit: Option<i64>,
}

/// The Artists hub: identified archive accounts with what each holds, plus the
/// watched feeds still waiting to be attached to an artist.
async fn artists_index(
    State(ws): State<Arc<WebState>>,
    Query(query): Query<ArtistIndexQuery>,
) -> WebResult<Json<ArtistIndexPage>> {
    let limit = query.limit.unwrap_or(24).clamp(1, 60);
    let filter = artist_db::ArtistIndexFilter {
        search: query.q.trim().to_string(),
        platform: query.platform.trim().to_string(),
        watched: query.watched.trim().to_string(),
    };
    let now = chrono::Utc::now();
    let (rows, unassigned, next_cursor, platforms) = ws
        .app
        .db
        .call(move |conn| {
            let mut rows = artist_db::index(conn, &filter, query.cursor, limit + 1)?;
            let more = rows.len() > limit as usize;
            rows.truncate(limit as usize);
            let next_cursor = more.then(|| rows.last().map(|row| row.id)).flatten();
            let mut loose = watch_db::unassigned(conn)?;
            // Watch ids are sequential, so this stays newest first whatever
            // ordering the storage layer happens to use.
            loose.sort_by_key(|watch| std::cmp::Reverse(watch.id));
            let unassigned = super::curation::watch_views(conn, loose, now)?;
            let platforms = artist_db::platforms(conn)?;
            Ok((rows, unassigned, next_cursor, platforms))
        })
        .await?;
    let artists = rows
        .into_iter()
        .map(|row| ArtistIndexView {
            id: row.id,
            name: crate::model::display_author(row.name.as_deref(), row.handle.as_deref()),
            source: row.source,
            sources: row.sources,
            source_id: row.source_id,
            url: crate::source::safe_author_url(row.url.as_deref()),
            saved: row.saved,
            source_records: row.source_records,
            watches: row.watches,
            watch_state: row.watch_state,
        })
        .collect();
    Ok(Json(ArtistIndexPage {
        artists,
        unassigned,
        next_cursor,
        platforms,
    }))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum ArtistTagsAction {
    ReplaceArtistTags,
}

#[derive(serde::Deserialize)]
struct ArtistTagsForm {
    #[serde(default)]
    csrf: String,
    action: ArtistTagsAction,
    #[serde(default)]
    tags: String,
}

/// A save explicitly replaces the shared list for all linked accounts.
async fn artist_tags_action(
    State(ws): State<Arc<WebState>>,
    Path(id): Path<i64>,
    auth: AdminAuth,
    Form(form): Form<ArtistTagsForm>,
) -> WebResult<Response> {
    check_csrf(&auth, &form.csrf)?;
    let ArtistTagsAction::ReplaceArtistTags = form.action;
    ws.app
        .db
        .call(move |conn| tag_db::replace_artist_tags_for_author(conn, id, &form.tags))
        .await?;
    Ok(action_result(
        &format!("/artists/{id}"),
        "artist tags saved",
    ))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum ArtistWatchAction {
    Add,
    Attach,
    Detach,
    PauseAll,
    ResumeAll,
}

#[derive(serde::Deserialize)]
struct ArtistWatchForm {
    #[serde(default)]
    csrf: String,
    action: ArtistWatchAction,
    #[serde(default)]
    name: String,
    #[serde(default)]
    url: String,
    #[serde(default, deserialize_with = "forms::empty_as_none")]
    initial_batch: Option<u16>,
    #[serde(default)]
    watch_id: Option<i64>,
    #[serde(default)]
    view: ArtistArchiveView,
    /// Page to return to when the action targets another account in the group.
    #[serde(default)]
    back: String,
}

/// Manage the watched feeds attached to one artist's accounts: start a new
/// feed for them, take or return an unassigned one, or pause and resume the
/// whole group's feeds.
async fn artist_watches_action(
    State(ws): State<Arc<WebState>>,
    Path(id): Path<i64>,
    auth: AdminAuth,
    Form(form): Form<ArtistWatchForm>,
) -> WebResult<Response> {
    check_csrf(&auth, &form.csrf)?;
    let back = form.back.clone();
    let message = ws
        .app
        .db
        .call(move |conn| {
            let artist = artist_db::get(conn, id)?;
            let accounts = artist_db::accounts(conn, &artist)?;
            let account_ids: Vec<i64> = accounts.iter().map(|account| account.id).collect();
            match form.action {
                ArtistWatchAction::Add => {
                    let feed = crate::source::watch::Feed::parse(&form.url)?;
                    let mut name = form.name.trim().to_string();
                    if name.is_empty() {
                        // The artist hub has no separate resolve step: a bare
                        // URL names the watch after its own display form.
                        name = crate::source::display_import_target(&feed.url).into_owned();
                        if name.chars().count() > 100 {
                            name = name.chars().take(100).collect();
                        }
                    }
                    let initial_batch = form.initial_batch.unwrap_or(10);
                    if name.is_empty()
                        || name.chars().count() > 100
                        || !(1..=watch_db::MAX_INITIAL_BATCH).contains(&initial_batch)
                    {
                        return Err(Error::invalid(format!(
                            "Enter a name of 1–100 characters and a first check limit from 1 to {}",
                            watch_db::MAX_INITIAL_BATCH
                        )));
                    }
                    let created = watch_db::create_with_author(
                        conn,
                        &name,
                        &feed.url,
                        initial_batch,
                        Some(artist.id),
                    )?;
                    Ok(if created {
                        "Watch added".to_string()
                    } else {
                        "This feed is already watched".to_string()
                    })
                }
                ArtistWatchAction::Attach => {
                    let watch_id = form
                        .watch_id
                        .ok_or_else(|| Error::invalid("Missing watch ID"))?;
                    let watch = watch_db::get(conn, watch_id)?;
                    match watch.author_id {
                        None => {
                            watch_db::set_author(conn, watch_id, Some(artist.id))?;
                            Ok("Watch attached to artist".to_string())
                        }
                        Some(current) if account_ids.contains(&current) => {
                            Ok("Watch already attached to this artist".to_string())
                        }
                        Some(_) => Err(Error::invalid(
                            "This watch already belongs to another artist",
                        )),
                    }
                }
                ArtistWatchAction::Detach => {
                    let watch_id = form
                        .watch_id
                        .ok_or_else(|| Error::invalid("Missing watch ID"))?;
                    let watch = watch_db::get(conn, watch_id)?;
                    if !watch
                        .author_id
                        .is_some_and(|author| account_ids.contains(&author))
                    {
                        return Err(Error::invalid("This watch does not belong to the artist"));
                    }
                    watch_db::set_author(conn, watch_id, None)?;
                    Ok("Watch detached from artist".to_string())
                }
                ArtistWatchAction::PauseAll | ArtistWatchAction::ResumeAll => {
                    let enabled = matches!(form.action, ArtistWatchAction::ResumeAll);
                    let changed =
                        watch_db::set_enabled_for_authors(conn, &account_ids, enabled)? as usize;
                    let verb = if enabled { "resumed" } else { "paused" };
                    // "watches" is irregular; count_label would say "watchs".
                    let noun = if changed == 1 { "watch" } else { "watches" };
                    Ok(if changed == 0 {
                        format!("No watches to {verb}")
                    } else {
                        format!("{changed} {noun} {verb}")
                    })
                }
            }
        })
        .await?;
    let query = match form.view {
        ArtistArchiveView::Saved => "",
        ArtistArchiveView::Sources => "?view=sources",
    };
    let fallback = format!("/artists/{id}{query}");
    let location = if !back.is_empty() && super::auth::local_page(&back).is_some() {
        back
    } else {
        fallback
    };
    Ok(action_result(&location, &message))
}

async fn settings_page(State(ws): State<Arc<WebState>>) -> WebResult<Json<SettingsPage>> {
    let (channels, default_channel) = queue_channels(&ws.app).await?;
    let cleanup_job = ws
        .app
        .db
        .call(|conn| job_db::latest_kind(conn, crate::jobs::KIND_STORAGE_CLEANUP))
        .await?;
    let prune_job = ws
        .app
        .db
        .call(|conn| job_db::latest_kind(conn, crate::jobs::KIND_STORAGE_PRUNE))
        .await?;
    let rejected_media_job = ws
        .app
        .db
        .call(|conn| job_db::latest_kind(conn, crate::jobs::KIND_CLEAR_REJECTED_MEDIA))
        .await?;
    let now = chrono::Utc::now();
    let scheduler = scheduler_view(&ws.app, now).await?;
    let system = super::data::SystemView {
        version: crate::VERSION,
        revision: option_env!("NUJIJUSHI_REVISION"),
        dirty: option_env!("NUJIJUSHI_DIRTY").map(|value| value == "true"),
        scheduler,
        bot_enabled: ws.app.cfg.bot_enabled,
        bot_mode: ws.app.cfg.bot_mode.as_str(),
        bot_token: ws.app.cfg.require_bot_token().is_ok(),
        guest_reputation: ws.app.cfg.guest_reputation,
        queue_alerts: ws.app.cfg.queue_alerts,
        storage_sinks: crate::storage::sinks(&ws.app)
            .iter()
            .map(|sink| sink.name())
            .collect(),
        storage_retention_days: ws.app.cfg.storage.prune_sent_after_days,
        storage_restorable_sinks: crate::storage::prune::restorable_sinks(&ws.app),
        proxy: ws.app.cfg.proxy_url.is_some(),
        base_path: ws.app.cfg.web_base_path.clone(),
        secure_cookies: ws.app.cfg.secure_cookies,
        home: ws.app.cfg.home.display().to_string(),
    };
    Ok(Json(SettingsPage {
        channels: channels.iter().map(ChannelChoice::from).collect(),
        default_channel,
        cleanup_job: cleanup_job.as_ref().map(|job| job_view(job, now)),
        prune_job: prune_job.as_ref().map(|job| job_view(job, now)),
        rejected_media_job: rejected_media_job.as_ref().map(|job| job_view(job, now)),
        system,
    }))
}

/// Read-only local storage snapshot for the settings card. The settings page
/// itself is cheap, but walking the archive is not: this is a separate GET so
/// the card can load (and refresh) on its own, one scan serves every request
/// for a short interval, and concurrent misses share that scan instead of
/// stampeding the disk. Nothing except the existing admin session is required,
/// and no request input selects a path to measure.
async fn storage_stats(
    State(ws): State<Arc<WebState>>,
) -> WebResult<Json<crate::storage::stats::StorageStats>> {
    if let Some(stats) = fresh_storage_stats(&ws).await {
        return Ok(Json(stats));
    }
    // The task owns the state, so cancelling this request (a navigation or a
    // repeated refresh) cannot leave a detached blocking walk that a retry
    // immediately duplicates: the task keeps holding the cache lock and the
    // next request waits for its result.
    let scan = tokio::spawn(scan_storage_stats(ws.clone()));
    let stats = match scan.await {
        Ok(stats) => stats,
        Err(err) => {
            tracing::warn!("storage stats task failed: {err}");
            crate::storage::stats::StorageStats::unavailable()
        }
    };
    Ok(Json(stats))
}

async fn fresh_storage_stats(ws: &WebState) -> Option<crate::storage::stats::StorageStats> {
    let cached = ws.storage_stats.lock().await;
    cached
        .as_ref()
        .filter(|entry| entry.fetched_at.elapsed() < super::STORAGE_STATS_TTL)
        .map(|entry| entry.stats.clone())
}

async fn scan_storage_stats(ws: Arc<WebState>) -> crate::storage::stats::StorageStats {
    let mut cached = ws.storage_stats.lock().await;
    if let Some(entry) = cached
        .as_ref()
        .filter(|entry| entry.fetched_at.elapsed() < super::STORAGE_STATS_TTL)
    {
        return entry.stats.clone();
    }
    let cfg = ws.app.cfg.clone();
    let stats =
        match tokio::task::spawn_blocking(move || crate::storage::stats::collect(&cfg)).await {
            Ok(stats) => stats,
            Err(err) => {
                tracing::warn!("storage stats scan failed: {err}");
                crate::storage::stats::StorageStats::unavailable()
            }
        };
    *cached = Some(super::CachedStorageStats {
        fetched_at: std::time::Instant::now(),
        stats: stats.clone(),
    });
    stats
}

#[derive(serde::Deserialize)]
struct CleanupQuery {
    older_than_days: Option<u32>,
}

async fn cleanup_preview(
    State(ws): State<Arc<WebState>>,
    Query(query): Query<CleanupQuery>,
) -> WebResult<Json<crate::storage::cleanup::Preview>> {
    let days = query
        .older_than_days
        .unwrap_or(crate::storage::cleanup::DEFAULT_AGE_DAYS);
    Ok(Json(crate::storage::cleanup::preview(&ws.app, days).await?))
}

#[derive(serde::Deserialize)]
struct CleanupForm {
    csrf: String,
    #[serde(flatten)]
    confirmation: crate::storage::cleanup::Confirmation,
}

async fn cleanup_apply(
    State(ws): State<Arc<WebState>>,
    auth: AdminAuth,
    Form(form): Form<CleanupForm>,
) -> WebResult<Response> {
    check_csrf(&auth, &form.csrf)?;
    if form.confirmation.cutoff > chrono::Utc::now()
        || form.confirmation.revision.len() != 64
        || !form
            .confirmation
            .revision
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(Error::invalid("Preview cleanup before applying it").into());
    }
    let job = crate::jobs::create_cleanup_job(&ws.app, form.confirmation).await?;
    let message = if job.is_some() {
        "Storage cleanup queued"
    } else {
        "Storage cleanup is already queued or running"
    };
    Ok(accepted("/settings", message, job.into_iter().collect()))
}

#[derive(serde::Deserialize)]
struct PruneQuery {
    older_than_days: Option<u32>,
    limit: Option<i64>,
}

async fn prune_preview(
    State(ws): State<Arc<WebState>>,
    Query(query): Query<PruneQuery>,
) -> WebResult<Json<crate::storage::prune::Preview>> {
    let days = query.older_than_days.unwrap_or_else(|| {
        let configured = ws.app.cfg.storage.prune_sent_after_days;
        if configured > 0 { configured } else { 1 }
    });
    let limit = query.limit.unwrap_or(500);
    if !(1..=5000).contains(&limit) {
        return Err(Error::invalid("Reclamation limit must be from 1 to 5000 posts").into());
    }
    Ok(Json(
        crate::storage::prune::preview_confirmed(&ws.app, days, limit).await?,
    ))
}

#[derive(serde::Deserialize)]
struct PruneForm {
    csrf: String,
    cutoff: chrono::DateTime<chrono::Utc>,
    limit: i64,
    revision: String,
}

async fn prune_apply(
    State(ws): State<Arc<WebState>>,
    auth: AdminAuth,
    Form(form): Form<PruneForm>,
) -> WebResult<Response> {
    check_csrf(&auth, &form.csrf)?;
    let confirmation = crate::storage::prune::Confirmation {
        cutoff: form.cutoff,
        limit: form.limit,
        revision: form.revision,
    };
    if confirmation.cutoff > chrono::Utc::now()
        || !(1..=5000).contains(&confirmation.limit)
        || confirmation.revision.len() != 64
        || !confirmation
            .revision
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(Error::invalid("Preview local reclamation before applying it").into());
    }
    if crate::storage::prune::restorable_sinks(&ws.app).is_empty() {
        return Err(Error::invalid(
            "Enable a restorable storage sink before reclaiming local media",
        )
        .into());
    }
    let job = crate::jobs::create_prune_job(&ws.app, confirmation).await?;
    let message = if job.is_some() {
        "Local media reclamation queued"
    } else {
        "Local media reclamation is already queued or running"
    };
    Ok(accepted("/settings", message, job.into_iter().collect()))
}

async fn rejected_media_preview(
    State(ws): State<Arc<WebState>>,
) -> WebResult<Json<crate::storage::cleanup::RejectedPreview>> {
    Ok(Json(
        crate::storage::cleanup::preview_rejected(&ws.app).await?,
    ))
}

#[derive(serde::Deserialize)]
struct RejectedMediaForm {
    csrf: String,
    revision: String,
}

async fn rejected_media_apply(
    State(ws): State<Arc<WebState>>,
    auth: AdminAuth,
    Form(form): Form<RejectedMediaForm>,
) -> WebResult<Response> {
    check_csrf(&auth, &form.csrf)?;
    if form.revision.len() != 64 || !form.revision.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(Error::invalid("Preview rejected media before clearing it").into());
    }
    let job = crate::jobs::create_clear_rejected_media_job(&ws.app, form.revision).await?;
    let message = if job.is_some() {
        "Rejected media cleanup queued"
    } else {
        "Rejected media cleanup is already queued or running"
    };
    Ok(accepted("/settings", message, job.into_iter().collect()))
}

async fn settings_save(
    State(ws): State<Arc<WebState>>,
    auth: AdminAuth,
    Form(form): Form<FormMap>,
) -> WebResult<Response> {
    check_csrf(&auth, forms::field(&form, "csrf").unwrap_or_default())?;
    let channel = forms::field(&form, "channel")
        .filter(|v| !v.is_empty())
        .map(|id| {
            id.parse::<i64>()
                .map_err(|_| Error::invalid("Choose an available channel"))
        })
        .transpose()?;
    ws.app
        .db
        .call(move |conn| {
            let tx = conn.transaction()?;
            let channel = channel.map(|id| channel_db::get(&tx, id)).transpose()?;
            crate::db::set_web_queue_default(&tx, channel.as_ref())?;
            tx.commit()?;
            Ok(())
        })
        .await?;
    Ok(action_result("/settings", "Queue preference saved"))
}

async fn queue_channels(app: &AppState) -> crate::error::Result<(Vec<Channel>, Option<i64>)> {
    app.db
        .call(|conn| {
            let channels = channel_db::list(conn)?;
            let default = crate::db::web_queue_default(conn, &channels)?;
            Ok((channels, default))
        })
        .await
}

async fn posts_bulk(
    State(ws): State<Arc<WebState>>,
    auth: AdminAuth,
    Form(form): Form<FormMap>,
) -> WebResult<Response> {
    check_csrf(&auth, forms::field(&form, "csrf").unwrap_or_default())?;
    let back = forms::field(&form, "back")
        .filter(|path| super::auth::local_page(path).is_some_and(|uri| uri.path() == "/posts"))
        .unwrap_or("/posts");
    let ids = forms::selected_ids(&form);
    if ids.is_empty() {
        return Ok(action_result(back, "no posts selected"));
    }
    let action = forms::field(&form, "action")
        .unwrap_or_default()
        .to_string();
    let channel_id = forms::field(&form, "channel").and_then(|raw| raw.parse::<i64>().ok());
    let app = &ws.app;
    let note = match action.as_str() {
        "approve" | "reject" => {
            let state = if action == "approve" {
                PostState::Approved
            } else {
                PostState::Rejected
            };
            let ids_for_db = ids.clone();
            let enabled = app.cfg.guest_reputation;
            let actor = auth.label().to_string();
            app.db
                .call(move |conn| {
                    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
                    for id in ids_for_db {
                        crate::db::reputation::review_manual(
                            &tx,
                            id,
                            state,
                            enabled,
                            true,
                            None,
                            Some(&actor),
                        )?;
                    }
                    tx.commit()?;
                    Ok(())
                })
                .await?;
            format!("{} -> {state}", count_label(ids.len(), "post"))
        }
        "nsfw_yes" | "nsfw_no" | "nsfw_auto" => {
            let value = match action.as_str() {
                "nsfw_yes" => Some(true),
                "nsfw_no" => Some(false),
                _ => None,
            };
            let ids_for_db = ids.clone();
            app.db
                .call(move |conn| {
                    crate::db::transaction(conn, |conn| {
                        for id in &ids_for_db {
                            post_db::set_nsfw_override(conn, *id, value)?;
                        }
                        Ok(())
                    })
                })
                .await?;
            format!(
                "nsfw override updated on {}",
                count_label(ids.len(), "post")
            )
        }
        "queue" => {
            let Some(channel_id) = channel_id else {
                return Ok(action_result(back, "choose a channel first"));
            };
            let channel = app
                .db
                .call(move |conn| channel_db::get(conn, channel_id))
                .await?;
            let summary = crate::queue::enqueue_many(app, &channel, &ids, 0).await;
            let mut note = format!("{} into {}", summary.describe(), channel.title);
            // name the policy reasons instead of only counting them
            let reasons = summary.skip_reasons();
            if !reasons.is_empty() {
                note.push_str(&format!(" ({})", reasons.join("; ")));
            }
            note
        }
        "delete" => {
            let ids_for_db = ids.clone();
            app.db
                .call(move |conn| {
                    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
                    for id in &ids_for_db {
                        if post_is_sending(&tx, *id)? {
                            return Err(Error::invalid(
                                "Wait for active sends before deleting these posts",
                            ));
                        }
                        post_db::delete_in(&tx, *id)?;
                    }
                    tx.commit()?;
                    Ok(())
                })
                .await?;
            format!("{} deleted", count_label(ids.len(), "post"))
        }
        other => format!("unknown action {other}"),
    };
    Ok(action_result(back, &note))
}

async fn post_page(
    State(ws): State<Arc<WebState>>,
    Path(id): Path<i64>,
    Query(query): Query<PostDetailQuery>,
) -> WebResult<Json<PostDetailPage>> {
    let app = &ws.app;
    let suggestions_enabled = app.cfg.tag_suggestions.enabled;
    let rating_enabled = app.cfg.rating_suggestions.enabled;
    let (
        post,
        tags,
        artist_tags,
        removals,
        tag_review,
        merge_undo,
        compressed,
        merge_job,
        hidden,
        gallery_version,
        (gallery_archives, archive_membership),
        outgoing,
        source_post_ids,
        approval,
        duplicates,
        rating_suggestion,
        rating_job,
    ) = app
        .db
        .call(move |conn| {
            let post = post_db::get(conn, id)?;
            let approval =
                crate::db::approval_models::score_post(conn, id)?.map(ApprovalView::from);
            let duplicate_channels = channel_db::list(conn)?;
            let mut duplicates = Vec::new();
            for group in crate::db::duplicates::for_post(conn, id)? {
                duplicates.push(PostDuplicateView {
                    post: super::curation::post_side(conn, group.post_id, &duplicate_channels)?,
                    exact: group.exact,
                    matches: group.matches,
                });
            }
            let tag_review = if suggestions_enabled {
                crate::db::tag_suggestions::review(conn, &post)?
            } else {
                None
            };
            let rating_suggestion = if rating_enabled {
                crate::db::rating_suggestions::latest(conn, &post)?
            } else {
                None
            };
            let rating_job = if rating_enabled {
                crate::db::rating_suggestions::latest_job(
                    conn,
                    id,
                    crate::jobs::KIND_RATING_SUGGESTIONS,
                )?
            } else {
                None
            };
            Ok((
                post.clone(),
                tag_db::provenance(conn, id)?,
                post.author
                    .as_ref()
                    .filter(|author| tag_db::is_taggable_artist(&author.source, &author.source_id))
                    .map(|author| tag_db::for_artist(conn, author.id))
                    .transpose()?,
                tag_db::removals(conn, id)?,
                tag_review,
                crate::db::media_merges::undo_ids(conn, id)?,
                crate::db::media_merges::compressed_positions(conn, id)?,
                crate::db::media_merges::latest_job(conn, id)?,
                crate::db::media_merges::hidden_positions(conn, id, &post.media)?,
                crate::db::media_merges::edit_version(conn, id, &post.media)?,
                crate::db::media_merges::gallery_archives(conn, id, &post.media)?,
                crate::db::media_merges::outgoing(conn, post.clone())?,
                crate::db::source_posts::for_saved_post(conn, id)?,
                approval,
                duplicates,
                rating_suggestion,
                rating_job,
            ))
        })
        .await?;
    let manual_tags = tags
        .iter()
        .filter(|tag| tag.manual)
        .map(|tag| tag.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let (channels, default_channel) = queue_channels(app).await?;
    let rules = app.db.call(|conn| tag_db::TagRules::load(conn)).await?;
    let submitter = app
        .db
        .call(move |conn| post_db::submitter(conn, id))
        .await?;

    let guest_review = app.cfg.guest_reputation
        && app
            .db
            .call(move |conn| crate::db::reputation::reviewable(conn, id))
            .await?;
    let (post_queues, deliveries) = app
        .db
        .call(move |conn| {
            Ok((
                queue_db::for_post(conn, id)?,
                queue_db::delivery_links(conn, id)?,
            ))
        })
        .await?;
    let now = chrono::Utc::now();
    let tag_review = tag_review.map(|review| super::tag_suggestions::review_view(review, now));
    let rating_job = rating_job.as_ref().map(|job| job_view(job, now));
    let mut eta_by_channel = HashMap::new();
    ws.app.resolve_artist_gallery_base().await;
    let mut captions = Vec::new();
    for channel in &channels {
        let prepared = crate::tg::publish::auto_cover_post(app, channel, outgoing.clone()).await?;
        let decision = crate::nsfw::evaluate(&prepared, channel, &rules);
        let mut preview =
            match crate::tg::publish::build_plan(app, channel, &prepared, 0, decision.clone()) {
                Ok(plan) => CaptionView {
                    channel: channel.title.clone(),
                    tg_id: channel.tg_id.clone(),
                    caption: plan.caption.text,
                    length: plan.caption.length,
                    truncated: plan.caption.truncated,
                    messages: plan.messages.len(),
                    verdict: plan.decision.reason,
                    allowed: decision.is_allowed(),
                    spoiler: decision.spoiler(),
                    eta: None,
                    eta_at: None,
                    eta_in: None,
                    tz: channel.tz.clone(),
                },
                Err(err) => CaptionView {
                    channel: channel.title.clone(),
                    tg_id: channel.tg_id.clone(),
                    caption: format!("template error: {err}"),
                    length: 0,
                    truncated: false,
                    messages: 0,
                    verdict: err.to_string(),
                    allowed: false,
                    spoiler: false,
                    eta: None,
                    eta_at: None,
                    eta_in: None,
                    tz: channel.tz.clone(),
                },
            };
        // when this post would go out, if it is queued in this channel
        if let Some(slot) = post_eta(app, &post_queues, channel).await? {
            eta_by_channel.insert(channel.id, slot);
            preview.eta = Some(crate::tg::publish::slot_label(slot, now));
            preview.eta_at = Some(slot.to_rfc3339());
            preview.eta_in = Some(crate::tg::publish::format_duration(slot - now));
        }
        captions.push(preview);
    }

    let mut queues: Vec<PostDeliveryView> = Vec::new();
    for (queue_id, channel_id, state) in &post_queues {
        let Some(channel) = channels.iter().find(|channel| channel.id == *channel_id) else {
            continue;
        };
        let slot = eta_by_channel.get(channel_id).copied();
        let url = deliveries
            .iter()
            .find(|delivery| delivery.channel_id == *channel_id)
            .map(|delivery| delivery.url.clone());
        queues.push(PostDeliveryView {
            queue_id: Some(*queue_id),
            channel_id: *channel_id,
            channel: channel.title.clone(),
            alias: channel.alias.clone(),
            state: state.as_str(),
            state_label: queue_state_label(*state),
            eta: slot.map(|slot| crate::tg::publish::slot_label(slot, now)),
            eta_at: slot.map(|slot| slot.to_rfc3339()),
            eta_in: slot.map(|slot| crate::tg::publish::format_duration(slot - now)),
            tz: channel.tz.clone(),
            url,
        });
    }
    // Sends recorded before a queue row existed (legacy audit rows) still count.
    for delivery in &deliveries {
        if queues
            .iter()
            .any(|queue| queue.channel_id == delivery.channel_id)
        {
            continue;
        }
        queues.push(PostDeliveryView {
            queue_id: None,
            channel_id: delivery.channel_id,
            channel: delivery.channel.clone(),
            alias: String::new(),
            state: "sent",
            state_label: "Sent",
            eta: None,
            eta_at: None,
            eta_in: None,
            tz: channels
                .iter()
                .find(|channel| channel.id == delivery.channel_id)
                .map(|channel| channel.tz.clone())
                .unwrap_or_default(),
            url: Some(delivery.url.clone()),
        });
    }
    queues.sort_by_key(|queue| match queue.state {
        "unknown" => 0,
        "sending" => 1,
        "held" => 2,
        "queued" => 3,
        "sent" => 4,
        "failed" => 5,
        _ => 6,
    });

    let merge_undo: std::collections::HashMap<_, _> = merge_undo.into_iter().collect();
    let photo_limit = crate::media::compress::photo_limit(app.cfg.max_upload_bytes);
    let can_merge = outgoing
        .media
        .iter()
        .filter(|item| crate::media::merge::supports(item))
        .take(2)
        .count()
        == 2;
    let has_media_tools = !post.media.is_empty();
    let local_media: Vec<_> = post
        .media
        .iter()
        .map(|item| app.blobs.path_for(&item.blob_hash, &item.ext).is_file())
        .collect();
    let remote_hashes: Vec<String> = post
        .media
        .iter()
        .zip(&local_media)
        .filter(|&(_, local)| !local)
        .map(|(item, _)| item.blob_hash.clone())
        .collect();
    // One ledger lookup for the whole post detail: the same content hash may be
    // recorded by another post too, so provenance is queried by hash only.
    let mirrored_hashes = if remote_hashes.is_empty() {
        std::collections::HashSet::new()
    } else {
        let names = sink_names(&readable_sinks(app));
        app.db
            .call(move |conn| {
                let hashes: Vec<&str> = remote_hashes.iter().map(String::as_str).collect();
                mirror_db::recorded_hashes(conn, &hashes, &names)
            })
            .await?
    };
    let media: Vec<MediaView> = post
        .media
        .iter()
        .zip(local_media)
        .enumerate()
        .map(|(position, (item, local))| {
            let editable = crate::media::merge::supports(item);
            MediaView {
                id: item.id,
                hash: item.blob_hash.clone(),
                thumb: item
                    .poster_hash
                    .clone()
                    .unwrap_or_else(|| item.blob_hash.clone()),
                ext: item.ext.clone(),
                is_video: item.is_video,
                width: item.width,
                height: item.height,
                kib: (item.bytes as f64 / 1024.0).round(),
                hidden: hidden.binary_search(&position).is_ok(),
                archive_ids: archive_membership
                    .get(position)
                    .cloned()
                    .unwrap_or_default(),
                can_select: can_merge && editable && hidden.binary_search(&position).is_err(),
                can_compress: editable,
                can_compress_video: item.is_video && local,
                compressed: compressed.contains(&position),
                over_photo_limit: editable
                    && (item.bytes > photo_limit as i64
                        || item.width.zip(item.height).is_some_and(|(w, h)| {
                            crate::media::compress::geometry_error(w, h).is_some()
                        })),
                over_upload_limit: item.bytes.max(0) as u64
                    > if item.is_video {
                        app.cfg.telegram_upload_limit()
                    } else {
                        photo_limit
                    },
                undo_id: merge_undo.get(&position).copied(),
                remote_only: !local,
                can_open_full_size: local || mirrored_hashes.contains(&item.blob_hash),
            }
        })
        .collect();
    let media_total = crate::model::format_bytes(
        post.media
            .iter()
            .map(|m| m.bytes.max(0) as u64)
            .sum::<u64>(),
    );
    let nsfw = post.is_nsfw(rules.hits_nsfw(&post.tags));
    Ok(Json(PostDetailPage {
        open_section: query.section,
        guest_review,
        approval,
        duplicates,
        source_post_ids,
        post: PostView {
            id: post.id,
            source: post.source,
            source_id: post.source_id,
            url: post.url,
            title: post.title,
            description: post
                .description
                .as_deref()
                .map(crate::text::plain_if_markup),
            artist: post.author.as_ref().map(Author::credit_label),
            artist_id: post
                .author
                .as_ref()
                .and_then(|a| a.credit.as_ref().map(|credit| credit.id)),
            artist_url: post.author.as_ref().and_then(|a| {
                a.credit
                    .as_ref()
                    .and_then(|credit| credit.url.clone())
                    .or_else(|| crate::source::safe_author_url(a.url.as_deref()))
            }),
            rating: post.rating.as_str(),
            state: post.state.as_str(),
            nsfw_override: match post.nsfw_override {
                Some(true) => "yes",
                Some(false) => "no",
                None => "auto",
            },
            nsfw,
            ai_generated: post.tags.iter().any(|tag| tag == tag_db::AI_GENERATED),
            artist_tags,
            tags,
            manual_tags,
            tag_removals: removals,
            notes: post.notes,
            imported: post
                .imported_at
                .with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string(),
            imported_at: post.imported_at.to_rfc3339(),
        },
        submitter: submitter.map(|(tg_id, label, admin)| SubmitterView {
            tg_id,
            label,
            admin,
        }),
        media_total,
        media,
        gallery_archives,
        can_merge,
        has_media_tools,
        merge_job: merge_job.as_ref().map(|job| job_view(job, now)),
        gallery_version,
        outgoing_count: outgoing.media.len(),
        deliveries,
        queues,
        tag_review,
        can_suggest_tags: suggestions_enabled && post.media.iter().any(|media| !media.is_video),
        rating_suggestion,
        rating_job,
        can_suggest_rating: rating_enabled && post.media.iter().any(|media| !media.is_video),
        embeddings_enabled: app.cfg.embeddings.enabled,
        captions,
        default_channel,
        ratings: Rating::all().iter().map(|r| r.as_str()).collect::<Vec<_>>(),
        states: PostState::all()
            .iter()
            .filter(|state| **state != PostState::New)
            .map(|s| s.as_str())
            .collect::<Vec<_>>(),
        channels: channels.iter().map(ChannelChoice::from).collect(),
    }))
}

async fn post_queue(
    State(ws): State<Arc<WebState>>,
    Path(id): Path<i64>,
    auth: AdminAuth,
    Form(form): Form<FormMap>,
) -> WebResult<Response> {
    check_csrf(&auth, forms::field(&form, "csrf").unwrap_or_default())?;
    let channel_id = forms::field(&form, "channel")
        .and_then(|raw| raw.parse().ok())
        .ok_or_else(|| Error::invalid("Choose a destination channel"))?;
    let app = &ws.app;
    let channel = app
        .db
        .call(move |conn| channel_db::get(conn, channel_id))
        .await?;
    let outcome = crate::queue::enqueue_checked(app, &channel, id, 0).await?;
    if let crate::queue::EnqueueOutcome::Skipped(reason) = &outcome {
        return Err(Error::invalid(reason.clone()).into());
    }
    Ok(action_result(
        &format!("/posts/{id}"),
        &format!("{} · {}", outcome.describe(), channel.title),
    ))
}

async fn post_update(
    State(ws): State<Arc<WebState>>,
    Path(id): Path<i64>,
    auth: AdminAuth,
    Form(form): Form<PostEdit>,
) -> WebResult<Response> {
    check_csrf(&auth, &form.csrf)?;
    let app = &ws.app;
    let enabled = app.cfg.guest_reputation;
    let actor = auth.label().to_string();
    let back = if form.tags.is_some() {
        format!("/posts/{id}?section=tags")
    } else {
        format!("/posts/{id}")
    };
    let rating = form
        .rating
        .as_deref()
        .filter(|r| !r.is_empty())
        .map(str::parse::<Rating>)
        .transpose()
        .map_err(|_| WebError(Error::invalid("bad rating")))?;
    let state = form.state.as_deref().and_then(PostState::try_parse);
    if state == Some(PostState::New) {
        return Err(Error::invalid("Choose approved, rejected, or archived").into());
    }
    if form.approval_points.is_some() && state != Some(PostState::Approved) {
        return Err(Error::invalid("choose approved to set a reward").into());
    }
    app.db
        .call(move |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if form.title.is_some() || form.description.is_some() {
                post_db::edit_text(&tx, id, form.title.as_deref(), form.description.as_deref())?;
            }
            if let Some(state) = state {
                let changed = post_db::get(&tx, id)?.state != state;
                if changed || form.approval_points.is_some() {
                    crate::db::reputation::review_manual(
                        &tx,
                        id,
                        state,
                        enabled,
                        true,
                        form.approval_points,
                        Some(&actor),
                    )?;
                }
            }
            if let Some(rating) = rating {
                post_db::set_rating(&tx, id, rating)?;
            }
            if let Some(nsfw) = form.nsfw.as_deref() {
                let value = match nsfw {
                    "yes" => Some(true),
                    "no" => Some(false),
                    _ => None,
                };
                post_db::set_nsfw_override(&tx, id, value)?;
            }
            if let Some(tags) = form.tags.as_deref() {
                let tags: Vec<String> = tags
                    .split([',', ' ', '\n'])
                    .map(|t| t.trim().trim_start_matches('#').to_string())
                    .filter(|t| !t.is_empty())
                    .collect();
                tag_db::replace_manual_in(&tx, id, &tags)?;
            }
            if let Some(notes) = form.notes.as_deref() {
                let notes = (!notes.trim().is_empty()).then_some(notes.trim());
                post_db::set_notes(&tx, id, notes)?;
            }
            tx.commit()?;
            Ok(())
        })
        .await?;
    Ok(action_result(&back, "Changes saved"))
}

fn post_is_sending(conn: &Connection, id: i64) -> crate::error::Result<bool> {
    Ok(queue_db::for_post(conn, id)?
        .iter()
        .any(|(_, _, state)| *state == QueueState::Sending))
}

async fn post_delete_page(
    State(ws): State<Arc<WebState>>,
    Path(id): Path<i64>,
) -> WebResult<Json<PostDeletePage>> {
    let (post, sending) = ws
        .app
        .db
        .call(move |conn| Ok((post_db::get(conn, id)?, post_is_sending(conn, id)?)))
        .await?;
    Ok(Json(PostDeletePage {
        id,
        title: post.title,
        imported_at: post.imported_at.to_rfc3339(),
        sending,
    }))
}

async fn post_delete(
    State(ws): State<Arc<WebState>>,
    Path(id): Path<i64>,
    auth: AdminAuth,
    Form(form): Form<PostDelete>,
) -> WebResult<Response> {
    check_csrf(&auth, &form.csrf)?;
    let deleted = ws
        .app
        .db
        .call(move |conn| {
            // Keep the delivery check and deletion atomic with lease acquisition.
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let post = post_db::get(&tx, id)?;
            if post.imported_at != form.imported_at {
                return Err(Error::invalid(
                    "This post changed. Open the confirmation again.",
                ));
            }
            if post_is_sending(&tx, id)? {
                return Ok(false);
            }
            post_db::delete_in(&tx, id)?;
            tx.commit()?;
            Ok(true)
        })
        .await?;
    if deleted {
        Ok(action_result("/posts", "Post deleted"))
    } else {
        Ok(action_result(
            &format!("/posts/{id}/delete"),
            "Wait for the current send to finish before deleting.",
        ))
    }
}

async fn post_tag_action(
    State(ws): State<Arc<WebState>>,
    Path(id): Path<i64>,
    auth: AdminAuth,
    Form(form): Form<PostTagAction>,
) -> WebResult<Response> {
    check_csrf(&auth, &form.csrf)?;
    let tag_id = || form.tag_id.ok_or_else(|| Error::invalid("Missing tag ID"));
    let message = match form.action.as_str() {
        "add" => {
            let tags = form.tags.ok_or_else(|| Error::invalid("Enter a tag"))?;
            ws.app
                .db
                .call(move |conn| tag_db::add_post_tags(conn, id, &tags))
                .await?;
            "tags added"
        }
        "replace_artist_tags" => {
            let tags = form
                .tags
                .ok_or_else(|| Error::invalid("Missing artist tags field"))?;
            ws.app
                .db
                .call(move |conn| tag_db::replace_artist_tags(conn, id, &tags))
                .await?;
            "artist tags saved"
        }
        "remove_tag" => {
            let tag_id = tag_id()?;
            ws.app
                .db
                .call(move |conn| {
                    crate::db::transaction(conn, |conn| tag_db::remove_by_id(conn, id, tag_id))
                })
                .await?;
            "post tag removed"
        }
        "remove_all" => {
            ws.app
                .db
                .call(move |conn| tag_db::clear_post_tags(conn, id))
                .await?;
            "Source and manual tags removed"
        }
        "remove" => {
            let tag_id = tag_id()?;
            let changed = ws
                .app
                .db
                .call(move |conn| tag_db::suppress_source(conn, id, tag_id))
                .await?;
            if changed {
                "source tag removed"
            } else {
                "source tag unavailable or already removed"
            }
        }
        "undo" => {
            let tag_id = tag_id()?;
            let changed = ws
                .app
                .db
                .call(move |conn| tag_db::restore_source(conn, id, tag_id))
                .await?;
            if changed {
                "source tag removal undone"
            } else {
                "no saved removal for this tag"
            }
        }
        _ => return Err(Error::invalid("unknown source tag action").into()),
    };
    Ok(action_result(&format!("/posts/{id}?section=tags"), message))
}

// ---------------------------------------------------------------- channels

async fn channels_page(State(ws): State<Arc<WebState>>) -> WebResult<Json<ChannelsPage>> {
    let app = &ws.app;
    let channels = app.db.call(|conn| channel_db::list(conn)).await?;
    let now = chrono::Utc::now();
    let mut views = Vec::new();
    for channel in &channels {
        let channel_id = channel.id;
        let since = crate::queue::scheduler::local_day_start(channel, now);
        let (queued, sent_today) = app
            .db
            .call(move |conn| {
                Ok((
                    queue_db::count_state(conn, channel_id, QueueState::Queued)?,
                    queue_db::sends_since(conn, channel_id, since)?,
                ))
            })
            .await?;
        let next_at = if queued > 0 {
            crate::queue::scheduler::upcoming_slots(channel, now, sent_today, queued, 1)
                .into_iter()
                .next()
                .map(|slot| slot.to_rfc3339())
        } else {
            None
        };
        views.push(ChannelSummary {
            id: channel.id,
            alias: channel.alias.clone(),
            discovered: channel.discovered,
            title: channel.title.clone(),
            tg_id: channel.tg_id.clone(),
            queued,
            interval: channel.interval_minutes,
            nsfw_policy: channel.nsfw_policy.as_str(),
            tag_style: channel.tag_style.as_str(),
            attribution: channel.attribution.as_str(),
            active: format!(
                "{} - {} ({})",
                channel.active_from, channel.active_to, channel.tz
            ),
            paused: channel.paused,
            enabled: channel.enabled,
            next: crate::tg::publish::next_slot_hint(channel, now, sent_today, queued),
            next_at,
            tz: channel.tz.clone(),
        });
    }
    Ok(Json(ChannelsPage {
        channels: views,
        timezones: timezones(),
        templates: app.renderer.template_names(),
    }))
}

fn channel_from_form(mut channel: Channel, form: &ChannelForm) -> Result<Channel, Error> {
    if let Some(alias) = form
        .alias
        .as_deref()
        .map(str::trim)
        .filter(|a| !a.is_empty())
    {
        channel.alias = crate::model::slugify(alias);
    } else if channel.alias.is_empty() {
        channel.alias = crate::model::slugify(&form.tg_id);
    }
    channel.title = form.title.trim().to_string();
    channel.tg_id = form.tg_id.trim().to_string();
    if channel.title.is_empty() || channel.tg_id.is_empty() {
        return Err(Error::invalid("title and channel id are required"));
    }
    if let Some(interval) = form.interval_minutes {
        channel.interval_minutes = interval.max(1);
    }
    if let Some(from) = form.active_from.as_deref().filter(|s| !s.is_empty()) {
        crate::queue::scheduler::parse_hhmm(from)?;
        channel.active_from = from.to_string();
    }
    if let Some(to) = form.active_to.as_deref().filter(|s| !s.is_empty()) {
        crate::queue::scheduler::parse_hhmm(to)?;
        channel.active_to = to.to_string();
    }
    if let Some(tz) = form.tz.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        tz.parse::<chrono_tz::Tz>()
            .map_err(|_| Error::invalid(format!("unknown timezone: {tz}")))?;
        channel.tz = tz.to_string();
    }
    if let Some(cap) = form.daily_cap {
        channel.daily_cap = cap.max(0);
    }
    if let Some(jitter) = form.jitter_secs {
        channel.jitter_secs = jitter.max(0);
    }
    if let Some(cooldown) = form.artist_cooldown {
        channel.artist_cooldown = cooldown.max(0);
    }
    if form.shuffle_queue.is_some() {
        channel.shuffle_queue = ChannelForm::flag(&form.shuffle_queue);
    }
    if form.adaptive_pacing.is_some() {
        channel.adaptive_pacing = ChannelForm::flag(&form.adaptive_pacing);
    }
    if form.balance_queue.is_some() {
        channel.balance_queue = ChannelForm::flag(&form.balance_queue);
    }
    if form.auto_cover.is_some() {
        channel.auto_cover = ChannelForm::flag(&form.auto_cover);
    }
    if let Some(policy) = form.nsfw_policy.as_deref().filter(|s| !s.is_empty()) {
        channel.nsfw_policy = policy.parse::<NsfwPolicy>()?;
    }
    if let Some(min_media) = form.min_media {
        channel.min_media = min_media.max(0);
    }
    if let Some(tags) = &form.blocked_tags {
        channel.blocked_tags = crate::model::join_csv(crate::model::split_csv(tags));
    }
    if let Some(tags) = &form.required_tags {
        channel.required_tags = crate::model::join_csv(crate::model::split_csv(tags));
    }
    if let Some(style) = form.tag_style.as_deref().filter(|s| !s.is_empty()) {
        channel.tag_style = style.parse::<TagStyle>()?;
    }
    if let Some(max_tags) = form.max_tags {
        channel.max_tags = max_tags.max(0);
    }
    if let Some(attribution) = form.attribution.as_deref().filter(|s| !s.is_empty()) {
        channel.attribution = attribution.parse::<Attribution>()?;
    }
    if let Some(name) = form.template_name.as_deref().filter(|s| !s.is_empty()) {
        channel.template_name = name.to_string();
    }
    let template = form.template.clone().unwrap_or_default();
    channel.template = (!template.trim().is_empty()).then_some(template);
    channel.silent = ChannelForm::flag(&form.silent);
    channel.protect = ChannelForm::flag(&form.protect);
    channel.include_source_tag = ChannelForm::flag(&form.include_source_tag);
    channel.enabled = ChannelForm::flag(&form.enabled);
    Ok(channel)
}

fn timezones() -> &'static [&'static str] {
    static ZONES: std::sync::LazyLock<Vec<&str>> = std::sync::LazyLock::new(|| {
        let mut zones: Vec<_> = chrono_tz::TZ_VARIANTS
            .iter()
            .map(|zone| zone.name())
            .collect();
        zones.sort_unstable();
        zones
    });
    &ZONES
}

async fn verify_destination(app: &AppState, target: &str) -> crate::error::Result<()> {
    let transport = app.transport.as_ref().ok_or_else(|| {
        Error::invalid("Configure a Telegram bot token and restart nujijushi, then try again.")
    })?;
    tokio::time::timeout(std::time::Duration::from_secs(6), async {
        let chat = transport.get_chat(target).await.map_err(|error| {
            if error.is_retryable() {
                Error::invalid("Telegram could not check this channel. Try again in a moment.")
            } else {
                Error::invalid("Telegram could not find this channel. Check its @username or numeric ID and make sure the bot has access.")
            }
        })?;
        if !chat.is_channel {
            return Err(Error::invalid("This destination is not a Telegram channel. Enter the username or ID of a broadcast channel."));
        }
        let status = transport.check_chat(&chat.id.to_string()).await.map_err(|error| {
            if error.is_retryable() {
                Error::invalid("Telegram could not check the bot’s permissions. Try again in a moment.")
            } else {
                Error::invalid("Add the bot as a channel administrator with permission to post messages, then try again.")
            }
        })?;
        if !status.is_admin || !status.can_post {
            return Err(Error::invalid("Give the bot administrator access with permission to post messages, then try again."));
        }
        Ok(())
    })
    .await
    .map_err(|_| Error::invalid("Telegram did not respond in time. Check the connection and try again."))?
}

async fn channel_create(
    State(ws): State<Arc<WebState>>,
    auth: AdminAuth,
    Form(form): Form<ChannelForm>,
) -> WebResult<Response> {
    check_csrf(&auth, &form.csrf)?;
    let channel = channel_from_form(Channel::new("", ""), &form)?;
    ws.app.renderer.validate_channel(&channel)?;
    verify_destination(&ws.app, &channel.tg_id).await?;
    let to_insert = channel;
    let id = ws
        .app
        .db
        .call(move |conn| channel_db::insert(conn, &to_insert))
        .await?;
    Ok(action_result(
        &format!("/channels/{id}/edit"),
        &format!("Channel #{id} verified and created"),
    ))
}

async fn channel_edit_page(
    State(ws): State<Arc<WebState>>,
    Path(id): Path<i64>,
) -> WebResult<Json<ChannelEditPage>> {
    let app = &ws.app;
    let channel = app.db.call(move |conn| channel_db::get(conn, id)).await?;
    // The form is also how an operator repairs a broken saved template.
    // Display render errors in its preview panel, not as a failed page load.
    let (preview, sample_error) = match crate::tg::publish::preview_channel(app, &channel, 1).await
    {
        Ok(items) => (items, None),
        Err(err @ Error::Template(_)) => (Vec::new(), Some(err.to_string())),
        Err(err) => return Err(err.into()),
    };
    let analytics = app
        .db
        .call(move |conn| {
            let now = chrono::Utc::now();
            let week = queue_db::send_stats_since(conn, id, now - chrono::Duration::days(7))?;
            let month = queue_db::send_stats_since(conn, id, now - chrono::Duration::days(30))?;
            let sends = queue_db::recent_sends_for(conn, id, 10)?
                .into_iter()
                .map(|send| {
                    let first = crate::db::reputation::parse_message_ids(
                        send.tg_message_ids.as_deref().unwrap_or_default(),
                    )
                    .first()
                    .copied();
                    let chat = send.delivery_chat_id.or_else(|| {
                        send.delivery_target
                            .as_deref()
                            .and_then(|target| target.parse().ok())
                    });
                    let username = send.delivery_username.as_deref().or_else(|| {
                        send.delivery_target
                            .as_deref()
                            .and_then(|target| target.strip_prefix('@'))
                    });
                    ChannelSendView {
                        at_iso: send.sent_at.to_rfc3339(),
                        post_id: send.post_id,
                        ok: send.ok,
                        error: send.error,
                        url: first
                            .and_then(|id| crate::db::reputation::message_link(chat, username, id)),
                    }
                })
                .collect();
            Ok(ChannelAnalytics {
                sent_7d: week.sent,
                failed_7d: week.failed,
                sent_30d: month.sent,
                failed_30d: month.failed,
                sends,
            })
        })
        .await?;
    Ok(Json(ChannelEditPage {
        channel: ChannelSettings {
            id: channel.id,
            alias: channel.alias.clone(),
            discovered: channel.discovered,
            title: channel.title.clone(),
            tg_id: channel.tg_id.clone(),
            enabled: channel.enabled,
            interval_minutes: channel.interval_minutes,
            active_from: channel.active_from,
            active_to: channel.active_to,
            tz: channel.tz,
            daily_cap: channel.daily_cap,
            jitter_secs: channel.jitter_secs,
            artist_cooldown: channel.artist_cooldown,
            shuffle_queue: channel.shuffle_queue,
            adaptive_pacing: channel.adaptive_pacing,
            balance_queue: channel.balance_queue,
            auto_cover: channel.auto_cover,
            nsfw_policy: channel.nsfw_policy.as_str(),
            min_media: channel.min_media,
            blocked_tags: channel.blocked_tags,
            required_tags: channel.required_tags,
            tag_style: channel.tag_style.as_str(),
            max_tags: channel.max_tags,
            attribution: channel.attribution.as_str(),
            parse_mode: channel.parse_mode.as_str(),
            template_name: channel.template_name.clone(),
            template: channel.template,
            silent: channel.silent,
            protect: channel.protect,
            include_source_tag: channel.include_source_tag,
            paused: channel.paused,
            failures: channel.consecutive_failures,
        },
        timezones: timezones(),
        policies: NsfwPolicy::all()
            .iter()
            .map(|p| p.as_str())
            .collect::<Vec<_>>(),
        tag_styles: TagStyle::all()
            .iter()
            .map(|p| p.as_str())
            .collect::<Vec<_>>(),
        attributions: Attribution::all()
            .iter()
            .map(|p| p.as_str())
            .collect::<Vec<_>>(),
        parse_modes: ParseMode::all()
            .iter()
            .map(|p| p.as_str())
            .collect::<Vec<_>>(),
        templates: app.renderer.template_names(),
        default_template: app
            .renderer
            .template_source(&channel.template_name)
            .unwrap_or_default(),
        sample: preview.first().map(|item| CaptionSample {
            caption: item.caption.clone(),
            reason: item.reason.clone(),
            media: item.media,
            messages: item.messages,
            spoiler: item.spoiler,
        }),
        sample_error,
        analytics,
    }))
}

async fn channel_template_preview(
    State(ws): State<Arc<WebState>>,
    Path(id): Path<i64>,
    auth: AdminAuth,
    Form(form): Form<forms::TemplatePreviewForm>,
) -> WebResult<Json<TemplatePreviewView>> {
    check_csrf(&auth, &form.csrf)?;
    let app = &ws.app;
    let channel = app.db.call(move |conn| channel_db::get(conn, id)).await?;
    let mut trial = channel;
    if let Some(name) = form
        .template_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
    {
        trial.template_name = name.to_string();
    }
    trial.template = form.template.filter(|template| !template.trim().is_empty());
    let view = match crate::tg::publish::preview_template(app, &trial).await {
        Ok(preview) => TemplatePreviewView {
            caption: preview.caption,
            length: preview.length,
            truncated: preview.truncated,
            messages: preview.messages,
            queued: preview.queued,
            reason: preview.reason,
            spoiler: preview.spoiler,
            error: None,
        },
        Err(err) => TemplatePreviewView {
            caption: String::new(),
            length: 0,
            truncated: false,
            messages: 0,
            queued: false,
            reason: None,
            spoiler: false,
            error: Some(err.to_string()),
        },
    };
    Ok(Json(view))
}

async fn channel_update(
    State(ws): State<Arc<WebState>>,
    Path(id): Path<i64>,
    auth: AdminAuth,
    Form(form): Form<ChannelForm>,
) -> WebResult<Response> {
    check_csrf(&auth, &form.csrf)?;
    let app = &ws.app;
    let existing = app.db.call(move |conn| channel_db::get(conn, id)).await?;
    let mut channel = channel_from_form(existing.clone(), &form)?;
    channel.id = id;
    app.renderer.validate_channel(&channel)?;
    if existing.tg_id != channel.tg_id {
        verify_destination(app, &channel.tg_id).await?;
    }
    let to_update = channel;
    app.db
        .call(move |conn| channel_db::update(conn, &to_update))
        .await?;
    Ok(action_result(&format!("/channels/{id}/edit"), "saved"))
}

fn queue_state_label(state: QueueState) -> &'static str {
    match state {
        QueueState::Sent => "Sent",
        QueueState::Sending => "Sending",
        QueueState::Unknown => "Delivery unconfirmed",
        QueueState::Queued => "Queued",
        QueueState::Held => "Awaiting preview",
        QueueState::Failed => "Failed",
        QueueState::Skipped => "Skipped",
    }
}

async fn channel_schedule(
    State(ws): State<Arc<WebState>>,
    Path(id): Path<i64>,
    auth: AdminAuth,
    Form(form): Form<FormMap>,
) -> WebResult<Response> {
    check_csrf(&auth, forms::field(&form, "csrf").unwrap_or_default())?;
    let paused = match forms::field(&form, "action") {
        Some("pause") => true,
        Some("resume") => false,
        _ => return Err(Error::invalid("Unknown schedule action").into()),
    };
    ws.app
        .db
        .call(move |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let channel = channel_db::get(&tx, id)?;
            if !channel.enabled {
                return Err(Error::invalid(
                    "Confirm a preview to start scheduling for this channel",
                ));
            }
            if paused {
                channel_db::set_paused(&tx, id, true)?;
            } else {
                channel_db::resume(&tx, id)?;
            }
            tx.commit()?;
            Ok(())
        })
        .await?;
    let back = format!("/channels/{id}/queue");
    Ok(action_result(
        &back,
        if paused {
            "Schedule paused"
        } else {
            "Schedule resumed"
        },
    ))
}

async fn queue_page(
    State(ws): State<Arc<WebState>>,
    Path(id): Path<i64>,
) -> WebResult<Json<QueuePage>> {
    let app = &ws.app;
    use super::queue_status::{PAGE_LIMIT, VISIBLE_STATES, snapshot};
    let (channel, activity, mut entries, mut unresolved) = app
        .db
        .call(move |conn| {
            let tx = conn.transaction()?;
            let channel = channel_db::get(&tx, id)?;
            let activity = snapshot(&tx, &channel)?;
            let entries = queue_db::entries(&tx, id, VISIBLE_STATES, PAGE_LIMIT)?;
            let unresolved: HashMap<_, _> = queue_db::unconfirmed(&tx, Some(id))?
                .into_iter()
                .map(|item| (item.id, item))
                .collect();
            tx.commit()?;
            Ok((channel, activity, entries, unresolved))
        })
        .await?;
    // nothing to load here any more: `card.nsfw` already carries the override

    // the plan the scheduler would follow: which item takes which slot. One
    // projection, so the ETA column and the preview page cannot disagree.
    let now = chrono::Utc::now();
    let stale_cutoff = now - chrono::Duration::seconds(crate::queue::lease::STALE_LEASE_SECS);
    let projection =
        crate::tg::publish::project_queue(app, &channel, entries.len().min(200)).await?;
    let planned: std::collections::HashMap<i64, chrono::DateTime<chrono::Utc>> = projection
        .iter()
        .map(|projected| (projected.queue_id, projected.slot))
        .collect();
    let projected_order: std::collections::HashMap<i64, usize> = projection
        .iter()
        .enumerate()
        .map(|(index, projected)| (projected.queue_id, index + 1))
        .collect();
    if channel.shuffle_queue || channel.balance_queue {
        // A different artist can be picked from beyond the normal first page.
        let visible: HashSet<_> = entries.iter().map(|entry| entry.item.id).collect();
        let missing: Vec<_> = projection
            .iter()
            .map(|item| item.queue_id)
            .filter(|id| !visible.contains(id))
            .collect();
        if !missing.is_empty() {
            let extra = app
                .db
                .call(move |conn| {
                    let mut items = Vec::new();
                    for queue_id in missing {
                        match queue_db::get(conn, queue_id) {
                            Ok(item)
                                if item.channel_id == id && item.state == QueueState::Queued =>
                            {
                                items.push(item);
                            }
                            Ok(_) | Err(Error::NotFound(_)) => {}
                            Err(error) => return Err(error),
                        }
                    }
                    queue_db::entries_for_items(conn, items)
                })
                .await?;
            entries.extend(extra);
        }
        entries.sort_by_key(|entry| {
            projected_order
                .get(&entry.item.id)
                .copied()
                .unwrap_or(usize::MAX)
        });
    }

    let items: Vec<QueueRow> = entries
        .iter()
        .map(|entry| {
            let post = entry.item.post_id;
            let slot = planned.get(&entry.item.id).copied();
            let stale_sending = entry.item.state == QueueState::Sending
                && entry.item.lease_at.is_none_or(|at| at < stale_cutoff);
            QueueRow {
                id: entry.item.id,
                post_id: post,
                state: entry.item.state.as_str(),
                state_label: if stale_sending {
                    "Interrupted send"
                } else {
                    queue_state_label(entry.item.state)
                },
                stale_sending,
                delivery: unresolved.remove(&entry.item.id),
                priority: entry.item.priority,
                projected: projected_order.get(&entry.item.id).copied(),
                pinned: entry.item.pinned,
                attempts: entry.item.attempts,
                error: entry.item.last_error.clone(),
                artist: entry.card.author_name.clone(),
                snippet: entry.card.snippet.clone(),
                thumb: entry.card.thumb_hash.clone(),
                media_count: entry.card.media_count,
                nsfw: entry.card.nsfw,
                added: entry
                    .item
                    .added_at
                    .with_timezone(&chrono::Local)
                    .format("%Y-%m-%d %H:%M")
                    .to_string(),
                added_at: entry.item.added_at.to_rfc3339(),
                eta: slot.map(|slot| crate::tg::publish::slot_label(slot, now)),
                eta_at: slot.map(|slot| slot.to_rfc3339()),
                eta_in: slot.map(|slot| crate::tg::publish::format_duration(slot - now)),
            }
        })
        .collect();

    let eta_hint = planned
        .is_empty()
        .then_some("no ETA: nothing is queued, or the channel is paused/outside its hours");

    Ok(Json(QueuePage {
        channel: QueueChannel {
            id: channel.id,
            title: channel.title.clone(),
            tg_id: channel.tg_id.clone(),
            tz: channel.tz.clone(),
            enabled: channel.enabled,
            paused: channel.paused,
            shuffle_queue: channel.shuffle_queue,
            adaptive_pacing: channel.adaptive_pacing,
            balance_queue: channel.balance_queue,
            auto_cover: channel.auto_cover,
        },
        activity,
        items,
        eta_hint,
    }))
}

fn guarded_queue_edit(
    conn: &mut Connection,
    id: i64,
    allowed: impl FnOnce(QueueState) -> bool,
    action: impl FnOnce(&Connection) -> crate::error::Result<()>,
) -> crate::error::Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let item = queue_db::get(&tx, id)?;
    if !allowed(item.state) {
        return Err(Error::invalid(format!(
            "This action is unavailable while the item is {}",
            item.state
        )));
    }
    action(&tx)?;
    tx.commit()?;
    Ok(())
}

async fn resolve_delivery(
    app: &AppState,
    id: i64,
    delivered: bool,
    message_ids: Option<String>,
) -> crate::error::Result<()> {
    let cutoff =
        chrono::Utc::now() - chrono::Duration::seconds(crate::queue::lease::STALE_LEASE_SECS);
    app.db
        .call(move |conn| {
            // A crashed send is still `sending` until startup; let the operator
            // resolve it here instead of requiring a restart first.
            queue_db::reconcile_stale(conn, cutoff)?;
            queue_db::resolve_unknown(conn, id, delivered, message_ids.as_deref())
        })
        .await
}

async fn queue_action(
    State(ws): State<Arc<WebState>>,
    auth: AdminAuth,
    Form(form): Form<QueueAction>,
) -> WebResult<Response> {
    check_csrf(&auth, &form.csrf)?;
    let app = &ws.app;
    let id = form.id;
    let channel_id = form.channel;
    let note = match form.action.as_str() {
        "skip" => {
            app.db
                .call(move |conn| {
                    guarded_queue_edit(
                        conn,
                        id,
                        |state| matches!(state, QueueState::Queued | QueueState::Failed),
                        |tx| queue_db::skip(tx, id).map(|_| ()),
                    )
                })
                .await?;
            "skipped".to_string()
        }
        "pin" | "unpin" => {
            let pinned = form.action == "pin";
            app.db
                .call(move |conn| queue_db::set_pinned(conn, id, pinned))
                .await?;
            (if pinned { "pinned" } else { "unpinned" }).to_string()
        }
        "reset" => {
            app.db
                .call(move |conn| {
                    guarded_queue_edit(
                        conn,
                        id,
                        |state| matches!(state, QueueState::Failed | QueueState::Skipped),
                        |tx| queue_db::requeue(tx, id).map(|_| ()),
                    )
                })
                .await?;
            "back in the queue".to_string()
        }
        "remove" => {
            app.db
                .call(move |conn| {
                    guarded_queue_edit(
                        conn,
                        id,
                        |state| {
                            matches!(
                                state,
                                QueueState::Held
                                    | QueueState::Queued
                                    | QueueState::Failed
                                    | QueueState::Skipped
                            )
                        },
                        |tx| queue_db::delete(tx, id).map(|_| ()),
                    )
                })
                .await?;
            "removed".to_string()
        }
        "delivered" => {
            // confirm an unconfirmed send: mark it sent without touching the API
            let message_ids = match form.message_id {
                Some(id) if id > 0 => Some(id.to_string()),
                Some(_) => return Err(Error::invalid("message ID must be positive").into()),
                None => None,
            };
            resolve_delivery(app, id, true, message_ids).await?;
            "marked as delivered".to_string()
        }
        "not_delivered" => {
            resolve_delivery(app, id, false, None).await?;
            "marked as not delivered, re-queued".to_string()
        }
        other => format!("unknown action {other}"),
    };
    match channel_id {
        Some(channel_id) => Ok(action_result(
            &format!("/channels/{channel_id}/queue"),
            &note,
        )),
        None => Ok(action_result("/", &note)),
    }
}

async fn preview_page(
    State(ws): State<Arc<WebState>>,
    Path(id): Path<i64>,
) -> WebResult<Json<PreviewPage>> {
    let app = &ws.app;
    let channel = app.db.call(move |conn| channel_db::get(conn, id)).await?;
    let stopped = !channel.enabled || channel.paused;
    let held = super::setup::held_preview(app, &channel).await?;
    let mut projection = channel.clone();
    projection.enabled = true;
    projection.paused = false;
    let items = crate::tg::publish::preview_channel(app, &projection, 10).await?;
    let enable_item = if app.cfg.require_bot_token().is_ok() {
        match &held {
            Some(held) if held.allowed => Some(PreviewSelection {
                queue_id: held.queue_id,
                post_id: held.post_id,
            }),
            None if stopped => items.first().map(|item| PreviewSelection {
                queue_id: item.queue_id,
                post_id: item.post_id,
            }),
            _ => None,
        }
    } else {
        None
    };
    let now = chrono::Utc::now();
    Ok(Json(PreviewPage {
        channel: ChannelTarget {
            id: channel.id,
            title: channel.title.clone(),
            tg_id: channel.tg_id,
            tz: channel.tz.clone(),
            balance_queue: channel.balance_queue,
            auto_cover: channel.auto_cover,
        },
        held,
        stopped,
        enable_item,
        items: items
            .iter()
            .enumerate()
            .map(|(index, item)| PreviewRow {
                slot: index + 1,
                queue_id: item.queue_id,
                post_id: item.post_id,
                title: item.title.clone(),
                caption: item.caption.clone(),
                media: item.media,
                thumbs: item.thumbs.clone(),
                messages: item.messages,
                spoiler: item.spoiler,
                nsfw: item.nsfw,
                reason: item.reason.clone(),
                eta: crate::tg::publish::slot_label(item.eta, now),
                eta_at: item.eta.to_rfc3339(),
                eta_in: crate::tg::publish::format_duration(item.eta - now),
            })
            .collect::<Vec<_>>(),
    }))
}

// ---------------------------------------------------------------- storage

/// Queue an upload of whatever mirrors are still pending.
///
/// Uploads take minutes, so this only writes a job row: the request returns at
/// once and the worker does the transfers.
async fn storage_drain(
    State(ws): State<Arc<WebState>>,
    auth: AdminAuth,
    Form(form): Form<FormMap>,
) -> WebResult<Response> {
    check_csrf(&auth, forms::field(&form, "csrf").unwrap_or_default())?;
    let job = crate::jobs::create_drain_job(&ws.app, 25).await?;
    let back = if forms::field(&form, "back") == Some("/settings") {
        "/settings"
    } else {
        "/"
    };
    let note = match job {
        Some(id) => format!("upload queued as job #{id} - watch the jobs panel"),
        None => "an upload is already queued".to_string(),
    };
    Ok(accepted(back, &note, job.into_iter().collect()))
}

// ---------------------------------------------------------------- publish
/// When this post would go out in `channel`, if it is queued there: the same
/// projection the queue page uses, so both pages show the same instant.
async fn post_eta(
    app: &AppState,
    queues: &[(i64, i64, QueueState)],
    channel: &Channel,
) -> crate::error::Result<Option<chrono::DateTime<chrono::Utc>>> {
    let Some((queue_id, ..)) = queues
        .iter()
        .find(|(_, channel_id, state)| *channel_id == channel.id && *state == QueueState::Queued)
    else {
        return Ok(None);
    };
    Ok(crate::tg::publish::project_queue(app, channel, 200)
        .await?
        .into_iter()
        .find(|projected| projected.queue_id == *queue_id)
        .map(|projected| projected.slot))
}

/// "Publish now": either the next queued post of a channel, or one specific
/// queue item. Deliberately bypasses the schedule (admins only — the UI is
/// token-protected); the NSFW policy and the lease still apply.
///
/// The Telegram upload happens in the job worker, not in this request: an album
/// of ten videos used to hold the POST open for minutes. A second click while
/// the first job is still pending is refused, and the lease still keeps the send
/// itself idempotent.
async fn publish_action(
    State(ws): State<Arc<WebState>>,
    auth: AdminAuth,
    Form(form): Form<FormMap>,
) -> WebResult<Response> {
    check_csrf(&auth, forms::field(&form, "csrf").unwrap_or_default())?;
    let app = &ws.app;
    let back = forms::field(&form, "back")
        .filter(|path| auth::local_page(path).is_some())
        .unwrap_or("/")
        .to_string();
    let queue_id = forms::field(&form, "queue_id").and_then(|raw| raw.parse::<i64>().ok());
    let channel_id = forms::field(&form, "channel_id").and_then(|raw| raw.parse::<i64>().ok());

    let queued = if let Some(queue_id) = queue_id {
        crate::jobs::create_publish_item_job(app, queue_id).await
    } else if let Some(channel_id) = channel_id {
        crate::jobs::create_publish_channel_job(app, channel_id).await
    } else {
        return Ok(action_result(&back, "nothing selected to publish"));
    };

    let queued = queued?;
    let note = match queued {
        Some(id) => format!("publish queued as job #{id} - the jobs panel shows it finish"),
        None => "a publish for this is already queued or running".to_string(),
    };
    Ok(accepted(&back, &note, queued.into_iter().collect()))
}

async fn flush_action(
    State(ws): State<Arc<WebState>>,
    Path(channel_id): Path<i64>,
    auth: AdminAuth,
    Form(form): Form<FormMap>,
) -> WebResult<Response> {
    check_csrf(&auth, forms::field(&form, "csrf").unwrap_or_default())?;
    ws.app
        .db
        .call(move |conn| channel_db::get(conn, channel_id))
        .await?;
    let job = crate::jobs::create_flush_channel_job(&ws.app, channel_id).await?;
    let note = match job {
        Some(id) => format!("Queue flush scheduled as job #{id}"),
        None => "A queue flush is already queued or running".to_string(),
    };
    Ok(accepted(
        &format!("/channels/{channel_id}/queue"),
        &note,
        job.into_iter().collect(),
    ))
}

/// Is the scheduler alive? Read by the dashboard banner and `/api/status`, so a
/// queue that is not moving can be explained instead of guessed at.
#[derive(serde::Serialize)]
pub(super) struct SchedulerView {
    last_tick: Option<String>,
    age_secs: Option<i64>,
    age: String,
    stale: bool,
}

async fn scheduler_view(
    app: &AppState,
    now: chrono::DateTime<chrono::Utc>,
) -> crate::error::Result<SchedulerView> {
    use crate::queue::scheduler::{STALE_SECS, TICK_KEY, tick_age};

    let last_tick = app
        .db
        .call(|conn| crate::db::setting(conn, TICK_KEY))
        .await?;
    let age = tick_age(last_tick.as_deref(), now);
    Ok(SchedulerView {
        last_tick,
        age_secs: age,
        age: age
            .map(|secs| crate::tg::publish::format_duration(chrono::Duration::seconds(secs)))
            .unwrap_or_else(|| "never".to_string()),
        stale: age.is_none_or(|secs| secs > STALE_SECS),
    })
}

// ---------------------------------------------------------------- jobs

#[derive(serde::Deserialize)]
struct StorageJobConfirmation {
    cutoff: chrono::DateTime<chrono::Utc>,
    #[serde(default)]
    limit: Option<i64>,
}

pub(super) fn job_views(
    conn: &Connection,
    jobs: &[job_db::Job],
    now: chrono::DateTime<chrono::Utc>,
) -> crate::error::Result<Vec<JobView>> {
    let mut related = job_db::related(conn, jobs)?;
    Ok(jobs
        .iter()
        .map(|job| {
            let mut view = job_view(job, now);
            view.related = related.remove(&job.id);
            view
        })
        .collect())
}

/// Job representation shared by initial admin reads and live status.
pub fn job_view(job: &job_db::Job, now: chrono::DateTime<chrono::Utc>) -> JobView {
    let percent = if job.total > 0 {
        (job.progress * 100 / job.total).clamp(0, 100)
    } else if job.state == "done" {
        100
    } else {
        0
    };
    let age = now - job.updated_at;
    let end = job
        .finished_at
        .or_else(|| (job.state == "running").then_some(now));
    JobView {
        id: job.id,
        kind: job.kind.clone(),
        kind_label: kind_label(&job.kind).into(),
        watch_id: (job.kind == crate::jobs::KIND_WATCH_CHECK)
            .then(|| job.payload.as_deref()?.parse::<i64>().ok())
            .flatten(),
        related: None,
        payload: if crate::jobs::is_gallery_edit(&job.kind) {
            job.post_id.map(|id| format!("post #{id}"))
        } else if job.kind == crate::jobs::KIND_IMPORT {
            job.payload
                .as_deref()
                .map(|target| crate::source::display_import_target(target).into_owned())
        } else if job.kind == crate::jobs::KIND_IMPORT_QUEUE {
            job.payload
                .as_deref()
                .and_then(|raw| serde_json::from_str::<crate::jobs::ImportQueuePayload>(raw).ok())
                .map(|payload| {
                    format!(
                        "{} → channel #{}",
                        crate::source::display_import_target(&payload.target),
                        payload.channel_id
                    )
                })
        } else if matches!(
            job.kind.as_str(),
            crate::jobs::KIND_STORAGE_CLEANUP | crate::jobs::KIND_STORAGE_PRUNE
        ) {
            job.payload
                .as_deref()
                .and_then(|raw| serde_json::from_str::<StorageJobConfirmation>(raw).ok())
                .map(|confirmation| {
                    let base = format!("sent before {}", confirmation.cutoff.date_naive());
                    confirmation
                        .limit
                        .map(|limit| format!("{base} · up to {limit} post(s)"))
                        .unwrap_or(base)
                })
        } else if job.kind == crate::jobs::KIND_CLEAR_REJECTED_MEDIA {
            Some("confirmed rejected galleries".into())
        } else {
            job.payload.clone()
        },
        state: job.state.clone(),
        progress: job.progress,
        total: job.total,
        percent,
        // a bar only means something when one job really processes many posts
        // (an artist page or a folder): `1/1` for a single-target job was noise
        track: job.total > 1,
        message: job.message.clone(),
        post_id: job.post_id,
        source_post_id: job.source_post_id,
        active: job.is_active(),
        retryable: matches!(
            job.kind.as_str(),
            crate::jobs::KIND_IMPORT | crate::jobs::KIND_IMPORT_QUEUE
        ) && job.state == "failed",
        age_secs: age.num_seconds().max(0),
        age: crate::tg::publish::format_duration(age),
        created: job
            .created_at
            .with_timezone(&chrono::Local)
            .format("%Y-%m-%d %H:%M:%S")
            .to_string(),
        created_at: job.created_at.to_rfc3339(),
        started_at: crate::db::fmt_ts_opt(job.started_at),
        finished_at: crate::db::fmt_ts_opt(job.finished_at),
        elapsed_secs: job
            .started_at
            .zip(end)
            .map(|(start, end)| (end - start).num_seconds().max(0)),
    }
}

fn count_label(count: usize, one: &str) -> String {
    format!("{count} {one}{}", if count == 1 { "" } else { "s" })
}

/// What a job kind means to a person reading the page.
const JOB_KINDS: &[JobKindView] = &{
    use crate::jobs::*;

    const fn kind(
        kind: &'static str,
        label: &'static str,
        description: &'static str,
        target: &'static str,
    ) -> JobKindView {
        JobKindView {
            kind,
            label,
            description,
            target,
        }
    }

    [
        kind(
            KIND_IMPORT,
            "import",
            "Archives artwork without queueing it for publishing.",
            "Source URL or server folder",
        ),
        kind(
            KIND_IMPORT_QUEUE,
            "import + queue",
            "Archives artwork and queues eligible posts for publishing.",
            "Source URL or server folder, channel and queue priority",
        ),
        kind(
            KIND_WATCH_CHECK,
            "watch check",
            "Checks a watched source for new artwork and tries pending imports.",
            "Watched source",
        ),
        kind(
            KIND_MERGE_MEDIA,
            "merge images",
            "Combines selected still images side by side for publishing and keeps the originals for undo.",
            "Post and selected images",
        ),
        kind(
            KIND_COMPRESS_MEDIA,
            "compress image",
            "Creates JPEG publishing copies and keeps the originals for undo.",
            "Post, one or all still images, and compression settings",
        ),
        kind(
            KIND_COMPRESS_VIDEO,
            "compress video",
            "Creates an MP4 that fits the Telegram upload limit and keeps the original for undo.",
            "Post and selected video",
        ),
        kind(
            KIND_TAG_SUGGESTIONS,
            "suggest tags",
            "Analyzes artwork and saves suggested tags for review.",
            "Post",
        ),
        kind(
            KIND_RATING_SUGGESTIONS,
            "suggest rating",
            "Analyzes artwork with the local rating detector and saves a suggested rating for review.",
            "Post",
        ),
        kind(
            KIND_PUBLISH_CHANNEL,
            "publish next",
            "Sends the next eligible queued post to Telegram without waiting for the schedule.",
            "Channel",
        ),
        kind(
            KIND_PUBLISH_ITEM,
            "publish item",
            "Sends one specific queued post to Telegram without waiting for the schedule.",
            "Queue item",
        ),
        kind(
            KIND_FLUSH_CHANNEL,
            "flush queue",
            "Sends the channel’s current queue in order and stops on a send failure.",
            "Channel",
        ),
        kind(
            KIND_STORAGE_DRAIN,
            "storage upload",
            "Uploads pending mirror copies to the configured storage sinks.",
            "Pending mirrors and batch limit",
        ),
        kind(
            KIND_STORAGE_CLEANUP,
            "storage cleanup",
            "Removes outdated undo files and unsaved tag suggestions for eligible sent posts without changing the active gallery.",
            "Confirmed cleanup preview and send-date cutoff",
        ),
        kind(
            KIND_STORAGE_PRUNE,
            "reclaim mirrored media",
            "Removes local copies of sent media that have been verified in restorable mirrors.",
            "Confirmed reclamation preview, send-date cutoff and post limit",
        ),
        kind(
            KIND_CLEAR_REJECTED_MEDIA,
            "clear rejected media",
            "Removes media from rejected posts without deleting their records or external copies.",
            "Confirmed rejected media preview",
        ),
    ]
};

fn kind_label(kind: &str) -> &str {
    JOB_KINDS
        .iter()
        .find(|entry| entry.kind == kind)
        .map_or(kind, |entry| entry.label)
}

async fn jobs_page(
    State(ws): State<Arc<WebState>>,
    Query(query): Query<JobPageQuery>,
) -> WebResult<Json<JobsPage>> {
    let app = &ws.app;
    let now = chrono::Utc::now();
    let limit = job_page_limit(query.limit, 50);
    let before = query.before.filter(|id| *id > 0);
    let kind = query.kind.filter(|value| !value.trim().is_empty());
    let state = query.state.filter(|value| !value.trim().is_empty());
    let (jobs, next_cursor) = app
        .db
        .call(move |conn| {
            let jobs = job_db::list_before_filtered(
                conn,
                kind.as_deref(),
                state.as_deref(),
                limit,
                before,
            )?;
            Ok((job_views(conn, &jobs, now)?, next_job_cursor(&jobs, limit)))
        })
        .await?;
    let waiting = app
        .db
        .call(|conn| job_db::count_pending(conn, crate::jobs::KIND_IMPORT))
        .await?;
    Ok(Json(JobsPage {
        jobs,
        parallel: app.cfg.max_concurrent_imports,
        waiting,
        next_cursor,
        kinds: JOB_KINDS,
        states: vec!["pending", "running", "failed", "done"],
    }))
}

#[derive(serde::Deserialize)]
struct JobProbeQuery {
    after: Option<i64>,
    kind: Option<String>,
    state: Option<String>,
}

async fn jobs_new(
    State(ws): State<Arc<WebState>>,
    Query(query): Query<JobProbeQuery>,
) -> WebResult<Json<serde_json::Value>> {
    let after = query.after.unwrap_or(0).max(0);
    let kind = query.kind.filter(|value| !value.trim().is_empty());
    let state = query.state.filter(|value| !value.trim().is_empty());
    let count = ws
        .app
        .db
        .call(move |conn| job_db::count_after(conn, after, kind.as_deref(), state.as_deref()))
        .await?;
    Ok(Json(serde_json::json!({ "count": count })))
}

fn job_page_limit(requested: Option<i64>, default: i64) -> i64 {
    requested.unwrap_or(default).clamp(1, 100)
}

fn next_job_cursor(jobs: &[job_db::Job], limit: i64) -> Option<i64> {
    if jobs.len() as i64 == limit {
        jobs.last().map(|job| job.id)
    } else {
        None
    }
}

/// Re-run a failed import as a new job row, so the history keeps both attempts.
async fn jobs_retry(
    State(ws): State<Arc<WebState>>,
    auth: AdminAuth,
    Form(form): Form<FormMap>,
) -> WebResult<Response> {
    check_csrf(&auth, forms::field(&form, "csrf").unwrap_or_default())?;
    let back = if forms::field(&form, "back") == Some("/import") {
        "/import"
    } else {
        "/jobs"
    };
    let app = &ws.app;
    let Some(id) = forms::field(&form, "id").and_then(|raw| raw.parse::<i64>().ok()) else {
        return Ok(action_result(back, "no job selected"));
    };
    let job = app
        .db
        .call(move |conn| job_db::get(conn, id))
        .await?
        .ok_or_else(|| Error::NotFound(format!("job {id}")))?;
    if !matches!(
        job.kind.as_str(),
        crate::jobs::KIND_IMPORT | crate::jobs::KIND_IMPORT_QUEUE
    ) {
        return Ok(action_result(
            back,
            "only imports can be retried - publishing has its own button",
        ));
    }
    // only a settled failure may be retried: a pending or running import would
    // otherwise be started twice for the same target
    if job.state != "failed" {
        return Ok(action_result(back, "only failed jobs can be retried"));
    }
    let job = if job.kind == crate::jobs::KIND_IMPORT_QUEUE {
        let payload: crate::jobs::ImportQueuePayload =
            serde_json::from_str(job.payload.as_deref().unwrap_or_default())
                .map_err(|err| Error::invalid(format!("that job has no retry target: {err}")))?;
        crate::jobs::create_import_queue_job(
            app,
            &payload.target,
            payload.channel_id,
            payload.priority,
            false,
        )
        .await?
    } else {
        let target = job.payload.clone().unwrap_or_default();
        if target.trim().is_empty() {
            return Ok(action_result(back, "that job has no target to retry"));
        }
        crate::jobs::create_import_job_unique(app, &target).await?
    };
    let note = match job {
        Some(new_id) => format!("job #{id} re-queued as #{new_id}"),
        None => format!("job #{id} is already queued or running"),
    };
    Ok(accepted(back, &note, job.into_iter().collect()))
}

// ---------------------------------------------------------------- status API

/// Machine-readable state for existing status API consumers.
#[derive(serde::Deserialize)]
struct StatusQuery {
    tag_post: Option<i64>,
    merge_post: Option<i64>,
}

async fn api_status(
    State(ws): State<Arc<WebState>>,
    Query(query): Query<StatusQuery>,
) -> WebResult<Response> {
    let mut payload = status_payload(&ws.app).await?;
    if let Some(post_id) = query.tag_post
        && ws.app.cfg.tag_suggestions.enabled
    {
        let job = ws
            .app
            .db
            .call(move |conn| crate::db::tag_suggestions::latest_job(conn, post_id))
            .await?;
        payload["tag_suggestion_job"] =
            json!(job.as_ref().map(|job| job_view(job, chrono::Utc::now())));
    }
    if let Some(post_id) = query.merge_post {
        let job = ws
            .app
            .db
            .call(move |conn| crate::db::media_merges::latest_job(conn, post_id))
            .await?;
        payload["media_merge_job"] =
            json!(job.as_ref().map(|job| job_view(job, chrono::Utc::now())));
    }
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(payload)).into_response())
}

/// The `/api/status` document: recent jobs plus per-channel queue depth and
/// whether a publish is in flight. Cheap queries only: the last 25 jobs, the
/// channel list, and one grouped count per channel.
pub async fn status_payload(app: &AppState) -> crate::error::Result<Value> {
    let now = chrono::Utc::now();
    let jobs = app.db.call(|conn| job_db::list(conn, 25)).await?;
    let (watch_jobs, duplicate_indexing) = app
        .db
        .call(|conn| {
            let watch_jobs = crate::db::watches::list(conn)?
                .into_iter()
                .filter_map(|watch| watch.last_job_id)
                .map(|id| job_db::get(conn, id))
                .collect::<crate::error::Result<Vec<_>>>()?;
            Ok((watch_jobs, crate::db::duplicates::has_pending(conn)?))
        })
        .await?;
    let channels = app.db.call(|conn| channel_db::list(conn)).await?;

    let mut channel_views = Vec::with_capacity(channels.len());
    for channel in &channels {
        let channel_id = channel.id;
        let counts = app
            .db
            .call(move |conn| queue_db::counts(conn, channel_id))
            .await?;
        let count = |state: &str| {
            counts
                .iter()
                .filter(|(name, _)| name == state)
                .map(|(_, n)| *n)
                .sum::<i64>()
        };
        let queued = count(QueueState::Queued.as_str());
        let since = crate::queue::scheduler::local_day_start(channel, now);
        let sent_today = app
            .db
            .call(move |conn| queue_db::sends_since(conn, channel_id, since))
            .await?;
        let payload = channel_id.to_string();
        let queued_publish = jobs.iter().any(|job| {
            matches!(
                job.kind.as_str(),
                crate::jobs::KIND_PUBLISH_CHANNEL | crate::jobs::KIND_FLUSH_CHANNEL
            ) && job.is_active()
                && job.payload.as_deref() == Some(payload.as_str())
        });
        channel_views.push(json!({
            "id": channel_id,
            "alias": channel.alias.clone(),
            "title": channel.title.clone(),
            "queued": queued,
            "in_flight": count(QueueState::Sending.as_str()),
            "publishing": queued_publish || count(QueueState::Sending.as_str()) > 0,
            "paused": channel.paused,
            "enabled": channel.enabled,
            "next_due": channel.next_due_at.map(|due| due.to_rfc3339()),
            "next": crate::tg::publish::next_slot_hint(channel, now, sent_today, queued),
        }));
    }

    Ok(json!({
        "now": now.to_rfc3339(),
        "jobs": jobs.iter().map(|job| job_view(job, now)).collect::<Vec<_>>(),
        "watch_jobs": watch_jobs.iter().flatten().map(|job| job_view(job, now)).collect::<Vec<_>>(),
        "duplicate_indexing": duplicate_indexing,
        "channels": channel_views,
        "scheduler": scheduler_view(app, now).await?,
    }))
}

// ---------------------------------------------------------------- import

#[derive(serde::Deserialize)]
struct SourcePageQuery {
    before: Option<i64>,
    limit: Option<i64>,
}

#[derive(serde::Serialize)]
struct SourcePostsPage {
    sources: Vec<crate::db::source_posts::SourceCard>,
    next_cursor: Option<i64>,
}

async fn source_posts_page(
    State(ws): State<Arc<WebState>>,
    Query(query): Query<SourcePageQuery>,
) -> WebResult<Json<SourcePostsPage>> {
    let limit = job_page_limit(query.limit, 25);
    let mut sources = ws
        .app
        .db
        .call(move |conn| crate::db::source_posts::list(conn, query.before, limit + 1))
        .await?;
    let more = sources.len() > limit as usize;
    sources.truncate(limit as usize);
    let next_cursor = if more {
        sources.last().map(|row| row.id())
    } else {
        None
    };
    Ok(Json(SourcePostsPage {
        sources,
        next_cursor,
    }))
}

async fn source_post_details(
    State(ws): State<Arc<WebState>>,
    Path(id): Path<i64>,
) -> WebResult<Json<crate::db::source_posts::SourceDetails>> {
    let source = ws
        .app
        .db
        .call(move |conn| crate::db::source_posts::details(conn, id))
        .await?
        .ok_or_else(|| Error::NotFound(format!("source post {id}")))?;
    Ok(Json(source))
}

async fn import_page(
    State(ws): State<Arc<WebState>>,
    Query(query): Query<JobPageQuery>,
) -> WebResult<Json<ImportPage>> {
    let app = &ws.app;
    let now = chrono::Utc::now();
    let limit = job_page_limit(query.limit, 15);
    let before = query.before.filter(|id| *id > 0);
    let (jobs, next_cursor) = app
        .db
        .call(move |conn| {
            let jobs = job_db::list_before_kinds(
                conn,
                &[crate::jobs::KIND_IMPORT, crate::jobs::KIND_IMPORT_QUEUE],
                limit,
                before,
            )?;
            Ok((job_views(conn, &jobs, now)?, next_job_cursor(&jobs, limit)))
        })
        .await?;
    let waiting = app
        .db
        .call(|conn| {
            Ok(job_db::count_pending(conn, crate::jobs::KIND_IMPORT)?
                + job_db::count_pending(conn, crate::jobs::KIND_IMPORT_QUEUE)?)
        })
        .await?;
    let channels = app.db.call(|conn| channel_db::list(conn)).await?;
    Ok(Json(ImportPage {
        jobs,
        parallel: app.cfg.max_concurrent_imports,
        waiting,
        cookies: app.cfg.cookies_dir().display().to_string(),
        channels: channels.iter().map(ChannelChoice::from).collect(),
        create_saved_post: app.cfg.create_saved_post,
        next_cursor,
    }))
}

async fn import_submit(
    State(ws): State<Arc<WebState>>,
    auth: AdminAuth,
    Form(form): Form<ImportForm>,
) -> WebResult<Response> {
    check_csrf(&auth, &form.csrf)?;
    let targets = form.target_list();
    if targets.is_empty() {
        return Ok(action_result("/import", "no targets given"));
    }
    let app = &ws.app;
    let (jobs, destination) = if let Some(channel_id) = form.channel {
        crate::jobs::require_saved_imports(app)?;
        let channel = app
            .db
            .call(move |conn| channel_db::get(conn, channel_id))
            .await?;
        let priority = form.priority.unwrap_or(0);
        let mut jobs = Vec::new();
        for target in &targets {
            if let Some(id) = crate::jobs::create_import_queue_job(
                app,
                target,
                channel_id,
                priority,
                form.reuse_active,
            )
            .await?
            {
                jobs.push(id);
            }
        }
        (jobs, Some(channel.title))
    } else if form.reuse_active {
        (
            crate::jobs::create_import_jobs_reusing_active(app, targets).await?,
            None,
        )
    } else {
        let mut jobs = Vec::new();
        for target in &targets {
            jobs.push(crate::jobs::create_job(app, target).await?);
        }
        (jobs, None)
    };
    let count = count_label(jobs.len(), "import job");
    let mut note = if app.cfg.create_saved_post {
        format!("{count} queued. Open the results to review and queue artwork.")
    } else {
        format!("{count} queued. Sources will be archived without creating saved posts.")
    };
    if let Some(destination) = destination {
        note = format!(
            "{} queued for {}. Imported posts will be added to that channel when each import finishes.",
            count, destination
        );
    }
    Ok(accepted("/import", &note, jobs))
}

// ---------------------------------------------------------------- users

async fn users_page(State(ws): State<Arc<WebState>>) -> WebResult<Json<UsersPage>> {
    let app = &ws.app;
    let users = app
        .db
        .call(|conn| crate::db::users::list(conn, 200))
        .await?;
    let mut views = Vec::new();
    for user in &users {
        let tg_id = user.tg_id;
        let (archived, pushed, sent) = app
            .db
            .call(move |conn| {
                let archived = post_db::count_submitted(conn, tg_id)?;
                let (pushed, sent) = crate::db::queue::counts_submitted(conn, tg_id)?;
                Ok((archived, pushed, sent))
            })
            .await?;
        let config_admin = app.cfg.access.is_admin(user.tg_id);
        // config wins at runtime, so show the role the bot will actually use
        // (the same helper the CLI and the bot's /users use)
        let role = crate::bot::access::display_role(config_admin, &user.role);
        let usage = app
            .db
            .call(move |conn| {
                Ok((
                    crate::db::usage::count(conn, tg_id, "import")?,
                    crate::db::usage::count(conn, tg_id, "queue")?,
                ))
            })
            .await?;
        views.push(UserView {
            tg_id: user.tg_id,
            label: user.label(),
            role: role.to_string(),
            db_role: user.role.clone(),
            archived,
            pushed,
            sent,
            config_admin,
            last_seen: user
                .last_seen_at
                .as_deref()
                .and_then(crate::db::parse_ts)
                .map(|ts| {
                    ts.with_timezone(&chrono::Local)
                        .format("%Y-%m-%d %H:%M")
                        .to_string()
                })
                .unwrap_or_default(),
            last_seen_at: user
                .last_seen_at
                .as_deref()
                .and_then(crate::db::parse_ts)
                .map(|ts| ts.to_rfc3339()),
            import_used: usage.0,
            queue_used: usage.1,
            import_limit: app.cfg.access.import_quota_per_day,
            queue_limit: app.cfg.access.queue_quota_per_day,
            quota_exempt: config_admin || role == "admin",
        });
    }
    Ok(Json(UsersPage { users: views }))
}

async fn users_action(
    State(ws): State<Arc<WebState>>,
    auth: AdminAuth,
    Form(form): Form<FormMap>,
) -> WebResult<Response> {
    check_csrf(&auth, forms::field(&form, "csrf").unwrap_or_default())?;
    let Some(tg_id) = forms::field(&form, "tg_id").and_then(|raw| raw.parse::<i64>().ok()) else {
        return Ok(action_result("/users", "missing user id"));
    };
    let role = forms::field(&form, "role").unwrap_or("guest").to_string();
    if !matches!(role.as_str(), "admin" | "guest" | "banned") {
        return Ok(action_result("/users", "unknown role"));
    }
    if role != "admin" && ws.app.cfg.access.is_admin(tg_id) {
        return Ok(action_result(
            "/users",
            "that id is an admin in config.toml - edit the config to demote them",
        ));
    }
    let role_for_db = role.clone();
    ws.app
        .db
        .call(move |conn| crate::db::users::set_role(conn, tg_id, &role_for_db))
        .await?;
    let app = ws.app.clone();
    tokio::spawn(async move { crate::bot::menus::sync_stored_user(&app, tg_id).await });
    Ok(action_result("/users", &format!("{tg_id} -> {role}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn artist_query() -> ArtistPageQuery {
        ArtistPageQuery {
            view: ArtistArchiveView::Saved,
            cursor: None,
            limit: None,
            search: None,
            tag: None,
            state: None,
            source: None,
            nsfw: None,
            ai: None,
            sent: None,
        }
    }

    #[test]
    fn the_artist_saved_filter_defaults_to_the_whole_archive() {
        let filter = artist_saved_filter(&artist_query(), 25);
        assert_eq!(filter.state, None);
        assert_eq!(filter.sent, post_db::SentFilter::Any);
        assert!(
            !filter.without_rejected,
            "the archive keeps rejected and archived posts visible"
        );
        assert!(filter.tags.is_empty());
        assert!(filter.search.is_none());
        assert!(filter.source.is_none());
        assert_eq!(filter.limit, 25);
    }

    #[test]
    fn the_artist_saved_filter_maps_the_query_values() {
        let mut query = artist_query();
        query.search = Some(" cat ".into());
        query.tag = Some("Night Sky, sea, Night Sky".into());
        query.state = Some("rejected".into());
        query.source = Some("pixiv".into());
        query.nsfw = Some("yes".into());
        query.ai = Some("no".into());
        query.sent = Some("not_queued".into());
        let filter = artist_saved_filter(&query, 3);
        assert_eq!(
            filter.search.as_deref().map(str::trim),
            Some("cat"),
            "the search text reaches the SQL clause"
        );
        assert_eq!(filter.tags, vec!["Night Sky", "sea"]);
        assert_eq!(filter.state, Some(PostState::Rejected));
        assert_eq!(filter.source.as_deref(), Some("pixiv"));
        assert_eq!(filter.nsfw, Some(true));
        assert_eq!(filter.ai_generated, Some(false));
        assert_eq!(filter.sent, post_db::SentFilter::NotQueued);
        assert_eq!(filter.limit, 3);
    }

    #[test]
    fn the_artist_saved_filter_ignores_empty_or_unknown_values() {
        let mut query = artist_query();
        query.search = Some("   ".into());
        query.tag = Some(" , ".into());
        query.state = Some("all".into());
        query.source = Some(String::new());
        query.nsfw = Some("true".into());
        query.ai = Some("banana".into());
        query.sent = Some("junk".into());
        let filter = artist_saved_filter(&query, 1);
        assert_eq!(filter.search, None);
        assert!(filter.tags.is_empty());
        assert_eq!(filter.state, None);
        assert_eq!(filter.source, None);
        assert_eq!(filter.nsfw, None);
        assert_eq!(filter.ai_generated, None);
        assert_eq!(filter.sent, post_db::SentFilter::Any);
    }
}
