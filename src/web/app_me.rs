//! The guest mobile dashboard: own submissions, rating and an aggregate rank.
//!
//! This endpoint is deliberately narrow. A guest token can reach it and
//! nothing else in the admin API, and the response never includes another
//! user's name or balance.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};

use super::WebState;
use crate::db::{posts as post_db, queue as queue_db, reputation, users};

#[derive(Debug, Default, Deserialize)]
pub(super) struct MeQuery {
    #[serde(default)]
    pub before: Option<i64>,
    #[serde(default)]
    pub limit: Option<i64>,
}

#[derive(Serialize)]
struct MeView {
    user: MeUser,
    reputation: MeReputation,
    submissions: MeSubmissions,
    posts: Vec<MePost>,
    next_cursor: Option<i64>,
}

#[derive(Serialize)]
struct MeUser {
    id: i64,
    label: String,
}

#[derive(Serialize)]
struct MeReputation {
    enabled: bool,
    balance: i64,
    balance_label: String,
    rank: Option<i64>,
    participants: i64,
}

#[derive(Serialize)]
struct MeSubmissions {
    total: i64,
    approved: i64,
    pending: i64,
    rejected: i64,
    sent: i64,
}

#[derive(Serialize)]
struct MePost {
    id: i64,
    source: String,
    source_id: String,
    title: Option<String>,
    author: Option<String>,
    state: &'static str,
    rating: &'static str,
    imported_at: String,
    url: Option<String>,
    media_count: i64,
}

struct Loaded {
    user: Option<users::User>,
    balance: i64,
    standing: reputation::Standing,
    summary: post_db::SubmittedSummary,
    sent: i64,
    posts: Vec<post_db::SubmittedPost>,
}

pub(super) async fn page(
    State(ws): State<Arc<WebState>>,
    Query(query): Query<MeQuery>,
    headers: HeaderMap,
) -> Response {
    let Some(session) = super::auth::session_from_headers(&headers, &ws) else {
        return super::admin::error(
            StatusCode::UNAUTHORIZED,
            "Open this app from Telegram to see your submissions",
        );
    };
    let user_id = session.user_id;
    let limit = query.limit.unwrap_or(20).clamp(1, 50);
    let before = query.before.filter(|id| *id > 0);
    let scoring = ws.app.cfg.guest_reputation;
    let loaded = ws
        .app
        .db
        .call(move |conn| {
            let user = users::get(conn, user_id)?;
            let balance = if scoring {
                reputation::balance(conn, user_id)?
            } else {
                0
            };
            let standing = if scoring {
                reputation::standing(conn, user_id)?
            } else {
                reputation::Standing::default()
            };
            let summary = post_db::submitted_summary(conn, user_id)?;
            let (_, sent) = queue_db::counts_submitted(conn, user_id)?;
            let posts = post_db::submitted(conn, user_id, limit, before)?;
            Ok(Loaded {
                user,
                balance,
                standing,
                summary,
                sent,
                posts,
            })
        })
        .await;
    let loaded = match loaded {
        Ok(loaded) => loaded,
        Err(err) => return super::routes::WebError::from(err).into_response(),
    };
    let next_cursor = if loaded.posts.len() as i64 == limit {
        loaded.posts.last().map(|post| post.id)
    } else {
        None
    };
    let label = loaded
        .user
        .map(|user| user.label())
        .unwrap_or_else(|| user_id.to_string());
    Json(MeView {
        user: MeUser { id: user_id, label },
        reputation: MeReputation {
            enabled: scoring,
            balance: loaded.balance,
            balance_label: reputation::format_points(loaded.balance),
            rank: loaded.standing.rank,
            participants: loaded.standing.participants,
        },
        submissions: MeSubmissions {
            total: loaded.summary.total,
            approved: loaded.summary.approved,
            pending: loaded.summary.pending,
            rejected: loaded.summary.rejected,
            sent: loaded.sent,
        },
        posts: loaded
            .posts
            .into_iter()
            .map(|post| MePost {
                id: post.id,
                source: post.source,
                source_id: post.source_id,
                title: post.title,
                author: post.author,
                state: post.state.as_str(),
                rating: post.rating.as_str(),
                imported_at: post.imported_at.to_rfc3339(),
                url: post.url,
                media_count: post.media_count,
            })
            .collect(),
        next_cursor,
    })
    .into_response()
}
