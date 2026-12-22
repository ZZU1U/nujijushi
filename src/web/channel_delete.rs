//! Confirmation and removal for a channel and its delivery history.
use crate::db::sql::TransactionBehavior;

use std::sync::Arc;

use axum::{
    Form,
    extract::{Path, State},
    response::Response,
};

use crate::error::Error;

use super::{
    WebState,
    admin::action_result,
    auth::AdminAuth,
    data::ChannelDeletePage,
    forms::{self, FormMap},
    routes::{WebResult, check_csrf},
};

pub(super) async fn page(
    State(ws): State<Arc<WebState>>,
    Path(id): Path<i64>,
) -> WebResult<axum::Json<ChannelDeletePage>> {
    let (channel, queued, sends, sending) = ws
        .app
        .db
        .call(move |conn| {
            let channel = crate::db::channels::get(conn, id)?;
            let counts = crate::db::queue::counts(conn, id)?;
            let queued = counts.iter().map(|(_, count)| *count).sum();
            let sending = counts
                .iter()
                .any(|(state, count)| state == "sending" && *count > 0);
            let sends = crate::db::queue::count_sends(conn, id)?;
            Ok((channel, queued, sends, sending))
        })
        .await?;
    Ok(axum::Json(ChannelDeletePage {
        id: channel.id,
        title: channel.title,
        alias: channel.alias,
        tg_id: channel.tg_id,
        queued,
        sends,
        sending,
    }))
}

pub(super) async fn delete(
    State(ws): State<Arc<WebState>>,
    Path(id): Path<i64>,
    auth: AdminAuth,
    Form(form): Form<FormMap>,
) -> WebResult<Response> {
    check_csrf(&auth, forms::field(&form, "csrf").unwrap_or_default())?;
    let title = ws
        .app
        .db
        .call(move |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let channel = crate::db::channels::get(&tx, id)?;
            let counts = crate::db::queue::counts(&tx, id)?;
            if counts
                .iter()
                .any(|(state, count)| state == "sending" && *count > 0)
            {
                return Err(Error::invalid(
                    "A post is being sent to this channel. Wait for it to finish, then refresh.",
                ));
            }
            crate::db::channels::delete(&tx, id)?;
            tx.commit()?;
            Ok(channel.title)
        })
        .await?;
    Ok(action_result(
        "/channels",
        &format!("Removed channel {title}"),
    ))
}
