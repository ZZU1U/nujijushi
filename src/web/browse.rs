//! The in-app catalogue of what the managed channels already published.
//!
//! Both endpoints require a signed-in app session: guests browse the channels
//! this bot manages, while the archive itself stays behind the admin API. A
//! catalogue page mints one short-lived signed link per full-size item; serving
//! it re-checks the delivery, archive state and the viewer's NSFW scope.

use std::collections::HashMap;
use std::sync::Arc;

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::io::ReaderStream;

use super::{WebState, admin, app_auth, auth};
use crate::bot::access::{Access, Role};
use crate::db::browse;
use crate::db::tags;
pub(super) use crate::source::safe_author_url;

const PAGE_SIZE: usize = 24;
const MAX_SELECTED_TAGS: usize = 8;
const MAX_SEARCH_CHARS: usize = 200;
/// A private-channel membership check must never stall a catalogue page.
const PRIVATE_MEMBERSHIP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

#[derive(Default, Deserialize)]
pub(super) struct BrowseQuery {
    channel: Option<i64>,
    artist: Option<i64>,
    q: Option<String>,
    tags: Option<String>,
    /// Guest preference; applied in SQL so pages and tag counts stay aligned.
    #[serde(default)]
    hide_ai: Option<bool>,
    #[serde(default)]
    since: Option<NaiveDate>,
    #[serde(default)]
    until: Option<NaiveDate>,
    cursor: Option<String>,
}

#[derive(Serialize)]
struct ChannelView {
    id: i64,
    alias: String,
    title: String,
    indexed: i64,
}

#[derive(Serialize)]
struct ChannelsView {
    channels: Vec<ChannelView>,
    /// True when sensitive posts are hidden for this viewer.
    sfw_only: bool,
    /// Short-lived; append as `?t=` to `/thumb/{hash}` URLs.
    thumb_ticket: String,
}

#[derive(Serialize)]
struct PostView {
    message_id: i32,
    title: Option<String>,
    artist: Option<String>,
    /// The archive's author page, only when it is a plain http(s) URL.
    artist_url: Option<String>,
    tags: Vec<String>,
    /// The post's effective tags include the AI-generated marker.
    ai_generated: bool,
    /// The post carries sensitive content; clients keep it behind a
    /// consent cover until the viewer asks for it.
    nsfw: bool,
    posted_at: DateTime<Utc>,
    url: String,
    thumb: Option<String>,
    /// Full-size outgoing items with a per-file signed link token.
    media: Vec<MediaView>,
}

#[derive(Serialize)]
struct MediaView {
    hash: String,
    /// Append as `?t=` to `/browse-media/{hash}`.
    token: String,
    is_video: bool,
    /// Video poster (or the image's own hash) for a lightweight preview.
    poster: Option<String>,
}

#[derive(Serialize)]
struct TagCount {
    name: String,
    count: i64,
}

#[derive(Serialize)]
struct CatalogueView {
    channel: ChannelView,
    coverage_start: Option<NaiveDate>,
    sfw_only: bool,
    thumb_ticket: String,
    posts: Vec<PostView>,
    tags: Vec<TagCount>,
    next_cursor: Option<String>,
}

fn allow_nsfw(ws: &WebState, role: app_auth::AppRole) -> bool {
    match role {
        app_auth::AppRole::Admin => true,
        app_auth::AppRole::Guest => {
            let access = Access::new(ws.app.cfg.access.clone());
            access.allows_nsfw_browse(Role::Guest)
        }
    }
}

fn thumb_ticket(ws: &WebState) -> Option<String> {
    match app_auth::mint_thumb_ticket(&ws.app_media_key, chrono::Utc::now().timestamp()) {
        Ok(ticket) => Some(ticket),
        Err(err) => {
            tracing::warn!("cannot sign a catalogue thumbnail ticket: {err}");
            None
        }
    }
}

/// Every managed channel, with how many of its posts are browsable.
pub(super) async fn channels(State(ws): State<Arc<WebState>>, headers: HeaderMap) -> Response {
    let Some(session) = auth::session_from_headers(&headers, &ws) else {
        return admin::error(StatusCode::UNAUTHORIZED, "Open this app from Telegram");
    };
    let list = match ws.app.db.call(|conn| browse::channels(conn)).await {
        Ok(list) => list,
        Err(err) => return super::routes::WebError::from(err).into_response(),
    };
    let Some(ticket) = thumb_ticket(&ws) else {
        return admin::error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not sign a thumbnail link",
        );
    };
    let sfw_only = !allow_nsfw(&ws, session.role);
    Json(ChannelsView {
        channels: list
            .into_iter()
            .map(|channel| ChannelView {
                id: channel.id,
                alias: channel.alias,
                title: channel.title,
                indexed: channel.indexed,
            })
            .collect(),
        sfw_only,
        thumb_ticket: ticket,
    })
    .into_response()
}

