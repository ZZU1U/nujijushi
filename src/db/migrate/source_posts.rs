//! Server equivalent of the data backfill in SQLite migration 0033.
//!
//! A server database upgraded from version 2 already holds saved posts, so the
//! source identity of each one has to be reconstructed. PostgreSQL adds the
//! jobs column in its migration script; MySQL cannot, because its DDL commits
//! implicitly and a retried `ALTER TABLE ... ADD COLUMN` would fail.

use crate::db::sql::{Connection, Dialect, params};
use crate::error::Result;

/// Add `jobs.source_post_id`, its index and its foreign key on MySQL.
///
/// The caller serializes processes with the server migration lock, so the
/// check and the single atomic `ALTER TABLE` cannot race another process; a
/// retry after a crash sees the column and does nothing.
pub(super) fn ensure_jobs_column(conn: &Connection<'_>) -> Result<()> {
    debug_assert_eq!(conn.dialect(), Dialect::MySql);
    if super::column_exists(conn, "jobs", "source_post_id")? {
        return Ok(());
    }
    conn.execute_batch(
        "ALTER TABLE jobs
             ADD COLUMN source_post_id BIGINT NULL,
             ADD KEY idx_jobs_source_post (source_post_id),
             ADD CONSTRAINT fk_jobs_source_post FOREIGN KEY (source_post_id)
                 REFERENCES source_posts (id) ON DELETE SET NULL",
    )
}

/// Give every existing saved post its source identity and link.
///
/// The metadata copy is one set-based insert; only the tag list is assembled
/// per post, because a portable JSON aggregate is not available on every
/// backend. `INSERT OR IGNORE` with the unique source key makes a retried
/// upgrade a no-op.
pub(super) fn backfill(conn: &Connection<'_>) -> Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO source_posts
             (source, source_id, url, caption_url, title, description, rating, posted_at,
              tags_json, author_source_id, author_name, author_handle, author_url, raw_json,
              submitted_by, imported_at, updated_at, metadata_legacy, owns_media)
         SELECT p.source, p.source_id, p.url, p.caption_url,
                CASE WHEN p.title_edited = 0 THEN p.title END,
                CASE WHEN p.description_edited = 0 THEN p.description END,
                p.rating, p.posted_at, '[]',
                a.source_id, a.name, a.handle, a.url, p.raw_json, p.submitted_by,
                p.imported_at, p.updated_at, 1, 0
         FROM posts p LEFT JOIN authors a ON a.id = p.author_id",
        [],
    )?;
    conn.execute(
        "INSERT OR IGNORE INTO saved_post_sources (post_id, source_post_id)
         SELECT p.id, s.id FROM posts p
         JOIN source_posts s ON s.source = p.source AND s.source_id = p.source_id",
        [],
    )?;
    copy_source_tags(conn)
}

fn copy_source_tags(conn: &Connection<'_>) -> Result<()> {
    let mut after = 0;
    loop {
        let page: Vec<i64> = {
            let mut stmt =
                conn.prepare("SELECT id FROM posts WHERE id > ?1 ORDER BY id LIMIT 256")?;
            stmt.query_map([after], |row| row.get(0))?
                .collect::<Result<_>>()?
        };
        let Some(&last) = page.last() else {
            return Ok(());
        };
        let tags: Vec<(i64, String)> = conn
            .prepare(
                "SELECT s.id, t.name
                 FROM posts p
                 JOIN source_posts s ON s.source = p.source AND s.source_id = p.source_id
                 JOIN post_tags pt ON pt.post_id = p.id AND pt.origin = 'source'
                 JOIN tags t ON t.id = pt.tag_id
                 WHERE p.id > ?1 AND p.id <= ?2
                 ORDER BY p.id, pt.id",
            )?
            .query_map(params![after, last], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<Result<_>>()?;
        // The query is ordered by post, so one source's tags are contiguous.
        let mut grouped: Vec<(i64, Vec<String>)> = Vec::new();
        for (source_id, name) in tags {
            match grouped.last_mut() {
                Some((id, names)) if *id == source_id => names.push(name),
                _ => grouped.push((source_id, vec![name])),
            }
        }
        for (source_id, names) in grouped {
            conn.execute(
                "UPDATE source_posts SET tags_json = ?1 WHERE id = ?2",
                params![serde_json::to_string(&names)?, source_id],
            )?;
        }
        after = last;
    }
}
