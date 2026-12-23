//! Central permission map for every admin page, read API and action.
//!
//! The map is deliberately explicit: adding an admin route without adding a
//! rule leaves it fail-closed for named principals (only the owner can reach
//! the unmatched path, where the router's 404 answers).

use std::sync::Arc;

use axum::extract::State;
use axum::http::Method;
use axum::response::{IntoResponse, Response};
use axum::{Form, Json};
use chrono::Utc;
use serde::Serialize;

use crate::db::principals::{self, Permission, Permissions};
use crate::error::Error;

use super::WebState;
use super::admin::action_result;
use super::auth::AdminAuth;
use super::forms::{self, FormMap};
use super::routes::{WebResult, check_csrf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Access {
    /// Reachable without authentication (login, health, assets, webhook).
    Public,
    /// Any authenticated admin, even one with no granted permissions.
    Authenticated,
    /// Requires the listed permission; the owner has every permission.
    Permission(Permission),
    /// Only the stateless `[web]` owner token (or an owner-equivalent app
    /// session) may reach it. Named admins never get owner-only routes.
    Owner,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Rule {
    pub(super) method: &'static str,
    pub(super) path: &'static str,
    pub(super) access: Access,
}

const fn rule(method: &'static str, path: &'static str, access: Access) -> Rule {
    Rule {
        method,
        path,
        access,
    }
}

const VIEW: Access = Access::Permission(Permission::View);

/// Every admin API route, page and action. Keep literal routes and the full
/// planned route surface here so the coverage test catches omissions.
pub(super) const ROUTES: &[Rule] = &[
    // Public entry points and assets.
    rule("GET", "/login", Access::Public),
    rule("GET", "/api/v1/login", Access::Public),
    rule("POST", "/api/v1/login", Access::Public),
    rule("POST", "/api/v1/app/session", Access::Public),
    rule("GET", "/app", Access::Public),
    rule("GET", "/app/*", Access::Public),
    rule("GET", "/healthz", Access::Public),
    rule("GET", "/metrics", Access::Public),
    rule("GET", "/admin-assets/assets/{name}", Access::Public),
    rule("POST", "/tg/webhook", Access::Public),
    rule("GET", "/browse-media/{hash}", Access::Public),
    // Session endpoints work for any authenticated principal.
    rule("GET", "/api/v1/session", Access::Authenticated),
    rule("POST", "/api/v1/logout", Access::Authenticated),
    // Dashboard, archive and sources.
    rule("GET", "/api/v1/dashboard", VIEW),
    rule("GET", "/api/v1/posts", VIEW),
    rule(
        "POST",
        "/api/v1/posts",
        Access::Permission(Permission::Curate),
    ),
    rule("GET", "/api/v1/posts/new", VIEW),
    rule("GET", "/api/v1/posts/cards", VIEW),
    rule("GET", "/api/v1/posts/{id}", VIEW),
    rule(
        "POST",
        "/api/v1/posts/{id}",
        Access::Permission(Permission::Curate),
    ),
    rule("GET", "/api/v1/posts/{id}/delete", VIEW),
    rule(
        "POST",
        "/api/v1/posts/{id}/delete",
        Access::Permission(Permission::Curate),
    ),
    rule(
        "POST",
        "/api/v1/posts/{id}/tags",
        Access::Permission(Permission::Curate),
    ),
    rule(
        "POST",
        "/api/v1/posts/{id}/media",
        Access::Permission(Permission::Curate),
    ),
    rule(
        "POST",
        "/api/v1/posts/{id}/tag-suggestions",
        Access::Permission(Permission::Curate),
    ),
    rule(
        "POST",
        "/api/v1/posts/{id}/rating-suggestion",
        Access::Permission(Permission::Curate),
    ),
    rule("GET", "/api/v1/posts/{id}/similar", VIEW),
    rule("GET", "/api/v1/embeddings/search", VIEW),
    rule(
        "POST",
        "/api/v1/posts/{id}/queue",
        Access::Permission(Permission::Queue),
    ),
    rule("GET", "/api/v1/tags/autocomplete", VIEW),
    rule("GET", "/api/v1/sources", VIEW),
    rule("GET", "/api/v1/sources/{id}", VIEW),
    // Artist curation, groups, feeds and duplicate review.
    rule("GET", "/api/v1/artists", VIEW),
    rule(
        "POST",
        "/api/v1/artists",
        Access::Permission(Permission::Curate),
    ),
    rule("GET", "/api/v1/artists/{id}", VIEW),
    rule(
        "POST",
        "/api/v1/artists/{id}/profile",
        Access::Permission(Permission::Curate),
    ),
    rule(
        "POST",
        "/api/v1/artists/{id}/tags",
        Access::Permission(Permission::Curate),
    ),
    rule(
        "POST",
        "/api/v1/artists/{id}/watches",
        Access::Permission(Permission::Curate),
    ),
    rule(
        "POST",
        "/api/v1/artists/{id}/source-suggestions",
        Access::Permission(Permission::Curate),
    ),
    rule("GET", "/api/v1/artists/{id}/merge", VIEW),
    rule(
        "POST",
        "/api/v1/artists/{id}/merge",
        Access::Permission(Permission::Curate),
    ),
    rule("GET", "/api/v1/artists/{id}/accounts", VIEW),
    rule(
        "POST",
        "/api/v1/artists/{id}/accounts",
        Access::Permission(Permission::Curate),
    ),
    rule("GET", "/api/v1/artist-merges", VIEW),
    rule(
        "POST",
        "/api/v1/artist-merges/merge",
        Access::Permission(Permission::Curate),
    ),
    rule(
        "POST",
        "/api/v1/artist-merges/dismiss",
        Access::Permission(Permission::Curate),
    ),
    rule(
        "POST",
        "/api/v1/artist-merges/restore",
        Access::Permission(Permission::Curate),
    ),
    rule("GET", "/api/v1/watches", VIEW),
    rule(
        "POST",
        "/api/v1/watches",
        Access::Permission(Permission::Curate),
    ),
    rule(
        "POST",
        "/api/v1/watches/resolve",
        Access::Permission(Permission::Curate),
    ),
    rule(
        "POST",
        "/api/v1/watches/{id}/check",
        Access::Permission(Permission::Curate),
    ),
    rule(
        "POST",
        "/api/v1/watches/{id}/toggle",
        Access::Permission(Permission::Curate),
    ),
    rule(
        "POST",
        "/api/v1/watches/{id}/remove",
        Access::Permission(Permission::Curate),
    ),
    rule("GET", "/api/v1/duplicates", VIEW),
    rule(
        "POST",
        "/api/v1/duplicates/dismiss",
        Access::Permission(Permission::Curate),
    ),
    rule(
        "POST",
        "/api/v1/duplicates/retry",
        Access::Permission(Permission::Curate),
    ),
    rule(
        "POST",
        "/api/v1/duplicates/reindex",
        Access::Permission(Permission::Curate),
    ),
    rule("GET", "/api/v1/recurring", VIEW),
    rule(
        "POST",
        "/api/v1/recurring",
        Access::Permission(Permission::Curate),
    ),
    rule(
        "DELETE",
        "/api/v1/recurring",
        Access::Permission(Permission::Curate),
    ),
    // Channels and queue operations.
    rule("GET", "/api/v1/channels", VIEW),
    rule(
        "POST",
        "/api/v1/channels",
        Access::Permission(Permission::Channels),
    ),
    rule("GET", "/api/v1/channels/{id}/edit", VIEW),
    rule(
        "POST",
        "/api/v1/channels/{id}/edit",
        Access::Permission(Permission::Channels),
    ),
    rule(
        "POST",
        "/api/v1/channels/{id}/template-preview",
        Access::Permission(Permission::Channels),
    ),
    rule("GET", "/api/v1/channels/{id}/queue", VIEW),
    rule("GET", "/api/v1/channels/{id}/queue/status", VIEW),
    rule("GET", "/api/v1/channels/{id}/delete", VIEW),
    rule(
        "POST",
        "/api/v1/channels/{id}/delete",
        Access::Permission(Permission::Channels),
    ),
    rule(
        "POST",
        "/api/v1/channels/{id}/flush",
        Access::Permission(Permission::Publish),
    ),
    rule(
        "POST",
        "/api/v1/channels/{id}/schedule",
        Access::Permission(Permission::Channels),
    ),
    rule("GET", "/api/v1/channels/{id}/preview", VIEW),
    rule(
        "POST",
        "/api/v1/channels/{id}/preview",
        Access::Permission(Permission::Channels),
    ),
    rule(
        "POST",
        "/api/v1/setup/queue",
        Access::Permission(Permission::Queue),
    ),
    rule(
        "POST",
        "/api/v1/queue/action",
        Access::Permission(Permission::Queue),
    ),
    rule(
        "POST",
        "/api/v1/publish",
        Access::Permission(Permission::Publish),
    ),
    // Storage maintenance.
    rule(
        "POST",
        "/api/v1/storage/drain",
        Access::Permission(Permission::Storage),
    ),
    rule("GET", "/api/v1/storage/cleanup", VIEW),
    rule(
        "POST",
        "/api/v1/storage/cleanup",
        Access::Permission(Permission::Storage),
    ),
    rule("GET", "/api/v1/storage/prune", VIEW),
    rule(
        "POST",
        "/api/v1/storage/prune",
        Access::Permission(Permission::Storage),
    ),
    rule("GET", "/api/v1/storage/rejected-media", VIEW),
    rule(
        "POST",
        "/api/v1/storage/rejected-media",
        Access::Permission(Permission::Storage),
    ),
    // Jobs, imports and settings.
    rule("GET", "/api/v1/jobs", VIEW),
    rule("GET", "/api/v1/jobs/new", VIEW),
    rule("GET", "/api/v1/jobs/{id}/status", VIEW),
    rule(
        "POST",
        "/api/v1/jobs/retry",
        Access::Permission(Permission::Import),
    ),
    rule("GET", "/api/v1/import", VIEW),
    rule(
        "POST",
        "/api/v1/import",
        Access::Permission(Permission::Import),
    ),
    rule("GET", "/api/v1/settings", VIEW),
    rule(
        "POST",
        "/api/v1/settings",
        Access::Permission(Permission::Settings),
    ),
    rule("GET", "/api/v1/settings/storage", VIEW),
    rule("GET", "/api/v1/settings/config", Access::Owner),
    rule("POST", "/api/v1/settings/config", Access::Owner),
    // Approval model status and explicit retraining are owner-only.
    rule("GET", "/api/v1/approval/model", Access::Owner),
    rule("POST", "/api/v1/approval/retrain", Access::Owner),
    // Guest/app endpoints when reached without a sealed app token.
    rule("GET", "/api/v1/app/me", VIEW),
    rule("GET", "/api/v1/app/browse", VIEW),
    rule("GET", "/api/v1/app/browse/channels", VIEW),
    // Owner-only admin-user management.
    rule("GET", "/api/v1/users", Access::Owner),
    rule("POST", "/api/v1/users", Access::Owner),
    rule("GET", "/api/v1/access", Access::Owner),
    rule("POST", "/api/v1/access", Access::Owner),
    // Status and authenticated media routes.
    rule("GET", "/api/status", VIEW),
    rule("GET", "/thumb/{hash}", VIEW),
    rule("GET", "/media/{hash}", VIEW),
    // Browser pages served by the admin shell.
    rule("GET", "/", VIEW),
    rule("GET", "/posts", VIEW),
    rule("GET", "/posts/new", VIEW),
    rule("GET", "/posts/{id}", VIEW),
    rule("GET", "/posts/{id}/delete", VIEW),
    rule("GET", "/artists", VIEW),
    rule("GET", "/artists/{id}", VIEW),
    rule("GET", "/channels", VIEW),
    rule("GET", "/channels/{id}/edit", VIEW),
    rule("GET", "/channels/{id}/queue", VIEW),
    rule("GET", "/channels/{id}/preview", VIEW),
    rule("GET", "/channels/{id}/delete", VIEW),
    rule("GET", "/jobs", VIEW),
    rule("GET", "/import", VIEW),
    rule("GET", "/duplicates", VIEW),
    rule("GET", "/users", Access::Owner),
    rule("GET", "/access", Access::Owner),
    rule("GET", "/settings", VIEW),
];

fn is_param(segment: &str) -> bool {
    segment.len() >= 3 && segment.starts_with('{') && segment.ends_with('}')
}

fn path_matches(pattern: &str, path: &str) -> bool {
    if let Some(prefix) = pattern.strip_suffix("/*") {
        return path == prefix
            || path
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.starts_with('/'));
    }
    let mut pattern_parts = pattern.split('/');
    let mut path_parts = path.split('/');
    loop {
        match (pattern_parts.next(), path_parts.next()) {
            (None, None) => return true,
            (Some(pattern), Some(actual)) if is_param(pattern) => {
                if actual.is_empty() {
                    return false;
                }
            }
            (Some(pattern), Some(actual)) if pattern == actual => {}
            _ => return false,
        }
    }
}

fn method_matches(expected: &str, actual: &Method) -> bool {
    if expected == "*" {
        return true;
    }
    if expected == "GET" && *actual == Method::HEAD {
        return true;
    }
    actual.as_str().eq_ignore_ascii_case(expected)
}

fn specificity(pattern: &str) -> (usize, usize) {
    let literal = pattern
        .split('/')
        .filter(|part| !part.is_empty() && !is_param(part) && *part != "*")
        .count();
    let segments = pattern.split('/').filter(|part| !part.is_empty()).count();
    (literal, segments)
}

/// The explicitly mapped access requirement for one method and path.
pub(super) fn requirement(method: &Method, path: &str) -> Option<Access> {
    let mut best: Option<(Rule, (usize, usize))> = None;
    for candidate in ROUTES {
        if !method_matches(candidate.method, method) || !path_matches(candidate.path, path) {
            continue;
        }
        let score = specificity(candidate.path);
        if best.is_none_or(|(_, current)| score > current) {
            best = Some((*candidate, score));
        }
    }
    best.map(|(rule, _)| rule.access)
}

/// Mapped requirement plus the safe fallback for unknown browser page reads:
/// authenticated pages require `view`, while unknown API paths stay unmapped
/// (fail-closed for named admins).
pub(super) fn effective_requirement(method: &Method, path: &str) -> Option<Access> {
    requirement(method, path).or_else(|| {
        (matches!(*method, Method::GET | Method::HEAD) && !path.starts_with("/api/"))
            .then_some(VIEW)
    })
}

pub(super) fn allows(access: Option<Access>, auth: &AdminAuth) -> bool {
    if auth.owner {
        return true;
    }
    match access {
        Some(Access::Public | Access::Authenticated) => true,
        Some(Access::Permission(permission)) => auth.has(permission),
        Some(Access::Owner) | None => false,
    }
}

pub(super) fn denial_message(access: Option<Access>) -> String {
    match access {
        Some(Access::Owner) => "Only the owner can use this action".to_string(),
        Some(Access::Permission(permission)) => format!(
            "This admin account does not have the `{}` permission",
            permission.as_str()
        ),
        _ => "This admin account is not allowed to use this action".to_string(),
    }
}

#[derive(Serialize)]
struct AccessPrincipalView {
    id: i64,
    label: String,
    permissions: Vec<&'static str>,
    created_at: String,
    last_used_at: Option<String>,
    disabled: bool,
    active_sessions: i64,
}

impl AccessPrincipalView {
    fn new(principal: principals::Principal, active_sessions: i64) -> Self {
        let disabled = principal.is_disabled();
        Self {
            id: principal.id,
            label: principal.label,
            permissions: principal.permissions.iter().map(|p| p.as_str()).collect(),
            created_at: principal.created_at.to_rfc3339(),
            last_used_at: principal.last_used_at.map(|ts| ts.to_rfc3339()),
            disabled,
            active_sessions,
        }
    }
}

#[derive(Serialize)]
pub(super) struct AccessPageView {
    principals: Vec<AccessPrincipalView>,
}

#[derive(Serialize)]
struct AccessCreatedView {
    message: String,
    job_ids: Vec<i64>,
    location: &'static str,
    principal: AccessPrincipalView,
    token: String,
}

/// Owner-only: list named admin principals and their active session count.
pub(super) async fn list(State(ws): State<Arc<WebState>>) -> WebResult<Json<AccessPageView>> {
    let now = Utc::now();
    let principals = ws
        .app
        .db
        .call(move |conn| {
            let mut views = Vec::new();
            for principal in principals::list(conn)? {
                let active_sessions = principals::active_session_count(conn, principal.id, now)?;
                views.push(AccessPrincipalView::new(principal, active_sessions));
            }
            Ok(views)
        })
        .await?;
    Ok(Json(AccessPageView { principals }))
}

fn form_permissions(form: &FormMap) -> crate::error::Result<Permissions> {
    let mut permissions =
        Permissions::parse(forms::field(form, "permissions").unwrap_or_default())?;
    // Also accept `perm_<name>=on` keys from a plain checkbox form.
    for (key, value) in form {
        let Some(name) = key.strip_prefix("perm_") else {
            continue;
        };
        if matches!(value.as_str(), "" | "0" | "false" | "off" | "no") {
            continue;
        }
        let permission = Permission::parse(name)
            .ok_or_else(|| Error::invalid(format!("Unknown admin permission: {name}")))?;
        permissions.insert(permission);
    }
    Ok(permissions)
}

fn form_admin_id(form: &FormMap) -> crate::error::Result<i64> {
    forms::field(form, "id")
        .and_then(|raw| raw.trim().parse::<i64>().ok())
        .filter(|id| *id > 0)
        .ok_or_else(|| Error::invalid("Choose an admin account"))
}

/// Owner-only admin-user management: create, disable, enable and revoke sessions.
/// The created token is returned once in this response and never stored or logged
/// in plaintext.
pub(super) async fn update(
    State(ws): State<Arc<WebState>>,
    auth: AdminAuth,
    Form(form): Form<FormMap>,
) -> WebResult<Response> {
    check_csrf(&auth, forms::field(&form, "csrf").unwrap_or_default())?;
    match forms::field(&form, "action").unwrap_or_default() {
        "create" => {
            let label = forms::field(&form, "label").unwrap_or_default().to_string();
            let permissions = form_permissions(&form)?;
            let created = ws
                .app
                .db
                .call(move |conn| principals::create(conn, &label, permissions))
                .await?;
            let principal = AccessPrincipalView::new(created.principal, 0);
            let message = format!("Created admin \"{}\"", principal.label);
            Ok(Json(AccessCreatedView {
                message,
                job_ids: Vec::new(),
                location: "/access",
                principal,
                token: created.token,
            })
            .into_response())
        }
        "disable" => {
            let id = form_admin_id(&form)?;
            let label = ws
                .app
                .db
                .call(move |conn| {
                    let principal = principals::get(conn, id)?
                        .ok_or_else(|| Error::NotFound(format!("admin principal {id}")))?;
                    principals::disable(conn, id)?;
                    Ok(principal.label)
                })
                .await?;
            Ok(action_result(
                "/access",
                &format!("Disabled admin \"{label}\" and revoked its sessions"),
            ))
        }
        "enable" => {
            let id = form_admin_id(&form)?;
            let label = ws
                .app
                .db
                .call(move |conn| {
                    let principal = principals::get(conn, id)?
                        .ok_or_else(|| Error::NotFound(format!("admin principal {id}")))?;
                    principals::enable(conn, id)?;
                    Ok(principal.label)
                })
                .await?;
            Ok(action_result(
                "/access",
                &format!("Enabled admin \"{label}\""),
            ))
        }
        "revoke" => {
            let id = form_admin_id(&form)?;
            let (label, count) = ws
                .app
                .db
                .call(move |conn| {
                    let principal = principals::get(conn, id)?
                        .ok_or_else(|| Error::NotFound(format!("admin principal {id}")))?;
                    let count = principals::revoke_sessions(conn, id)?;
                    Ok((principal.label, count))
                })
                .await?;
            let sessions = if count == 1 { "session" } else { "sessions" };
            Ok(action_result(
                "/access",
                &format!("Revoked {count} {sessions} for \"{label}\""),
            ))
        }
        "" => Err(Error::invalid("Missing access action").into()),
        other => Err(Error::invalid(format!("Unknown access action: {other}")).into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::principals::{Permission, Permissions};
    use crate::web::auth::AdminAuth;

    fn view() -> Access {
        Access::Permission(Permission::View)
    }

    fn perm(permission: Permission) -> Access {
        Access::Permission(permission)
    }

    #[test]
    fn sensitive_routes_are_mapped_to_the_central_permission_table() {
        for (method, path, expected) in [
            (Method::GET, "/api/v1/users", Access::Owner),
            (Method::POST, "/api/v1/users", Access::Owner),
            (Method::GET, "/api/v1/access", Access::Owner),
            (Method::POST, "/api/v1/access", Access::Owner),
            (Method::GET, "/api/v1/approval/model", Access::Owner),
            (Method::POST, "/api/v1/approval/retrain", Access::Owner),
            (Method::GET, "/users", Access::Owner),
            (Method::GET, "/access", Access::Owner),
            (
                Method::POST,
                "/api/v1/posts/7/rating-suggestion",
                perm(Permission::Curate),
            ),
            (Method::GET, "/api/v1/embeddings/search", view()),
            (Method::GET, "/api/v1/posts/7/similar", view()),
            (Method::POST, "/api/v1/posts", perm(Permission::Curate)),
            (Method::POST, "/api/v1/posts/7", perm(Permission::Curate)),
            (
                Method::POST,
                "/api/v1/posts/7/tags",
                perm(Permission::Curate),
            ),
            (
                Method::POST,
                "/api/v1/posts/7/media",
                perm(Permission::Curate),
            ),
            (
                Method::POST,
                "/api/v1/posts/7/tag-suggestions",
                perm(Permission::Curate),
            ),
            (
                Method::POST,
                "/api/v1/posts/7/queue",
                perm(Permission::Queue),
            ),
            (
                Method::POST,
                "/api/v1/queue/action",
                perm(Permission::Queue),
            ),
            (Method::POST, "/api/v1/publish", perm(Permission::Publish)),
            (
                Method::POST,
                "/api/v1/channels/7/flush",
                perm(Permission::Publish),
            ),
            (Method::POST, "/api/v1/channels", perm(Permission::Channels)),
            (
                Method::POST,
                "/api/v1/channels/7/edit",
                perm(Permission::Channels),
            ),
            (
                Method::POST,
                "/api/v1/channels/7/delete",
                perm(Permission::Channels),
            ),
            (
                Method::POST,
                "/api/v1/channels/7/schedule",
                perm(Permission::Channels),
            ),
            (
                Method::POST,
                "/api/v1/channels/7/preview",
                perm(Permission::Channels),
            ),
            (Method::POST, "/api/v1/import", perm(Permission::Import)),
            (Method::POST, "/api/v1/jobs/retry", perm(Permission::Import)),
            (
                Method::POST,
                "/api/v1/storage/drain",
                perm(Permission::Storage),
            ),
            (
                Method::POST,
                "/api/v1/storage/cleanup",
                perm(Permission::Storage),
            ),
            (
                Method::POST,
                "/api/v1/storage/prune",
                perm(Permission::Storage),
            ),
            (Method::POST, "/api/v1/settings", perm(Permission::Settings)),
            (Method::GET, "/api/v1/session", Access::Authenticated),
            (Method::POST, "/api/v1/logout", Access::Authenticated),
            (Method::GET, "/api/v1/login", Access::Public),
            (Method::POST, "/api/v1/login", Access::Public),
            (Method::POST, "/api/v1/app/session", Access::Public),
            (Method::POST, "/tg/webhook", Access::Public),
        ] {
            assert_eq!(
                requirement(&method, path),
                Some(expected),
                "{method} {path}"
            );
        }

        // Every concrete route family the router currently exposes is mapped,
        // plus the planned owner/curation/embeddings routes above.
        for (method, path) in [
            (Method::GET, "/api/v1/dashboard"),
            (Method::GET, "/api/v1/posts"),
            (Method::GET, "/api/v1/posts/new"),
            (Method::GET, "/api/v1/posts/cards"),
            (Method::GET, "/api/v1/posts/3/delete"),
            (Method::GET, "/api/v1/tags/autocomplete"),
            (Method::GET, "/api/v1/sources"),
            (Method::GET, "/api/v1/sources/3"),
            (Method::GET, "/api/v1/artists"),
            (Method::POST, "/api/v1/artists"),
            (Method::GET, "/api/v1/artists/3"),
            (Method::POST, "/api/v1/artists/3/profile"),
            (Method::POST, "/api/v1/artists/3/tags"),
            (Method::POST, "/api/v1/artists/3/watches"),
            (Method::POST, "/api/v1/artists/3/source-suggestions"),
            (Method::GET, "/api/v1/artists/3/merge"),
            (Method::POST, "/api/v1/artists/3/merge"),
            (Method::GET, "/api/v1/artists/3/accounts"),
            (Method::POST, "/api/v1/artists/3/accounts"),
            (Method::GET, "/api/v1/artist-merges"),
            (Method::POST, "/api/v1/artist-merges/merge"),
            (Method::POST, "/api/v1/artist-merges/dismiss"),
            (Method::POST, "/api/v1/artist-merges/restore"),
            (Method::GET, "/api/v1/watches"),
            (Method::POST, "/api/v1/watches"),
            (Method::POST, "/api/v1/watches/resolve"),
            (Method::POST, "/api/v1/watches/3/check"),
            (Method::POST, "/api/v1/watches/3/toggle"),
            (Method::POST, "/api/v1/watches/3/remove"),
            (Method::GET, "/api/v1/duplicates"),
            (Method::POST, "/api/v1/duplicates/dismiss"),
            (Method::POST, "/api/v1/duplicates/retry"),
            (Method::POST, "/api/v1/duplicates/reindex"),
            (Method::GET, "/api/v1/recurring"),
            (Method::POST, "/api/v1/recurring"),
            (Method::DELETE, "/api/v1/recurring"),
            (Method::GET, "/api/v1/channels"),
            (Method::GET, "/api/v1/channels/3/edit"),
            (Method::POST, "/api/v1/channels/3/template-preview"),
            (Method::GET, "/api/v1/channels/3/queue"),
            (Method::GET, "/api/v1/channels/3/queue/status"),
            (Method::GET, "/api/v1/channels/3/delete"),
            (Method::POST, "/api/v1/channels/3/delete"),
            (Method::GET, "/api/v1/channels/3/preview"),
            (Method::POST, "/api/v1/setup/queue"),
            (Method::GET, "/api/v1/storage/cleanup"),
            (Method::GET, "/api/v1/storage/prune"),
            (Method::GET, "/api/v1/storage/rejected-media"),
            (Method::GET, "/api/v1/jobs"),
            (Method::GET, "/api/v1/jobs/new"),
            (Method::GET, "/api/v1/jobs/3/status"),
            (Method::GET, "/api/v1/import"),
            (Method::GET, "/api/v1/settings"),
            (Method::GET, "/api/v1/settings/storage"),
            (Method::GET, "/api/v1/approval/model"),
            (Method::POST, "/api/v1/approval/retrain"),
            (Method::GET, "/api/v1/app/me"),
            (Method::GET, "/api/v1/app/browse"),
            (Method::GET, "/api/v1/app/browse/channels"),
            (Method::GET, "/api/status"),
            (Method::GET, "/thumb/abc"),
            (Method::GET, "/media/abc"),
            (Method::GET, "/browse-media/abc"),
            (Method::GET, "/healthz"),
            (Method::GET, "/metrics"),
            (Method::GET, "/admin-assets/assets/admin.js"),
            (Method::GET, "/"),
            (Method::POST, "/api/v1/posts/3/delete"),
            (Method::POST, "/api/v1/posts/3/tags"),
            (Method::POST, "/api/v1/posts/3/media"),
            (Method::POST, "/api/v1/posts/3/tag-suggestions"),
            (Method::POST, "/api/v1/posts/3/queue"),
            (Method::POST, "/api/v1/posts/3"),
            (Method::GET, "/api/v1/posts/3"),
            (Method::POST, "/api/v1/channels/3/edit"),
            (Method::POST, "/api/v1/channels/3/schedule"),
            (Method::POST, "/api/v1/channels/3/preview"),
            (Method::POST, "/api/v1/queue/action"),
            (Method::POST, "/api/v1/publish"),
            (Method::POST, "/api/v1/storage/drain"),
            (Method::POST, "/api/v1/storage/cleanup"),
            (Method::POST, "/api/v1/storage/prune"),
            (Method::POST, "/api/v1/storage/rejected-media"),
            (Method::POST, "/api/v1/jobs/retry"),
            (Method::POST, "/api/v1/import"),
            (Method::POST, "/api/v1/settings"),
            (Method::GET, "/login"),
            (Method::GET, "/posts"),
            (Method::GET, "/posts/new"),
            (Method::GET, "/posts/3"),
            (Method::GET, "/posts/3/delete"),
            (Method::GET, "/artists"),
            (Method::GET, "/artists/3"),
            (Method::GET, "/channels"),
            (Method::GET, "/channels/3/edit"),
            (Method::GET, "/channels/3/queue"),
            (Method::GET, "/channels/3/preview"),
            (Method::GET, "/channels/3/delete"),
            (Method::GET, "/jobs"),
            (Method::GET, "/import"),
            (Method::GET, "/duplicates"),
            (Method::GET, "/settings"),
            (Method::GET, "/users"),
            (Method::GET, "/access"),
            (Method::GET, "/app"),
            (Method::GET, "/app/posts/3"),
        ] {
            assert!(requirement(&method, path).is_some(), "{method} {path}");
        }
    }

    #[test]
    fn permission_checks_distinguish_scopes_and_owner() {
        let viewer = AdminAuth::test_principal(false, Permissions::parse("view").unwrap());
        let curator = AdminAuth::test_principal(false, Permissions::parse("view,curate").unwrap());
        let owner = AdminAuth::test_principal(true, Permissions::NONE);
        assert!(allows(requirement(&Method::GET, "/api/v1/posts"), &viewer));
        assert!(!allows(
            requirement(&Method::POST, "/api/v1/posts"),
            &viewer
        ));
        assert!(allows(
            requirement(&Method::POST, "/api/v1/posts"),
            &curator
        ));
        assert!(!allows(
            requirement(&Method::POST, "/api/v1/import"),
            &curator
        ));
        assert!(allows(requirement(&Method::GET, "/api/v1/access"), &owner));
        assert!(!allows(
            requirement(&Method::GET, "/api/v1/access"),
            &curator
        ));
        assert!(!allows(
            requirement(&Method::POST, "/api/v1/users"),
            &curator
        ));
        assert!(!allows(
            requirement(&Method::GET, "/api/v1/approval/model"),
            &curator
        ));
        assert!(!allows(
            requirement(&Method::POST, "/api/v1/approval/retrain"),
            &curator
        ));
        assert!(allows(
            requirement(&Method::GET, "/api/v1/approval/model"),
            &owner
        ));
        assert!(allows(
            requirement(&Method::POST, "/api/v1/approval/retrain"),
            &owner
        ));
        assert!(allows(
            requirement(&Method::GET, "/api/v1/session"),
            &AdminAuth::test_principal(false, Permissions::NONE)
        ));
        assert!(allows(
            requirement(&Method::GET, "/api/v1/login"),
            &AdminAuth::test_principal(false, Permissions::NONE)
        ));
        assert!(!allows(
            requirement(&Method::POST, "/api/v1/unknown"),
            &curator
        ));
        assert!(allows(
            requirement(&Method::POST, "/api/v1/unknown"),
            &owner
        ));
        assert!(!allows(
            effective_requirement(&Method::GET, "/some-page"),
            &AdminAuth::test_principal(false, Permissions::NONE)
        ));
        assert!(allows(
            effective_requirement(&Method::GET, "/some-page"),
            &viewer
        ));
    }

    #[test]
    fn path_patterns_match_dynamic_segments_and_wildcards() {
        assert!(path_matches("/api/v1/posts/{id}", "/api/v1/posts/42"));
        assert!(!path_matches("/api/v1/posts/{id}", "/api/v1/posts/42/edit"));
        assert!(!path_matches("/api/v1/posts/{id}", "/api/v1/posts/"));
        assert!(path_matches("/app/*", "/app"));
        assert!(path_matches("/app/*", "/app/posts/1"));
        assert!(!path_matches("/app/*", "/apps"));
        assert!(method_matches("GET", &Method::HEAD));
        assert!(!method_matches("GET", &Method::POST));
        assert_eq!(requirement(&Method::GET, "/api/v1/posts/new"), Some(view()));
        assert_eq!(requirement(&Method::GET, "/api/v1/posts/7"), Some(view()));
    }
}
