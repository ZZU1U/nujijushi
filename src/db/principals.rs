//! Named admin principals, their hashed tokens, permissions and server sessions.

use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, Duration, Utc};
use rand::RngCore;

use crate::db::sql::{Connection, OptionalExtension, Row, params};
use crate::error::{Error, Result};

use super::{fmt_ts, get_ts, get_ts_required, parse_ts};

/// How long a named-admin login session stays valid without activity.
pub const SESSION_TTL_DAYS: i64 = 30;
/// Cookie `Max-Age` for a named-admin login session.
pub const SESSION_TTL_SECS: i64 = SESSION_TTL_DAYS * 24 * 60 * 60;
/// Labels are shown in audit rows and the admin shell.
pub const MAX_LABEL_CHARS: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Permission {
    View,
    Import,
    Curate,
    Queue,
    Publish,
    Channels,
    Storage,
    Settings,
}

impl Permission {
    /// Canonical display and serialization order.
    pub const ALL: [Self; 8] = [
        Self::View,
        Self::Import,
        Self::Curate,
        Self::Queue,
        Self::Publish,
        Self::Channels,
        Self::Storage,
        Self::Settings,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::View => "view",
            Self::Import => "import",
            Self::Curate => "curate",
            Self::Queue => "queue",
            Self::Publish => "publish",
            Self::Channels => "channels",
            Self::Storage => "storage",
            Self::Settings => "settings",
        }
    }

    /// Parse one permission name, case-insensitively, with surrounding spaces ignored.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "view" => Some(Self::View),
            "import" => Some(Self::Import),
            "curate" => Some(Self::Curate),
            "queue" => Some(Self::Queue),
            "publish" => Some(Self::Publish),
            "channels" => Some(Self::Channels),
            "storage" => Some(Self::Storage),
            "settings" => Some(Self::Settings),
            _ => None,
        }
    }

    const fn bit(self) -> u8 {
        1 << (self as u8)
    }
}

impl fmt::Display for Permission {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Permission {
    type Err = Error;

    fn from_str(raw: &str) -> Result<Self> {
        Self::parse(raw).ok_or_else(|| Error::invalid(format!("Unknown admin permission: {raw}")))
    }
}

/// A set of admin permissions backed by one bit per [`Permission`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Permissions(u8);

impl Permissions {
    pub const NONE: Self = Self(0);
    pub const ALL: Self = Self(0b1111_1111);

    pub const fn contains(self, permission: Permission) -> bool {
        self.0 & permission.bit() != 0
    }

    pub const fn has(self, permission: Permission) -> bool {
        self.contains(permission)
    }

    pub fn insert(&mut self, permission: Permission) {
        self.0 |= permission.bit();
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Iterate set permissions in canonical display order.
    pub fn iter(self) -> impl Iterator<Item = Permission> {
        Permission::ALL
            .into_iter()
            .filter(move |permission| self.contains(*permission))
    }

    /// Parse a comma-separated permission list, rejecting unknown or empty entries.
    pub fn parse(raw: &str) -> Result<Self> {
        let mut permissions = Self::NONE;
        if raw.trim().is_empty() {
            return Ok(permissions);
        }
        for name in raw.split(',') {
            let name = name.trim();
            if name.is_empty() {
                return Err(Error::invalid("Empty permission in admin permissions"));
            }
            let permission = Permission::parse(name)
                .ok_or_else(|| Error::invalid(format!("Unknown admin permission: {name}")))?;
            permissions.insert(permission);
        }
        Ok(permissions)
    }

    /// Tolerate stale rows: known names are kept, unknown names are ignored.
    fn parse_stored(raw: &str) -> Self {
        let mut permissions = Self::NONE;
        for name in raw.split(',') {
            if let Some(permission) = Permission::parse(name) {
                permissions.insert(permission);
            }
        }
        permissions
    }
}

impl fmt::Display for Permissions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&str> = self.iter().map(Permission::as_str).collect();
        f.write_str(&names.join(","))
    }
}

