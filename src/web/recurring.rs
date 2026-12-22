//! Author-scoped recurring-media rules: an exact image that one artist reuses
//! across posts, so it should not be published again or reviewed as a duplicate.

use std::sync::Arc;

use axum::{Form, Json, extract::State, response::Response};
use serde::Deserialize;

use crate::db::{self, duplicates, recurring as rules};
use crate::error::{Error, Result};

use super::WebState;
use super::auth::AdminAuth;
use super::data::{RecurringPage, RecurringRuleView};
use super::routes::{WebResult, check_csrf};

pub async fn list(State(ws): State<Arc<WebState>>) -> WebResult<Json<RecurringPage>> {
    let blobs = ws.app.blobs.clone();
    let rules = ws
        .app
        .db
        .call(move |conn| {
            Ok(rules::list(conn)?
                .into_iter()
                .map(|rule| RecurringRuleView::new(rule, &blobs))
                .collect())
        })
        .await?;
    Ok(Json(RecurringPage { rules }))
}

fn content_hash(raw: &str) -> Result<String> {
    let hash = raw.trim().to_ascii_lowercase();
    if hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Ok(hash)
    } else {
        Err(Error::invalid("Expected a 64-character content hash"))
    }
}

#[derive(Deserialize)]
pub struct CreateRuleForm {
    #[serde(default)]
    csrf: String,
    post_id: i64,
    blob_hash: String,
}

pub async fn create(
    State(ws): State<Arc<WebState>>,
    auth: AdminAuth,
    Form(form): Form<CreateRuleForm>,
) -> WebResult<Response> {
    check_csrf(&auth, &form.csrf)?;
    let blob_hash = content_hash(&form.blob_hash)?;
    let post_id = form.post_id;
    let (created, author) = ws
        .app
        .db
        .call(move |conn| {
            let post = db::posts::get(conn, post_id)?;
            let author = post.author.as_ref().ok_or_else(|| {
                Error::invalid(
                    "This post has no artist, so there is no author to scope the rule to",
                )
            })?;
            if !post.media.iter().any(|item| item.blob_hash == blob_hash) {
                return Err(Error::invalid("That image does not belong to this post"));
            }
            let author_id = author.id;
            let created = rules::add(conn, &blob_hash, author_id)?;
            duplicates::suppress_for_rule(conn, &blob_hash, author_id)?;
            Ok::<_, Error>((created, author.display()))
        })
        .await?;
    let message = if created {
        format!("{author} will always hide this image")
    } else {
        format!("{author} already hides this image")
    };
    Ok(super::admin::action_result("", &message))
}

#[derive(Deserialize)]
pub struct RemoveRuleForm {
    #[serde(default)]
    csrf: String,
    blob_hash: String,
    author_id: i64,
}

pub async fn delete(
    State(ws): State<Arc<WebState>>,
    auth: AdminAuth,
    Form(form): Form<RemoveRuleForm>,
) -> WebResult<Response> {
    check_csrf(&auth, &form.csrf)?;
    let blob_hash = content_hash(&form.blob_hash)?;
    let author_id = form.author_id;
    let removed = ws
        .app
        .db
        .call(move |conn| rules::remove(conn, &blob_hash, author_id))
        .await?;
    Ok(super::admin::action_result(
        "",
        if removed {
            "Recurring media rule removed"
        } else {
            "Recurring media rule was already removed"
        },
    ))
}
