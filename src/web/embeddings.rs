//! Semantic search and similar-post endpoints backed by local embeddings.
//!
//! Both routes read only the loopback embedder configured under `[embeddings]`
//! and the archive's own vector store. They never call an external service.

use std::collections::HashMap;
use std::sync::Arc;

use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};

use crate::embeddings::Client;
use crate::error::{Error, Result};
use crate::model::PostCard;

use super::WebState;
use super::auth::AdminAuth;
use super::data::PostCardView;
use super::forms::PostFilter;
use super::routes::{WebResult, card_views_for_posts};

const DEFAULT_SEARCH_LIMIT: usize = 24;
const DEFAULT_SIMILAR_LIMIT: usize = 12;
const MAX_LIMIT: usize = 50;

#[derive(Deserialize)]
pub(super) struct SearchQuery {
    #[serde(default)]
    q: Option<String>,
    #[serde(default)]
    limit: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct SimilarQuery {
    #[serde(default)]
    limit: Option<String>,
}

#[derive(Serialize)]
pub(super) struct SearchResponse {
    cards: Vec<PostCardView>,
    model: String,
    dimensions: usize,
}

#[derive(Serialize)]
pub(super) struct SimilarResponse {
    cards: Vec<PostCardView>,
    indexed: bool,
}

fn parse_limit(raw: Option<&str>, default: usize) -> Result<usize> {
    let Some(raw) = raw.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(default);
    };
    let value = raw
        .parse::<usize>()
        .map_err(|_| Error::invalid("limit must be a positive whole number"))?;
    if value == 0 {
        return Err(Error::invalid("limit must be at least 1"));
    }
    Ok(value.min(MAX_LIMIT))
}

fn sidecar_unavailable(error: Error) -> Response {
    super::admin::error(StatusCode::SERVICE_UNAVAILABLE, error.to_string())
}

fn card_views(conn: &crate::db::sql::Connection<'_>, ids: &[i64]) -> Result<Vec<PostCardView>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let cards = crate::db::posts::cards_by_ids(conn, ids)?;
    let mut by_id: HashMap<i64, PostCard> = cards.into_iter().map(|card| (card.id, card)).collect();
    let ordered = ids
        .iter()
        .filter_map(|id| by_id.remove(id))
        .collect::<Vec<_>>();
    card_views_for_posts(conn, ordered, &PostFilter::default())
}

/// `GET /api/v1/embeddings/search?q=...&limit=...`
pub(super) async fn search(
    State(ws): State<Arc<WebState>>,
    _auth: AdminAuth,
    Query(query): Query<SearchQuery>,
) -> WebResult<Response> {
    if !ws.app.cfg.embeddings.enabled {
        return Err(Error::invalid(
            "Semantic search is disabled. Enable [embeddings] in config.toml.",
        )
        .into());
    }
    let text = query.q.as_deref().map(str::trim).unwrap_or_default();
    if text.is_empty() {
        return Err(Error::invalid("Search query must not be empty").into());
    }
    let limit = parse_limit(query.limit.as_deref(), DEFAULT_SEARCH_LIMIT)?;
    let client = Client::new(ws.app.cfg.embeddings.port)?;
    let embedding = match client.embed_text(text).await {
        Ok(embedding) => embedding,
        Err(Error::Invalid(message)) => return Err(Error::invalid(message).into()),
        Err(error) => return Ok(sidecar_unavailable(error)),
    };
    let model = embedding.model;
    let dimensions = embedding.dimensions;
    let vector = embedding.vector;
    let db_model = model.clone();
    let cards = ws
        .app
        .db
        .call(move |conn| {
            let tx = conn.transaction()?;
            let hits =
                crate::db::embeddings::search(&tx, &db_model, dimensions, &vector, None, limit)?;
            let ids = hits.iter().map(|hit| hit.post_id).collect::<Vec<_>>();
            let cards = card_views(&tx, &ids)?;
            tx.commit()?;
            Ok(cards)
        })
        .await?;
    Ok(Json(SearchResponse {
        cards,
        model,
        dimensions,
    })
    .into_response())
}

/// `GET /api/v1/posts/{id}/similar?limit=...`
pub(super) async fn similar(
    State(ws): State<Arc<WebState>>,
    _auth: AdminAuth,
    Path(post_id): Path<i64>,
    Query(query): Query<SimilarQuery>,
) -> WebResult<Response> {
    if !ws.app.cfg.embeddings.enabled {
        return Err(Error::invalid(
            "Similar posts are disabled. Enable [embeddings] in config.toml.",
        )
        .into());
    }
    let limit = parse_limit(query.limit.as_deref(), DEFAULT_SIMILAR_LIMIT)?;
    let client = Client::new(ws.app.cfg.embeddings.port)?;
    let info = match client.health().await {
        Ok(info) => info,
        Err(error) => return Ok(sidecar_unavailable(error)),
    };
    let response = ws
        .app
        .db
        .call(move |conn| {
            let tx = conn.transaction()?;
            crate::db::posts::get(&tx, post_id)?;
            let Some(vector) =
                crate::db::embeddings::vector_for_post(&tx, post_id, &info.model, info.dimensions)?
            else {
                tx.commit()?;
                return Ok(SimilarResponse {
                    cards: Vec::new(),
                    indexed: false,
                });
            };
            let hits = crate::db::embeddings::search(
                &tx,
                &info.model,
                info.dimensions,
                &vector,
                Some(post_id),
                limit,
            )?;
            let ids = hits.iter().map(|hit| hit.post_id).collect::<Vec<_>>();
            let cards = card_views(&tx, &ids)?;
            tx.commit()?;
            Ok(SimilarResponse {
                cards,
                indexed: true,
            })
        })
        .await?;
    Ok(Json(response).into_response())
}