impl FromStr for Permissions {
    type Err = Error;

    fn from_str(raw: &str) -> Result<Self> {
        Self::parse(raw)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Principal {
    pub id: i64,
    pub label: String,
    pub permissions: Permissions,
    pub created_at: DateTime<Utc>,
    pub disabled_at: Option<DateTime<Utc>>,
    pub last_used_at: Option<DateTime<Utc>>,
}

impl Principal {
    pub fn is_disabled(&self) -> bool {
        self.disabled_at.is_some()
    }

    pub fn is_active(&self) -> bool {
        self.disabled_at.is_none()
    }

    pub fn has(&self, permission: Permission) -> bool {
        self.permissions.contains(permission)
    }
}

/// A newly created principal. The plaintext token is only present here and is
/// never stored in the database.
#[derive(Clone)]
pub struct CreatedPrincipal {
    pub principal: Principal,
    pub token: String,
}

impl fmt::Debug for CreatedPrincipal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CreatedPrincipal")
            .field("principal", &self.principal)
            .field("token", &"[redacted]")
            .finish()
    }
}

/// One new server-side session. The plaintext cookie token is only present here.
#[derive(Clone)]
pub struct SessionCredentials {
    pub token: String,
    pub csrf: String,
    pub expires_at: DateTime<Utc>,
}

impl fmt::Debug for SessionCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionCredentials")
            .field("token", &"[redacted]")
            .field("csrf", &"[redacted]")
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

/// An authenticated named-admin session, including the current principal state.
#[derive(Debug, Clone)]
pub struct SessionPrincipal {
    pub session_hash: String,
    pub principal: Principal,
    pub csrf: String,
    pub expires_at: DateTime<Utc>,
}

const COLUMNS: &str = "id, label, permissions, created_at, disabled_at, last_used_at";

/// Hash a bearer or session token for storage and lookup. The plaintext is
/// never persisted and should never be logged.
pub fn hash_token(token: &str) -> String {
    blake3::hash(token.as_bytes()).to_hex().to_string()
}

fn random_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn normalize_label(raw: &str) -> Result<String> {
    let label = raw.trim();
    if label.is_empty() {
        return Err(Error::invalid("Admin label must not be empty"));
    }
    if label.chars().count() > MAX_LABEL_CHARS {
        return Err(Error::invalid(format!(
            "Admin label must be at most {MAX_LABEL_CHARS} characters"
        )));
    }
    if label.chars().any(char::is_control) {
        return Err(Error::invalid("Admin label contains control characters"));
    }
    Ok(label.to_string())
}

fn from_row(row: &Row) -> Result<Principal> {
    let permissions_raw: String = row.get("permissions")?;
    Ok(Principal {
        id: row.get("id")?,
        label: row.get("label")?,
        permissions: Permissions::parse_stored(&permissions_raw),
        created_at: get_ts_required(row, "created_at")?,
        disabled_at: get_ts(row, "disabled_at")?,
        last_used_at: get_ts(row, "last_used_at")?,
    })
}

/// Create a named admin and return its one-time plaintext token as well.
pub fn create(
    conn: &Connection,
    label: &str,
    permissions: Permissions,
) -> Result<CreatedPrincipal> {
    let label = normalize_label(label)?;
    let token = random_token();
    let token_hash = hash_token(&token);
    let now = Utc::now();
    let id = conn.insert_returning_id(
        "INSERT INTO admin_principals (label, token_hash, permissions, created_at)
         VALUES (?1, ?2, ?3, ?4) RETURNING id",
        params![label, token_hash, permissions.to_string(), fmt_ts(now)],
    )?;
    Ok(CreatedPrincipal {
        principal: Principal {
            id,
            label,
            permissions,
            created_at: now,
            disabled_at: None,
            last_used_at: None,
        },
        token,
    })
}

pub fn get(conn: &Connection, id: i64) -> Result<Option<Principal>> {
    conn.query_row(
        &format!("SELECT {COLUMNS} FROM admin_principals WHERE id = ?1"),
        [id],
        from_row,
    )
    .optional()
}

