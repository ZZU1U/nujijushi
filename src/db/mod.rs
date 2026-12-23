//! Database access: one connection behind a mutex, sync helpers plus an async wrapper.
//!
//! The backend is chosen from `[database] url` (SQLite by default). Every query
//! goes through [`sql::Connection`], which compiles the SQLite-flavoured SQL of
//! this crate for the live dialect. SQLite-only features (schema migrations,
//! `merge`, tests that inspect the file) use [`Db::with_sqlite`].

pub mod approval_models;
pub mod archive;
pub(crate) mod artists;
pub(crate) mod browse;
pub mod channels;
pub(crate) mod cleanup;
pub mod duplicates;
pub mod embeddings;
pub mod jobs;
#[cfg(test)]
mod live_tests;
pub mod media_merges;
pub mod merge;
pub mod migrate;
pub mod mirrors;
pub mod posts;
pub mod principals;
pub mod prune;
pub(crate) mod prune_batch;
pub mod queue;
pub mod queue_alerts;
pub mod rating_suggestions;
pub mod recurring;
pub mod reputation;
pub mod review_decisions;
pub mod source_posts;
pub mod sql;
pub mod tag_suggestions;
pub mod tags;
pub mod usage;
pub mod users;
pub mod watches;

use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::config::DatabaseUrl;
use crate::error::{Error, Result};

pub use sql::Dialect;

#[derive(Clone)]
pub struct Db {
    inner: Arc<Mutex<sql::Backend>>,
    dialect: Dialect,
    label: Arc<str>,
}

impl Db {
    /// Open a SQLite file. Tests and SQLite-only tooling use this directly;
    /// the application goes through [`Db::connect`].
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let backend = sql::Backend::sqlite(&path)?;
        Self::from_backend(backend, path.display().to_string())
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::from_backend(sql::Backend::sqlite_in_memory()?, ":memory:".to_string())
    }

    /// Open the database named by the configuration.
    pub fn connect(target: &DatabaseUrl) -> Result<Self> {
        match target {
            DatabaseUrl::Sqlite(path) => {
                let backend = sql::Backend::sqlite(path)?;
                Self::from_backend(backend, path.display().to_string())
            }
            DatabaseUrl::Postgres(url) => {
                Self::from_backend(sql::Backend::postgres(url)?, target.label())
            }
            DatabaseUrl::MySql(url) => {
                Self::from_backend(sql::Backend::mysql(url)?, target.label())
            }
        }
    }

    fn from_backend(mut backend: sql::Backend, label: String) -> Result<Self> {
        let dialect = backend.dialect();
        match &mut backend {
            sql::Backend::Sqlite(conn) => {
                migrate::migrate(conn)?;
            }
            _ => {
                migrate::migrate_server(&mut backend)?;
            }
        }
        Ok(Self {
            inner: Arc::new(Mutex::new(backend)),
            dialect,
            label: Arc::from(label),
        })
    }

    /// Human-readable database name, with credentials removed.
    pub fn label(&self) -> &str {
        &self.label
    }

    pub fn dialect(&self) -> Dialect {
        self.dialect
    }

    /// Synchronous access. Never held across an await point.
    pub fn with<T>(&self, f: impl FnOnce(&mut sql::Connection<'_>) -> Result<T>) -> Result<T> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| Error::other("db mutex poisoned"))?;
        let mut conn = sql::Connection::new(&mut guard);
        f(&mut conn)
    }

    /// Blocking access from async code (runs on the blocking pool).
    pub async fn call<T, F>(&self, f: F) -> Result<T>
    where
        F: FnOnce(&mut sql::Connection<'_>) -> Result<T> + Send + 'static,
        T: Send + 'static,
    {
        let inner = Arc::clone(&self.inner);
        tokio::task::spawn_blocking(move || {
            let mut guard = inner
                .lock()
                .map_err(|_| Error::other("db mutex poisoned"))?;
            let mut conn = sql::Connection::new(&mut guard);
            f(&mut conn)
        })
        .await?
    }

    /// Raw SQLite access for the SQLite-only features (`merge`, schema
    /// migrations). Fails when the application is configured for a server
    /// backend.
    pub fn with_sqlite<T>(
        &self,
        f: impl FnOnce(&mut rusqlite::Connection) -> Result<T>,
    ) -> Result<T> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| Error::other("db mutex poisoned"))?;
        match &mut *guard {
            sql::Backend::Sqlite(conn) => f(conn),
            _ => Err(Error::config(
                "this command only supports the SQLite database backend",
            )),
        }
    }

    pub fn schema_version(&self) -> Result<i64> {
        match self.dialect {
            Dialect::Sqlite => self.with_sqlite(|conn| migrate::schema_version(conn)),
            _ => self.with(migrate::server_schema_version),
        }
    }

    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        self.with(|conn| setting(conn, key))
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.with(|conn| {
            let key_column = conn.dialect().quote("key");
            conn.execute(
                &format!(
                    "INSERT INTO settings ({key_column}, value) VALUES (?1, ?2)
                     ON CONFLICT ({key_column}) DO UPDATE SET value = excluded.value"
                ),
                crate::params![key, value],
            )?;
            Ok(())
        })
    }
}