pub(super) async fn catalogue(
    State(ws): State<Arc<WebState>>,
    Query(query): Query<BrowseQuery>,
    headers: HeaderMap,
) -> Response {
    let Some(session) = auth::session_from_headers(&headers, &ws) else {
        return admin::error(StatusCode::UNAUTHORIZED, "Open this app from Telegram");
    };
    let nsfw = allow_nsfw(&ws, session.role);
    let list = match ws.app.db.call(|conn| browse::channels(conn)).await {
        Ok(list) => list,
        Err(err) => return super::routes::WebError::from(err).into_response(),
    };
    let channel = match query.channel {
        Some(id) => match list.iter().find(|channel| channel.id == id) {
            Some(channel) => channel,
            None => return admin::error(StatusCode::NOT_FOUND, "Unknown channel"),
        },
        None => match list.first() {
            Some(channel) => channel,
            None => return admin::error(StatusCode::NOT_FOUND, "No channels to browse yet"),
        },
    };
    let filter = match parse_filter(channel.id, nsfw, &query) {
        Ok(filter) => filter,
        Err(message) => return admin::error(StatusCode::BAD_REQUEST, message),
    };
    let cursor = match query.cursor.as_deref().map(parse_cursor).transpose() {
        Ok(cursor) => cursor,
        Err(()) => return admin::error(StatusCode::BAD_REQUEST, "Invalid page cursor"),
    };
    let loaded = ws
        .app
        .db
        .call(move |conn| {
            let page = browse::page(conn, &filter, cursor, PAGE_SIZE as i64 + 1)?;
            let ids: Vec<i64> = page.deliveries.iter().map(|row| row.post_id).collect();
            let tags = browse::card_tags(conn, &ids)?;
            let thumbs = browse::thumbs(conn, &ids)?;
            let media = browse::gallery_media(conn, &ids)?;
            let ai = browse::ai_generated(conn, &ids)?;
            Ok((page, tags, thumbs, media, ai))
        })
        .await;
    let (page, tags, thumbs, media, ai) = match loaded {
        Ok(loaded) => loaded,
        Err(err) => return super::routes::WebError::from(err).into_response(),
    };

    let has_next = page.deliveries.len() > PAGE_SIZE;
    let rows: Vec<_> = page.deliveries.iter().take(PAGE_SIZE).collect();
    let next_cursor = rows
        .last()
        .filter(|_| has_next)
        .map(|row| format!("{}|{}", row.sent_at.to_rfc3339(), row.send_id));
    // The card list is unchanged, but a guest's full-size links for a private
    // channel are only minted when Telegram confirms they are a current
    // member. One check per chat, and only for private destinations.
    let mut private_access: HashMap<i64, bool> = HashMap::new();
    if session.role == app_auth::AppRole::Guest {
        for row in &rows {
            if public_username(row.username.as_deref()) {
                continue;
            }
            let Some(chat_id) = row.chat_id else {
                continue;
            };
            if private_access.contains_key(&chat_id) {
                continue;
            }
            private_access.insert(
                chat_id,
                guest_can_open_private(&ws, session.user_id, chat_id).await,
            );
        }
    }
    let now = Utc::now().timestamp();
    let posts = rows
        .iter()
        .filter_map(|row| {
            let url = telegram_post_url(row.username.as_deref(), row.chat_id, row.message_id)?;
            // A protected channel never offers saved copies, so Browse shows
            // no full-size files there for any role; admins still use the
            // archive's own media screen.
            let full_media = !channel.protect
                && match session.role {
                    app_auth::AppRole::Admin => true,
                    app_auth::AppRole::Guest => {
                        public_username(row.username.as_deref())
                            || row.chat_id.is_some_and(|chat_id| {
                                private_access.get(&chat_id).copied().unwrap_or(false)
                            })
                    }
                };
            let items = media
                .get(&row.post_id)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter_map(|item| {
                    let token = app_auth::mint_browse_media_ticket(
                        &ws.app_media_key,
                        &item.hash,
                        channel.id,
                        nsfw,
                        now,
                    )
                    .map_err(|err| {
                        tracing::warn!(
                            hash = %item.hash,
                            "cannot sign a catalogue media link: {err}"
                        );
                    })
                    .ok()?;
                    Some(MediaView {
                        poster: item.poster,
                        hash: item.hash,
                        token,
                        is_video: item.is_video,
                    })
                })
                .collect();
            Some(PostView {
                message_id: row.message_id,
                title: row.title.clone(),
                artist: row.artist.clone(),
                artist_url: safe_author_url(row.artist_url.as_deref()),
                tags: tags.get(&row.post_id).cloned().unwrap_or_default(),
                ai_generated: ai.contains(&row.post_id),
                nsfw: row.sensitive,
                posted_at: row.sent_at,
                url,
                thumb: thumbs.get(&row.post_id).cloned().flatten(),
                media: if full_media { items } else { Vec::new() },
            })
        })
        .collect();
    let Some(ticket) = thumb_ticket(&ws) else {
        return admin::error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not sign a thumbnail link",
        );
    };
    Json(CatalogueView {
        channel: ChannelView {
            id: channel.id,
            alias: channel.alias.clone(),
            title: channel.title.clone(),
            indexed: channel.indexed,
        },
        coverage_start: page.coverage_start,
        sfw_only: !nsfw,
        thumb_ticket: ticket,
        posts,
        tags: page
            .facets
            .into_iter()
            .map(|(name, count)| TagCount { name, count })
            .collect(),
        next_cursor,
    })
    .into_response()
}