pub fn list(conn: &Connection) -> Result<Vec<Principal>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM admin_principals ORDER BY id"
    ))?;
    let rows = stmt.query_map([], from_row)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

fn get_active_by_hash(conn: &Connection, token_hash: &str) -> Result<Option<Principal>> {
    conn.query_row(
        &format!(
            "SELECT {COLUMNS} FROM admin_principals
             WHERE token_hash = ?1 AND disabled_at IS NULL"
        ),
        [token_hash],
        from_row,
    )
    .optional()
}

/// Authenticate a named principal by the blake3 hash of its token.
/// Updates `last_used_at` on success; disabled principals never authenticate.
pub fn authenticate_hash(
    conn: &Connection,
    token_hash: &str,
    now: DateTime<Utc>,
) -> Result<Option<Principal>> {
    let Some(mut principal) = get_active_by_hash(conn, token_hash)? else {
        return Ok(None);
    };
    conn.execute(
        "UPDATE admin_principals SET last_used_at = ?1 WHERE id = ?2",
        params![fmt_ts(now), principal.id],
    )?;
    principal.last_used_at = Some(now);
    Ok(Some(principal))
}

/// Convenience wrapper that hashes a plaintext token and authenticates it.
pub fn authenticate(
    conn: &Connection,
    token: &str,
    now: DateTime<Utc>,
) -> Result<Option<Principal>> {
    if token.is_empty() {
        return Ok(None);
    }
    authenticate_hash(conn, &hash_token(token), now)
}

pub fn update(conn: &Connection, id: i64, label: &str, permissions: Permissions) -> Result<bool> {
    let label = normalize_label(label)?;
    let changed = conn.execute(
        "UPDATE admin_principals SET label = ?1, permissions = ?2 WHERE id = ?3",
        params![label, permissions.to_string(), id],
    )?;
    Ok(changed > 0)
}

pub fn set_label(conn: &Connection, id: i64, label: &str) -> Result<bool> {
    let label = normalize_label(label)?;
    Ok(conn.execute(
        "UPDATE admin_principals SET label = ?1 WHERE id = ?2",
        params![label, id],
    )? > 0)
}

pub fn set_permissions(conn: &Connection, id: i64, permissions: Permissions) -> Result<bool> {
    Ok(conn.execute(
        "UPDATE admin_principals SET permissions = ?1 WHERE id = ?2",
        params![permissions.to_string(), id],
    )? > 0)
}

/// Disable or re-enable a principal. Disabling deletes its sessions in the
/// same transaction, so old cookies cannot come back after a later enable.
pub fn set_disabled(conn: &Connection, id: i64, disabled: bool) -> Result<bool> {
    if disabled {
        let tx = conn.transaction()?;
        let changed = tx.execute(
            "UPDATE admin_principals SET disabled_at = ?1
             WHERE id = ?2 AND disabled_at IS NULL",
            params![fmt_ts(Utc::now()), id],
        )?;
        tx.execute(
            "DELETE FROM admin_sessions WHERE principal_id = ?1",
            params![id],
        )?;
        tx.commit()?;
        Ok(changed > 0)
    } else {
        Ok(conn.execute(
            "UPDATE admin_principals SET disabled_at = NULL
             WHERE id = ?1 AND disabled_at IS NOT NULL",
            params![id],
        )? > 0)
    }
}

pub fn disable(conn: &Connection, id: i64) -> Result<bool> {
    set_disabled(conn, id, true)
}

pub fn enable(conn: &Connection, id: i64) -> Result<bool> {
    set_disabled(conn, id, false)
}

/// Delete a principal and every session belonging to it.
pub fn delete(conn: &Connection, id: i64) -> Result<bool> {
    let tx = conn.transaction()?;
    tx.execute(
        "DELETE FROM admin_sessions WHERE principal_id = ?1",
        params![id],
    )?;
    let changed = tx.execute("DELETE FROM admin_principals WHERE id = ?1", params![id])?;
    tx.commit()?;
    Ok(changed > 0)
}

