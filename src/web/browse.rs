//! The in-app catalogue of what the managed channels already published.
//!
//! Both endpoints require a signed-in app session: guests browse the channels
//! this bot manages, but the archive itself stays behind the admin API.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};

use super::{WebState, admin, app_auth, auth};
use crate::bot::access::{Access, Role};
use crate::db::browse;
use crate::db::tags;

const PAGE_SIZE: usize = 24;
const MAX_SELECTED_TAGS: usize = 8;
const MAX_SEARCH_CHARS: usize = 200;

#[derive(Default, Deserialize)]
pub(super) struct BrowseQuery {
    channel: Option<i64>,
    q: Option<String>,
    tags: Option<String>,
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
    tags: Vec<String>,
    posted_at: DateTime<Utc>,
    url: String,
    thumb: Option<String>,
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
            Ok((page, tags, thumbs))
        })
        .await;
    let (page, tags, thumbs) = match loaded {
        Ok(loaded) => loaded,
        Err(err) => return super::routes::WebError::from(err).into_response(),
    };

    let has_next = page.deliveries.len() > PAGE_SIZE;
    let rows: Vec<_> = page.deliveries.iter().take(PAGE_SIZE).collect();
    let next_cursor = rows
        .last()
        .filter(|_| has_next)
        .map(|row| format!("{}|{}", row.sent_at.to_rfc3339(), row.send_id));
    let posts = rows
        .iter()
        .filter_map(|row| {
            let url = telegram_post_url(row.username.as_deref(), row.chat_id, row.message_id)?;
            Some(PostView {
                message_id: row.message_id,
                title: row.title.clone(),
                artist: row.artist.clone(),
                tags: tags.get(&row.post_id).cloned().unwrap_or_default(),
                posted_at: row.sent_at,
                url,
                thumb: thumbs.get(&row.post_id).cloned().flatten(),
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
        allow_nsfw,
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

/// The Telegram message link for a recorded delivery. A channel renamed since
/// the send still links correctly through its numeric chat id.
fn telegram_post_url(username: Option<&str>, chat_id: Option<i64>, message: i32) -> Option<String> {
    if let Some(username) = username.filter(|name| {
        !name.is_empty() && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
    }) {
        return Some(format!("https://t.me/{username}/{message}"));
    }
    let chat = chat_id?.to_string();
    let internal = chat.strip_prefix("-100").filter(|id| !id.is_empty())?;
    Some(format!("https://t.me/c/{internal}/{message}"))
}