fn parse_filter(
    channel_id: i64,
    allow_nsfw: bool,
    query: &BrowseQuery,
) -> std::result::Result<browse::CatalogueFilter, &'static str> {
    if query.artist.is_some_and(|id| id <= 0) {
        return Err("Invalid artist ID");
    }
    let search = query.q.as_deref().map(str::trim).filter(|q| !q.is_empty());
    if search.is_some_and(|q| q.chars().count() > MAX_SEARCH_CHARS) {
        return Err("Search is too long");
    }
    if query
        .since
        .zip(query.until)
        .is_some_and(|(from, to)| from > to)
    {
        return Err("The start date must be on or before the end date");
    }
    let raw_tags = query.tags.as_deref().unwrap_or_default();
    if raw_tags.chars().count() > 512 || raw_tags.split(',').count() > MAX_SELECTED_TAGS {
        return Err("Select no more than eight tags");
    }
    let mut selected = Vec::new();
    for raw in raw_tags.split(',').filter(|raw| !raw.trim().is_empty()) {
        selected.push(tags::normalize(raw).ok_or("Invalid tag")?);
    }
    Ok(browse::CatalogueFilter {
        channel_id,
        artist_id: query.artist,
        allow_nsfw,
        hide_ai: query.hide_ai.unwrap_or(false),
        search: search.map(str::to_lowercase),
        tags: selected,
        since: query.since,
        until: query.until,
    })
}

fn parse_cursor(cursor: &str) -> std::result::Result<(String, i64), ()> {
    if cursor.len() > 80 {
        return Err(());
    }
    let (sent_at, send_id) = cursor.split_once('|').ok_or(())?;
    DateTime::parse_from_rfc3339(sent_at).map_err(|_| ())?;
    let send_id = send_id.parse::<i64>().map_err(|_| ())?;
    (send_id > 0)
        .then_some((sent_at.to_string(), send_id))
        .ok_or(())
}