/// Start a 30-day server-side session for an active named principal.
pub fn create_session(
    conn: &Connection,
    principal_id: i64,
    now: DateTime<Utc>,
) -> Result<SessionCredentials> {
    let Some(principal) = get(conn, principal_id)? else {
        return Err(Error::NotFound(format!("admin principal {principal_id}")));
    };
    if principal.disabled_at.is_some() {
        return Err(Error::invalid("Admin account is disabled"));
    }
    let token = random_token();
    let session_hash = hash_token(&token);
    let csrf = format!("csrf:{}", random_token());
    let expires_at = now + Duration::days(SESSION_TTL_DAYS);
    conn.execute(
        "INSERT INTO admin_sessions (session_hash, principal_id, csrf, created_at, expires_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            session_hash,
            principal_id,
            csrf,
            fmt_ts(now),
            fmt_ts(expires_at)
        ],
    )?;
    Ok(SessionCredentials {
        token,
        csrf,
        expires_at,
    })
}

fn session_from_row(row: &Row) -> Result<SessionPrincipal> {
    let permissions_raw: String = row.get("permissions")?;
    Ok(SessionPrincipal {
        session_hash: row.get("session_hash")?,
        csrf: row.get("csrf")?,
        expires_at: get_ts_required(row, "expires_at")?,
        principal: Principal {
            id: row.get("id")?,
            label: row.get("label")?,
            permissions: Permissions::parse_stored(&permissions_raw),
            created_at: get_ts_required(row, "created_at")?,
            disabled_at: get_ts(row, "disabled_at")?,
            last_used_at: get_ts(row, "last_used_at")?,
        },
    })
}

/// Resolve a session cookie token to its active, unexpired principal.
/// Revoked sessions and disabled principals return `None` immediately.
pub fn lookup_session(
    conn: &Connection,
    token: &str,
    now: DateTime<Utc>,
) -> Result<Option<SessionPrincipal>> {
    if token.is_empty() {
        return Ok(None);
    }
    let session_hash = hash_token(token);
    let session = conn
        .query_row(
            "SELECT s.session_hash, s.csrf, s.expires_at,
                    p.id, p.label, p.permissions, p.created_at, p.disabled_at, p.last_used_at
             FROM admin_sessions s
             JOIN admin_principals p ON p.id = s.principal_id
             WHERE s.session_hash = ?1 AND p.disabled_at IS NULL",
            [session_hash],
            session_from_row,
        )
        .optional()?;
    Ok(session.filter(|session| session.expires_at > now))
}

/// Extend an active session's 30-day expiry and record principal activity.
pub fn touch_session(conn: &Connection, token: &str, now: DateTime<Utc>) -> Result<bool> {
    let Some(session) = lookup_session(conn, token, now)? else {
        return Ok(false);
    };
    let expires_at = now + Duration::days(SESSION_TTL_DAYS);
    let changed = conn.execute(
        "UPDATE admin_sessions SET expires_at = ?1 WHERE session_hash = ?2",
        params![fmt_ts(expires_at), session.session_hash],
    )?;
    if changed > 0 {
        conn.execute(
            "UPDATE admin_principals SET last_used_at = ?1 WHERE id = ?2",
            params![fmt_ts(now), session.principal.id],
        )?;
    }
    Ok(changed > 0)
}

/// Revoke one session cookie token.
pub fn delete_session(conn: &Connection, token: &str) -> Result<bool> {
    if token.is_empty() {
        return Ok(false);
    }
    let session_hash = hash_token(token);
    Ok(conn.execute(
        "DELETE FROM admin_sessions WHERE session_hash = ?1",
        params![session_hash],
    )? > 0)
}

/// Revoke every session of one principal.
pub fn revoke_sessions(conn: &Connection, principal_id: i64) -> Result<usize> {
    conn.execute(
        "DELETE FROM admin_sessions WHERE principal_id = ?1",
        params![principal_id],
    )
}

