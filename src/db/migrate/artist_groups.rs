//! Introduce independently archived artist accounts without changing attribution.

use crate::db::artists::identified_sql;
use crate::db::sql::{Connection, Dialect};
use crate::error::Result;

/// MySQL cannot retry a plain CREATE INDEX after DDL committed before the
/// schema version was recorded. The migration runner holds the schema lock.
pub(super) fn ensure_mysql_source_index(conn: &Connection<'_>) -> Result<()> {
    let indexed: i64 = conn.query_row(
        "SELECT COUNT(*) FROM information_schema.statistics
         WHERE table_schema = DATABASE() AND table_name = 'source_posts'
           AND index_name = 'idx_source_posts_author'",
        [],
        |row| row.get(0),
    )?;
    if indexed == 0 {
        conn.execute_batch(
            "CREATE INDEX idx_source_posts_author ON source_posts (source, author_source_id, id)",
        )?;
    }
    Ok(())
}

pub(super) fn backfill_sql(dialect: Dialect) -> String {
    let identified = identified_sql(dialect, "s.source", "s.author_source_id");
    let conflict = match dialect {
        Dialect::MySql => "ON DUPLICATE KEY UPDATE id = authors.id",
        _ => "ON CONFLICT (source, source_id) DO NOTHING",
    };
    // Use the newest stored snapshot, with a stable id tie-break across engines.
    // The partition follows the existing unique key's collation, so MySQL
    // chooses only one spelling where its legacy key would reject the others.
    format!(
        "INSERT INTO authors (source, source_id, name, handle, url, created_at)
         SELECT newest.source, newest.author_source_id, newest.author_name, newest.author_handle,
                newest.author_url, newest.imported_at
         FROM (
             SELECT s.source, s.author_source_id, s.author_name, s.author_handle, s.author_url,
                    s.imported_at, ROW_NUMBER() OVER (
                        PARTITION BY s.source, s.author_source_id ORDER BY s.updated_at DESC, s.id DESC
                    ) AS account_rank
             FROM source_posts s WHERE s.owns_media = 1 AND {identified}
         ) newest
         WHERE newest.account_rank = 1 AND NOT EXISTS (
             SELECT 1 FROM authors a WHERE a.source = newest.source AND a.source_id = newest.author_source_id
         ) {conflict}"
    )
}

/// Old groups had no anchor. Prefer a hand-created artist, breaking ties by
/// account id. Never replace an owner already chosen by the operator on retry.
pub(super) fn backfill_owners_sql(dialect: Dialect) -> String {
    let source = match dialect {
        Dialect::MySql => "CAST(a.source AS BINARY)",
        _ => "a.source",
    };
    format!(
        "INSERT INTO artist_group_owners (group_id, author_id)
         SELECT m.group_id, COALESCE(MIN(CASE WHEN {source} = 'manual' THEN a.id END), MIN(a.id))
         FROM artist_group_members m JOIN authors a ON a.id = m.author_id
         LEFT JOIN artist_group_owners o ON o.group_id = m.group_id
         WHERE o.group_id IS NULL GROUP BY m.group_id"
    )
}
