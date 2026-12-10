//! Serialize server upgrades across processes before reading the schema version.

use crate::db::sql::{Backend, Dialect};
use crate::error::{Error, Result};

pub(super) fn with_lock<T>(
    backend: &mut Backend,
    migrate: impl FnOnce(&mut Backend) -> Result<T>,
) -> Result<T> {
    let release = match backend.dialect() {
        Dialect::Postgres => {
            // PostgreSQL advisory keys are local to the connected database.
            backend.execute_batch(
                "SELECT pg_advisory_lock(hashtext('nujijushi'), hashtext('schema'))",
            )?;
            "SELECT pg_advisory_unlock(hashtext('nujijushi'), hashtext('schema'))"
        }
        Dialect::MySql => {
            // MySQL named locks are server-wide and limited to 64 characters.
            // Hash the database and a prefix to keep other archives independent.
            let lock: Option<i64> = backend.conn().query_row(
                "SELECT GET_LOCK(SHA2(CONCAT('nujijushi/schema/', DATABASE()), 256), 60)",
                [],
                |row| row.get(0),
            )?;
            if lock != Some(1) {
                return Err(Error::other(
                    "could not acquire the MySQL schema migration lock",
                ));
            }
            "DO RELEASE_LOCK(SHA2(CONCAT('nujijushi/schema/', DATABASE()), 256))"
        }
        Dialect::Sqlite => return Err(Error::other("sqlite uses migrate()")),
    };
    // Must be a session lock: MySQL commits DDL between migration steps.
    // Attempt release even on failure, keeping the original migration error.
    let result = migrate(backend);
    let released = backend.execute_batch(release);
    result.and_then(|value| released.map(|()| value))
}