/// One full-size catalogue file. The ticket names exactly one hash and
/// channel; the database is asked again whether that item still belongs to a
/// browsable post before any bytes are read, so rejecting a post revokes every
/// outstanding link without server-side state.
pub(super) async fn media(
    State(ws): State<Arc<WebState>>,
    Path(hash): Path<String>,
    Query(query): Query<BrowseMediaQuery>,
    headers: HeaderMap,
) -> Response {
    if !super::routes::safe_hash(&hash) {
        return super::routes::media_missing();
    }
    let Some(ticket) = query.t.as_deref().filter(|ticket| !ticket.is_empty()) else {
        return super::routes::media_missing();
    };
    let now = Utc::now().timestamp();
    let Some(claims) = app_auth::verify_browse_media_ticket(&ws.app_media_key, ticket, now) else {
        return super::routes::media_missing();
    };
    if claims.hash != hash {
        return super::routes::media_missing();
    }
    let allowed = match ws
        .app
        .db
        .call(move |conn| {
            browse::media_is_browsable(conn, claims.channel_id, &claims.hash, claims.allow_nsfw)
        })
        .await
    {
        Ok(allowed) => allowed,
        Err(err) => {
            tracing::error!(hash = %hash, "cannot re-check catalogue media eligibility: {err}");
            return super::routes::media_failure(StatusCode::INTERNAL_SERVER_ERROR);
        }
    };
    if !allowed {
        return super::routes::media_missing();
    }
    let lookup = hash.clone();
    let ext = match ws
        .app
        .db
        .call(move |conn| crate::db::prune::blob_ext(conn, &lookup))
        .await
    {
        Ok(ext) => ext,
        Err(err) => {
            tracing::error!(hash = %hash, "cannot read the blob catalogue: {err}");
            return super::routes::media_failure(StatusCode::INTERNAL_SERVER_ERROR);
        }
    };
    let Some(ext) = ext else {
        return super::routes::media_missing();
    };
    let path = ws.app.blobs.path_for(&hash, &ext);
    let local = match tokio::fs::File::open(&path).await {
        Ok(file) => Some(file),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => {
            tracing::warn!(hash = %hash, "cannot open local media: {err}");
            return super::routes::media_failure(StatusCode::INTERNAL_SERVER_ERROR);
        }
    };
    if let Some(file) = local {
        match file.metadata().await {
            Ok(metadata) if metadata.is_file() => {
                let range = headers
                    .get(header::RANGE)
                    .and_then(|value| value.to_str().ok());
                return stream_local(file, metadata.len(), &ext, range).await;
            }
            Ok(_) => {}
            Err(err) => {
                tracing::warn!(hash = %hash, "cannot inspect local media: {err}");
                return super::routes::media_failure(StatusCode::INTERNAL_SERVER_ERROR);
            }
        }
    }
    // Reclaimed media comes from the shared path, which verifies the mirror
    // bytes against the content hash and never names the sink in a response.
    super::routes::serve_archived(&ws, &hash).await
}

/// Stream one local full-size file. Guest catalogue media can be a large
/// video, so a range request seeks to the requested slice and the body is a
/// chunked reader rather than one allocation of the whole file. Mirrors stay
/// on the shared path because their bytes must be hash-verified first.
async fn stream_local(
    mut file: tokio::fs::File,
    len: u64,
    ext: &str,
    range: Option<&str>,
) -> Response {
    let (start, end, partial) = match parse_range(range, len) {
        Ok(Some((start, end))) => (start, end, true),
        Ok(None) => (0, len.saturating_sub(1), false),
        Err(()) => {
            let content_range = format!("bytes */{len}");
            return (
                StatusCode::RANGE_NOT_SATISFIABLE,
                [
                    (
                        header::CACHE_CONTROL,
                        HeaderValue::from_static("private, no-store"),
                    ),
                    (
                        header::CONTENT_RANGE,
                        HeaderValue::from_str(&content_range)
                            .unwrap_or(HeaderValue::from_static("bytes */*")),
                    ),
                ],
            )
                .into_response();
        }
    };
    if start > 0
        && let Err(err) = file.seek(std::io::SeekFrom::Start(start)).await
    {
        tracing::warn!("cannot seek local media: {err}");
        return super::routes::media_failure(StatusCode::INTERNAL_SERVER_ERROR);
    }
    let count = if len == 0 { 0 } else { end - start + 1 };
    let mime = crate::blob::mime_for(ext).unwrap_or("application/octet-stream");
    let mut response = Response::new(Body::from_stream(ReaderStream::new(file.take(count))));
    *response.status_mut() = if partial {
        StatusCode::PARTIAL_CONTENT
    } else {
        StatusCode::OK
    };
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(count));
    if partial && let Ok(value) = HeaderValue::from_str(&format!("bytes {start}-{end}/{len}")) {
        headers.insert(header::CONTENT_RANGE, value);
    }
    response
}

/// Parse one `Range: bytes=…` header against a file length.
///
/// `Ok(None)` means no usable single range (a multi-range request is legal but
/// served whole), while `Err(())` means the range cannot be satisfied and the
/// caller must answer 416.
fn parse_range(raw: Option<&str>, len: u64) -> std::result::Result<Option<(u64, u64)>, ()> {
    let Some(raw) = raw.map(str::trim).filter(|raw| !raw.is_empty()) else {
        return Ok(None);
    };
    let Some(spec) = raw.strip_prefix("bytes=") else {
        return Ok(None);
    };
    if spec.contains(',') {
        return Ok(None);
    }
    let Some((start, end)) = spec.split_once('-') else {
        return Ok(None);
    };
    let (start, end) = (start.trim(), end.trim());
    if start.is_empty() {
        let Ok(suffix) = end.parse::<u64>() else {
            return Ok(None);
        };
        if suffix == 0 || len == 0 {
            return Err(());
        }
        return Ok(Some((len.saturating_sub(suffix), len - 1)));
    }
    let Ok(start) = start.parse::<u64>() else {
        return Ok(None);
    };
    if start >= len {
        return Err(());
    }
    if end.is_empty() {
        return Ok(Some((start, len - 1)));
    }
    let Ok(end) = end.parse::<u64>() else {
        return Ok(None);
    };
    if end < start {
        return Err(());
    }
    Ok(Some((start, end.min(len - 1))))
}

