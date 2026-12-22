//! Owner-only structured editor for `config.toml`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use axum::extract::State;
use axum::response::Response;
use axum::{Form, Json};

use super::WebState;
use super::admin::action_result;
use super::auth::AdminAuth;
use super::forms::{self, FormMap};
use super::routes::{WebResult, check_csrf};
use crate::config::edit::{self, Editor};
use crate::error::Error;

pub(super) async fn config_page(State(ws): State<Arc<WebState>>) -> WebResult<Json<Editor>> {
    let home = ws.app.cfg.home.clone();
    let editor = tokio::task::spawn_blocking(move || {
        edit::load(&home).map_err(|err| Error::invalid(err.to_string()))
    })
    .await
    .map_err(|err| Error::other(format!("configuration read failed: {err}")))??;
    Ok(Json(editor))
}

pub(super) async fn config_save(
    State(ws): State<Arc<WebState>>,
    auth: AdminAuth,
    Form(form): Form<FormMap>,
) -> WebResult<Response> {
    check_csrf(&auth, forms::field(&form, "csrf").unwrap_or_default())?;
    let expected = forms::field(&form, "revision")
        .ok_or_else(|| Error::invalid("Reload the configuration before saving."))?
        .to_string();
    let mut values = BTreeMap::new();
    let mut clear = BTreeSet::new();
    for (key, value) in &form {
        if key == "csrf" || key == "revision" {
            continue;
        }
        if let Some(base) = key.strip_suffix("__clear") {
            if matches!(value.as_str(), "true" | "on" | "1" | "yes") {
                clear.insert(base.to_string());
            }
        } else {
            values.insert(key.clone(), value.clone());
        }
    }
    let home = ws.app.cfg.home.clone();
    tokio::task::spawn_blocking(move || edit::save(&home, &expected, &values, &clear))
        .await
        .map_err(|err| Error::other(format!("configuration save failed: {err}")))??;
    Ok(action_result(
        "/settings",
        "Configuration saved — restart nujijushi to apply",
    ))
}
