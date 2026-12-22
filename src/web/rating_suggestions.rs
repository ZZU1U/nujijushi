//! Endpoints for on-demand rating suggestions and applying or dismissing them.

use std::sync::Arc;

use axum::{
    Form,
    extract::{Path, State},
    response::Response,
};
use serde::Deserialize;

use crate::error::Error;

use super::{
    WebState,
    auth::AdminAuth,
    routes::{WebResult, check_csrf},
};

pub(super) type RatingSuggestionView = crate::db::rating_suggestions::Suggestion;

#[derive(Deserialize)]
pub(super) struct RatingActionForm {
    #[serde(default)]
    pub csrf: String,
    pub action: String,
}

pub(super) async fn action(
    State(ws): State<Arc<WebState>>,
    Path(post_id): Path<i64>,
    auth: AdminAuth,
    Form(form): Form<RatingActionForm>,
) -> WebResult<Response> {
    check_csrf(&auth, &form.csrf)?;
    if !ws.app.cfg.rating_suggestions.enabled {
        return Err(Error::invalid("Rating suggestions are disabled").into());
    }
    let mut active_job = None;
    let message = match form.action.as_str() {
        "run" => {
            let (job, queued) =
                crate::jobs::create_rating_suggestions_job(&ws.app, post_id).await?;
            active_job = queued.then_some(job);
            if queued {
                "Rating check queued".to_string()
            } else {
                "Rating check already queued".to_string()
            }
        }
        "apply" => {
            let rating = ws
                .app
                .db
                .call(move |conn| crate::db::rating_suggestions::apply(conn, post_id))
                .await?;
            format!("Rating applied: {}", rating.as_str())
        }
        "dismiss" => {
            ws.app
                .db
                .call(move |conn| crate::db::rating_suggestions::dismiss(conn, post_id))
                .await?;
            "Rating suggestion dismissed".to_string()
        }
        _ => return Err(Error::invalid("Unknown rating suggestion action").into()),
    };
    Ok(super::admin::accepted(
        &format!("/posts/{post_id}"),
        &message,
        active_job.into_iter().collect(),
    ))
}