pub fn delete_sessions_for_principal(conn: &Connection, principal_id: i64) -> Result<usize> {
    revoke_sessions(conn, principal_id)
}

/// Count unexpired sessions for a principal, for the admin-user list.
pub fn active_session_count(
    conn: &Connection,
    principal_id: i64,
    now: DateTime<Utc>,
) -> Result<i64> {
    let mut stmt = conn.prepare("SELECT expires_at FROM admin_sessions WHERE principal_id = ?1")?;
    let rows = stmt.query_map([principal_id], |row| row.get::<_, String>("expires_at"))?;
    let mut count = 0;
    for raw in rows {
        if parse_ts(&raw?).is_some_and(|expires| expires > now) {
            count += 1;
        }
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(raw: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(raw)
            .unwrap()
            .with_timezone(&Utc)
    }

    #[test]
    fn permissions_parse_display_and_check() {
        let mut permissions = Permissions::parse("curate, view ,view").unwrap();
        assert_eq!(permissions.to_string(), "view,curate");
        assert!(permissions.contains(Permission::View));
        assert!(permissions.contains(Permission::Curate));
        assert!(!permissions.contains(Permission::Publish));
        assert_eq!(Permissions::parse("").unwrap(), Permissions::NONE);
        assert_eq!(Permissions::ALL.iter().count(), Permission::ALL.len());
        assert_eq!(
            Permissions::ALL.to_string(),
            "view,import,curate,queue,publish,channels,storage,settings"
        );
        permissions.insert(Permission::Publish);
        assert!(permissions.has(Permission::Publish));
        assert!(Permissions::parse("view,unknown").is_err());
        assert!(Permissions::parse("view,,curate").is_err());
        assert_eq!(Permission::parse("SETTINGS"), Some(Permission::Settings));
        assert_eq!("queue".parse::<Permission>().unwrap().as_str(), "queue");
    }

    #[test]
    fn crud_stores_only_a_hash_and_uses_the_token_once() {
        let db = crate::db::Db::open_in_memory().unwrap();
        db.with(|conn| {
            let created = create(conn, "  Editor  ", Permissions::parse("view,curate")?)?;
            assert_eq!(created.principal.label, "Editor");
            assert_eq!(created.principal.permissions.to_string(), "view,curate");
            assert!(!created.principal.is_disabled());
            assert_eq!(created.token.len(), 64);
            assert!(created.token.chars().all(|c| c.is_ascii_hexdigit()));
            assert!(!format!("{created:?}").contains(&created.token));
            let raw: String = conn.query_row(
                "SELECT token_hash FROM admin_principals WHERE id = ?1",
                [created.principal.id],
                |row| row.get(0),
            )?;
            assert_eq!(raw, hash_token(&created.token));
            assert_ne!(raw, created.token);

            let listed = list(conn)?;
            assert_eq!(listed.len(), 1);
            assert_eq!(listed[0], created.principal);
            assert_eq!(
                get(conn, created.principal.id)?,
                Some(created.principal.clone())
            );

            assert!(authenticate(conn, "wrong", Utc::now())?.is_none());
            let now = at("2026-01-02T03:04:05Z");
            let authenticated = authenticate(conn, &created.token, now)?.unwrap();
            assert_eq!(authenticated.id, created.principal.id);
            assert_eq!(authenticated.last_used_at, Some(now));
            assert_eq!(
                get(conn, created.principal.id)?.unwrap().last_used_at,
                Some(now)
            );

            assert!(update(
                conn,
                created.principal.id,
                "Curator",
                Permissions::ALL
            )?);
            let updated = get(conn, created.principal.id)?.unwrap();
            assert_eq!(updated.label, "Curator");
            assert_eq!(updated.permissions, Permissions::ALL);
            assert!(set_label(conn, created.principal.id, "Lead")?);
            assert!(set_permissions(
                conn,
                created.principal.id,
                Permissions::parse("view")?
            )?);
            assert_eq!(get(conn, created.principal.id)?.unwrap().label, "Lead");
            assert_eq!(
                get(conn, created.principal.id)?
                    .unwrap()
                    .permissions
                    .to_string(),
                "view"
            );

            assert!(create(conn, " ", Permissions::NONE).is_err());
            assert!(create(conn, &"x".repeat(MAX_LABEL_CHARS + 1), Permissions::NONE).is_err());
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn sessions_are_hashed_expire_slide_and_revoke() {
        let db = crate::db::Db::open_in_memory().unwrap();
        db.with(|conn| {
            let created = create(conn, "Moderator", Permissions::parse("view,curate")?)?;
            let id = created.principal.id;
            let start = at("2026-01-01T00:00:00Z");
            let credentials = create_session(conn, id, start)?;
            assert_eq!(
                credentials.expires_at,
                start + Duration::days(SESSION_TTL_DAYS)
            );
            assert_eq!(credentials.token.len(), 64);
            assert!(credentials.csrf.starts_with("csrf:"));
            assert!(!format!("{credentials:?}").contains(&credentials.token));
            let stored: String = conn.query_row(
                "SELECT session_hash FROM admin_sessions LIMIT 1",
                [],
                |row| row.get(0),
            )?;
            assert_eq!(stored, hash_token(&credentials.token));
            assert_ne!(stored, credentials.token);

            let found = lookup_session(conn, &credentials.token, start)?.unwrap();
            assert_eq!(found.principal.id, id);
            assert_eq!(found.principal.label, "Moderator");
            assert_eq!(found.csrf, credentials.csrf);
            assert_eq!(found.principal.permissions.to_string(), "view,curate");

            assert!(lookup_session(conn, "wrong", start)?.is_none());
            assert!(
                lookup_session(
                    conn,
                    &credentials.token,
                    start + Duration::days(30) + Duration::seconds(1)
                )?
                .is_none()
            );
            assert_eq!(active_session_count(conn, id, start)?, 1);
            assert_eq!(
                active_session_count(conn, id, start + Duration::days(31))?,
                0
            );

            let later = start + Duration::days(20);
            assert!(touch_session(conn, &credentials.token, later)?);
            assert!(
                lookup_session(conn, &credentials.token, start + Duration::days(40))?.is_some()
            );
            assert_eq!(get(conn, id)?.unwrap().last_used_at, Some(later));

            assert!(delete_session(conn, &credentials.token)?);
            assert!(!delete_session(conn, &credentials.token)?);
            assert!(lookup_session(conn, &credentials.token, later)?.is_none());
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn disabling_or_revoking_stops_authentication_immediately() {
        let db = crate::db::Db::open_in_memory().unwrap();
        db.with(|conn| {
            let created = create(conn, "Limited", Permissions::parse("view")?)?;
            let id = created.principal.id;
            let now = Utc::now();
            let first = create_session(conn, id, now)?;
            let second = create_session(conn, id, now)?;
            assert!(lookup_session(conn, &first.token, now)?.is_some());
            assert!(revoke_sessions(conn, id)? == 2);
            assert!(lookup_session(conn, &first.token, now)?.is_none());
            assert!(lookup_session(conn, &second.token, now)?.is_none());

            let third = create_session(conn, id, now)?;
            assert!(disable(conn, id)?);
            assert!(get(conn, id)?.unwrap().is_disabled());
            assert!(authenticate(conn, &created.token, now)?.is_none());
            assert!(lookup_session(conn, &third.token, now)?.is_none());
            assert!(create_session(conn, id, now).is_err());
            assert!(enable(conn, id)?);
            assert!(authenticate(conn, &created.token, now)?.is_some());
            assert!(lookup_session(conn, &third.token, now)?.is_none());
            let fourth = create_session(conn, id, now)?;
            assert!(delete(conn, id)?);
            assert!(get(conn, id)?.is_none());
            assert!(lookup_session(conn, &fourth.token, now)?.is_none());
            Ok(())
        })
        .unwrap();
    }
}