/// Test-only bridge: run facade queries against a raw SQLite connection that a
/// migration test assembled by hand.
#[cfg(test)]
pub fn with_conn<T>(
    conn: &mut rusqlite::Connection,
    f: impl FnOnce(&mut sql::Connection<'_>) -> Result<T>,
) -> Result<T> {
    let placeholder = rusqlite::Connection::open_in_memory()?;
    let real = std::mem::replace(conn, placeholder);
    let mut backend = sql::Backend::Sqlite(real);
    let result = {
        let mut facade = sql::Connection::new(&mut backend);
        f(&mut facade)
    };
    if let sql::Backend::Sqlite(real) = backend {
        *conn = real;
    }
    result
}

pub fn setting(conn: &sql::Connection<'_>, key: &str) -> Result<Option<String>> {
    use crate::db::sql::OptionalExtension;
    let key_column = conn.dialect().quote("key");
    conn.query_row(
        &format!("SELECT value FROM settings WHERE {key_column} = ?1"),
        [key],
        |row| row.get(0),
    )
    .optional()
}

// --- shared row helpers (timestamps are stored as RFC3339 TEXT) ---

use chrono::{DateTime, Utc};

pub fn set_web_queue_default(
    conn: &sql::Connection<'_>,
    channel: Option<&crate::model::Channel>,
) -> Result<()> {
    let value = channel
        .map(|c| format!("{}:{}", c.id, fmt_ts(c.created_at)))
        .unwrap_or_default();
    let key_column = conn.dialect().quote("key");
    conn.execute(
        &format!(
            "INSERT INTO settings ({key_column}, value) VALUES ('web.default_queue_channel', ?1)
             ON CONFLICT ({key_column}) DO UPDATE SET value = excluded.value"
        ),
        [value],
    )?;
    Ok(())
}

pub fn web_queue_default(
    conn: &sql::Connection<'_>,
    channels: &[crate::model::Channel],
) -> Result<Option<i64>> {
    let saved = setting(conn, "web.default_queue_channel")?;
    Ok(channels
        .iter()
        .find(|c| saved.as_deref() == Some(format!("{}:{}", c.id, fmt_ts(c.created_at)).as_str()))
        .map(|c| c.id))
}

pub fn fmt_ts(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339()
}

pub fn fmt_ts_opt(dt: Option<DateTime<Utc>>) -> Option<String> {
    dt.map(fmt_ts)
}

pub fn parse_ts(raw: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw)
        .map(|dt| dt.with_timezone(&Utc))
        .ok()
}

pub fn get_ts(row: &sql::Row, col: &str) -> Result<Option<DateTime<Utc>>> {
    let raw: Option<String> = row.get(col)?;
    Ok(raw.as_deref().and_then(parse_ts))
}

pub fn get_ts_required(row: &sql::Row, col: &str) -> Result<DateTime<Utc>> {
    let raw: String = row.get(col)?;
    parse_ts(&raw).ok_or_else(|| Error::DbType(format!("bad timestamp in {col}: {raw}")))
}

pub fn get_bool(row: &sql::Row, col: &str) -> Result<bool> {
    let raw: Option<i64> = row.get(col)?;
    Ok(raw.unwrap_or(0) != 0)
}

/// Run a batch of writes atomically: any `?` inside `f` rolls the whole batch
/// back, so a bulk action never leaves half of it applied.
pub fn transaction<T>(
    conn: &mut sql::Connection<'_>,
    f: impl FnOnce(&sql::Connection<'_>) -> Result<T>,
) -> Result<T> {
    let tx = conn.transaction()?;
    let out = f(&tx)?;
    tx.commit()?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Channel;

    #[test]
    fn a_failing_batch_rolls_back_completely() {
        let db = Db::open_in_memory().unwrap();
        let channel = Channel::new("Night", "@night");
        let result: Result<()> = db.with(|conn| {
            transaction(conn, |conn| {
                channels::insert(conn, &channel)?;
                // same @username: violates the unique index, so the batch fails
                channels::insert(conn, &channel)?;
                Ok(())
            })
        });
        assert!(result.is_err(), "the duplicate insert must fail");
        assert!(
            db.with(|conn| channels::list(conn)).unwrap().is_empty(),
            "the first insert has to be rolled back with the batch"
        );
    }

    #[test]
    fn a_batch_commits_when_every_write_succeeds() {
        let db = Db::open_in_memory().unwrap();
        db.with(|conn| {
            transaction(conn, |conn| {
                channels::insert(conn, &Channel::new("A", "@a"))?;
                channels::insert(conn, &Channel::new("B", "@b"))?;
                Ok(())
            })
        })
        .unwrap();
        assert_eq!(db.with(|conn| channels::list(conn)).unwrap().len(), 2);
    }

    #[test]
    fn settings_round_trip_through_the_dialect_layer() {
        let db = Db::open_in_memory().unwrap();
        db.set_setting("k", "v").unwrap();
        assert_eq!(db.setting("k").unwrap().as_deref(), Some("v"));
    }
}