#[derive(Default, Deserialize)]
pub(super) struct BrowseMediaQuery {
    t: Option<String>,
}

/// Whether a recorded delivery destination has a public `t.me/<username>` link.
fn public_username(username: Option<&str>) -> bool {
    username.is_some_and(|name| {
        !name.is_empty() && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
    })
}

/// A guest may be handed full-size links for a private channel only when
/// Telegram confirms they are a current member. Missing transport, a failed
/// check and a timeout all fail closed. Checks are sequential and cached per
/// chat, so one catalogue page makes at most a handful of calls.
async fn guest_can_open_private(ws: &WebState, user_id: i64, chat_id: i64) -> bool {
    let Some(transport) = ws.app.transport.as_ref() else {
        return false;
    };
    let chat = chat_id.to_string();
    let request = transport.is_chat_member(&chat, user_id);
    match tokio::time::timeout(PRIVATE_MEMBERSHIP_TIMEOUT, request).await {
        Ok(Ok(member)) => member,
        Ok(Err(err)) => {
            tracing::debug!(chat_id, "cannot verify private channel membership: {err}");
            false
        }
        Err(_) => {
            tracing::debug!(chat_id, "private channel membership check timed out");
            false
        }
    }
}

/// The Telegram message link for a recorded delivery. A channel renamed since
/// the send still links correctly through its numeric chat id.
fn telegram_post_url(username: Option<&str>, chat_id: Option<i64>, message: i32) -> Option<String> {
    if public_username(username) {
        let username = username?;
        return Some(format!("https://t.me/{username}/{message}"));
    }
    let chat = chat_id?.to_string();
    let internal = chat.strip_prefix("-100").filter(|id| !id.is_empty())?;
    Some(format!("https://t.me/c/{internal}/{message}"))
}

#[cfg(test)]
mod tests {
    use super::{BrowseQuery, parse_filter, parse_range};

    #[test]
    fn artist_filter_never_turns_a_bad_id_into_an_unfiltered_page() {
        let mut query = BrowseQuery::default();
        assert_eq!(parse_filter(1, false, &query).unwrap().artist_id, None);
        for id in [-1, 0] {
            query.artist = Some(id);
            assert!(parse_filter(1, false, &query).is_err());
        }
        query.artist = Some(2);
        assert_eq!(parse_filter(1, false, &query).unwrap().artist_id, Some(2));
    }

    #[test]
    fn parses_single_byte_ranges() {
        assert_eq!(parse_range(None, 13), Ok(None));
        assert_eq!(parse_range(Some(""), 13), Ok(None));
        assert_eq!(parse_range(Some("bytes=0-4"), 13), Ok(Some((0, 4))));
        assert_eq!(parse_range(Some("bytes=5-"), 13), Ok(Some((5, 12))));
        assert_eq!(parse_range(Some("bytes=-4"), 13), Ok(Some((9, 12))));
        assert_eq!(parse_range(Some("bytes=-99"), 13), Ok(Some((0, 12))));
        assert_eq!(parse_range(Some("bytes=0-999"), 13), Ok(Some((0, 12))));
    }

    #[test]
    fn ignores_unsupported_or_multi_ranges() {
        assert_eq!(parse_range(Some("items=0-4"), 13), Ok(None));
        assert_eq!(parse_range(Some("bytes=abc"), 13), Ok(None));
        assert_eq!(parse_range(Some("bytes=0-4,6-8"), 13), Ok(None));
    }

    #[test]
    fn rejects_unsatisfiable_ranges() {
        assert_eq!(parse_range(Some("bytes=13-"), 13), Err(()));
        assert_eq!(parse_range(Some("bytes=99-100"), 13), Err(()));
        assert_eq!(parse_range(Some("bytes=5-4"), 13), Err(()));
        assert_eq!(parse_range(Some("bytes=-0"), 13), Err(()));
        assert_eq!(parse_range(Some("bytes=0-"), 0), Err(()));
    }
}
