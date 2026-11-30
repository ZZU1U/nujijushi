//! Per-post mirror bookkeeping (which sinks hold which post).

use chrono::{DateTime, Duration, Utc};
use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};

use crate::error::Result;

use super::fmt_ts;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mirror {
    pub post_id: i64,
    pub sink: String,
    /// pending | done | failed | blocked
    pub state: String,
    pub external_id: Option<String>,
    pub bytes: i64,
    pub attempts: i64,
    pub error: Option<String>,
}

impl Mirror {
    pub fn is_done(&self) -> bool {
        self.state == "done"
    }
}

const COLUMNS: &str = "post_id, sink, state, external_id, bytes, attempts, error";

fn from_row(row: &Row<'_>) -> rusqlite::Result<Mirror> {
    Ok(Mirror {
        post_id: row.get("post_id")?,
        sink: row.get("sink")?,
        state: row.get("state")?,
        external_id: row.get("external_id")?,
        bytes: row.get("bytes")?,
        attempts: row.get("attempts")?,
        error: row.get("error")?,
    })
}

/// Queue a post for a sink unless it is already there or already done.
pub fn enqueue(conn: &Connection, post_id: i64, sink: &str) -> Result<bool> {
    let inserted = conn.execute(
        "INSERT INTO mirrors (post_id, sink, state, updated_at) VALUES (?1, ?2, 'pending', ?3)
         ON CONFLICT (post_id, sink) DO UPDATE SET
            state = CASE WHEN mirrors.state = 'done' THEN 'done' ELSE 'pending' END,
            updated_at = excluded.updated_at
         WHERE mirrors.state != 'done'",
        params![post_id, sink, fmt_ts(Utc::now())],
    )?;
    Ok(inserted > 0)
}

pub fn get(conn: &Connection, post_id: i64, sink: &str) -> Result<Option<Mirror>> {
    Ok(conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM mirrors WHERE post_id = ?1 AND sink = ?2"),
            params![post_id, sink],
            from_row,
        )
        .optional()?)
}

/// A failed upload is retried only after this delay. Without it a permanently
/// broken row would occupy every drain batch and keep newer posts from uploading.
pub const FAILED_RETRY_SECS: i64 = 60;

/// Work the worker may upload now: pending rows, plus failures old enough to
/// retry. Pending always comes first, so broken rows cannot starve new posts.
pub fn pending(conn: &Connection, sink: Option<&str>, limit: i64) -> Result<Vec<Mirror>> {
    pending_at(conn, sink, limit, Utc::now())
}

pub(crate) fn pending_at(
    conn: &Connection,
    sink: Option<&str>,
    limit: i64,
    now: DateTime<Utc>,
) -> Result<Vec<Mirror>> {
    let sql = format!(
        "SELECT {COLUMNS} FROM mirrors
         WHERE (state = 'pending'
                OR (state = 'failed' AND julianday(updated_at) <= julianday(?2)))
           AND (?1 IS NULL OR sink = ?1)
         ORDER BY CASE state WHEN 'pending' THEN 0 ELSE 1 END, post_id, sink
         LIMIT {}",
        limit.max(1)
    );
    let cutoff = fmt_ts(now - Duration::seconds(FAILED_RETRY_SECS));
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params![sink, cutoff], from_row)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

pub fn mark_done(
    conn: &Connection,
    post_id: i64,
    sink: &str,
    external_id: Option<&str>,
    bytes: i64,
) -> Result<()> {
    conn.execute(
        "UPDATE mirrors SET state = 'done', external_id = ?1, bytes = ?2, error = NULL,
            attempts = attempts + 1, updated_at = ?3
         WHERE post_id = ?4 AND sink = ?5",
        params![external_id, bytes, fmt_ts(Utc::now()), post_id, sink],
    )?;
    Ok(())
}

pub fn mark_failed(conn: &Connection, post_id: i64, sink: &str, error: &str) -> Result<()> {
    conn.execute(
        "UPDATE mirrors SET state = 'failed', error = ?1, attempts = attempts + 1, updated_at = ?2
         WHERE post_id = ?3 AND sink = ?4",
        params![error, fmt_ts(Utc::now()), post_id, sink],
    )?;
    Ok(())
}

/// A row that cannot succeed without an operator (disabled sink, missing media).
/// It leaves the automatic retry pool instead of being retried every drain.
pub fn mark_blocked(conn: &Connection, post_id: i64, sink: &str, error: &str) -> Result<()> {
    conn.execute(
        "UPDATE mirrors SET state = 'blocked', error = ?1, updated_at = ?2
         WHERE post_id = ?3 AND sink = ?4 AND state != 'done'",
        params![error, fmt_ts(Utc::now()), post_id, sink],
    )?;
    Ok(())
}

/// Persist a sink's checkpoint after a chunk was accepted, so a retry can
/// resume instead of re-sending everything.
pub fn set_external_id(
    conn: &Connection,
    post_id: i64,
    sink: &str,
    external_id: &str,
) -> Result<()> {
    conn.execute(
        "UPDATE mirrors SET external_id = ?1, updated_at = ?2
         WHERE post_id = ?3 AND sink = ?4 AND state != 'done'",
        params![external_id, fmt_ts(Utc::now()), post_id, sink],
    )?;
    Ok(())
}

pub fn block_empty(conn: &Connection, post_id: i64, sink: &str) -> Result<()> {
    conn.execute(
        "UPDATE mirrors SET state = 'blocked', error = 'No outgoing media', updated_at = ?3
         WHERE post_id = ?1 AND sink = ?2 AND state != 'done'",
        params![post_id, sink, fmt_ts(Utc::now())],
    )?;
    Ok(())
}

pub fn has_blocked(conn: &Connection, post_id: i64) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM mirrors WHERE post_id = ?1 AND state = 'blocked')",
        [post_id],
        |row| row.get(0),
    )?)
}

pub fn unblock(conn: &Connection, post_id: i64) -> Result<()> {
    conn.execute(
        "UPDATE mirrors SET state = 'pending', error = NULL, updated_at = ?2
         WHERE post_id = ?1 AND state = 'blocked'",
        params![post_id, fmt_ts(Utc::now())],
    )?;
    Ok(())
}

/// Counts per sink, for `storage ls` and the dashboard.
pub fn summary(conn: &Connection) -> Result<Vec<(String, String, i64)>> {
    let mut stmt = conn.prepare(
        "SELECT sink, state, COUNT(*) FROM mirrors GROUP BY sink, state ORDER BY sink, state",
    )?;
    let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// One file of a post's mirror ledger, as a restorable sink recorded it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MirrorFileRow {
    pub role: String,
    pub blob_hash: String,
    pub object_key: String,
    pub bytes: i64,
    /// Set once the local copy has been removed; the sink is the only copy.
    pub archived_at: Option<String>,
}

/// Record what one restorable sink holds after a successful upload.
///
/// Rows for files no longer in the plan are dropped (their keys may have
/// been overwritten), rows whose role, hash and key still match are kept with
/// their `archived_at` intact, and files the upload actually wrote get new
/// rows. A planned file that was skipped because the local copy is gone gets
/// no row unless an earlier upload already placed the same content at the same
/// key - the ledger never claims a copy the sink does not hold.
pub fn record_files(
    conn: &Connection,
    post_id: i64,
    sink: &str,
    plan: &[super::archive::PlannedFile<'_>],
) -> Result<()> {
    // `new_unchecked` is the established pattern for `&Connection` helpers
    // (see `BlobStore::gc_matching`); the caller owns the db lock.
    let tx = rusqlite::Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let payload = serde_json::to_string(
        &plan
            .iter()
            .map(|file| {
                serde_json::json!({
                    "role": file.role, "hash": file.blob_hash, "key": file.object_key
                })
            })
            .collect::<Vec<_>>(),
    )?;
    tx.execute(
        "DELETE FROM mirror_files WHERE post_id = ?1 AND sink = ?2
         AND NOT EXISTS (
             SELECT 1 FROM json_each(?3) j
              WHERE j.value ->> '$.role' = mirror_files.role
                AND j.value ->> '$.hash' = mirror_files.blob_hash
                AND j.value ->> '$.key' = mirror_files.object_key)",
        params![post_id, sink, payload],
    )?;
    let mut insert = tx.prepare(
        "INSERT INTO mirror_files (post_id, sink, role, blob_hash, object_key, bytes)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT (post_id, sink, role, blob_hash, object_key) DO NOTHING",
    )?;
    for file in plan.iter().filter(|file| file.uploaded) {
        insert.execute(params![
            post_id,
            sink,
            file.role,
            file.blob_hash,
            file.object_key,
            file.bytes
        ])?;
    }
    drop(insert);
    tx.commit()?;
    Ok(())
}

/// The files one sink holds for a post, as the ledger recorded them.
pub fn files(conn: &Connection, post_id: i64, sink: &str) -> Result<Vec<MirrorFileRow>> {
    let mut stmt = conn.prepare(
        "SELECT role, blob_hash, object_key, bytes, archived_at
         FROM mirror_files WHERE post_id = ?1 AND sink = ?2
         ORDER BY role, object_key",
    )?;
    let rows = stmt.query_map(params![post_id, sink], |row| {
        Ok(MirrorFileRow {
            role: row.get(0)?,
            blob_hash: row.get(1)?,
            object_key: row.get(2)?,
            bytes: row.get(3)?,
            archived_at: row.get(4)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The files one sink holds for a post, any role.
pub fn files_by_post(conn: &Connection, post_id: i64) -> Result<Vec<MirrorFileRow>> {
    let mut stmt = conn.prepare(
        "SELECT role, blob_hash, object_key, bytes, archived_at
         FROM mirror_files WHERE post_id = ?1
         ORDER BY sink, role, object_key",
    )?;
    let rows = stmt.query_map(params![post_id], |row| {
        Ok(MirrorFileRow {
            role: row.get(0)?,
            blob_hash: row.get(1)?,
            object_key: row.get(2)?,
            bytes: row.get(3)?,
            archived_at: row.get(4)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Set a completed mirror back to pending so it re-uploads, e.g. after a
/// gallery edit changed what the sink should hold. Returns how many rows
/// were reset.
pub fn requeue_post(conn: &Connection, post_id: i64) -> Result<usize> {
    Ok(conn.execute(
        "UPDATE mirrors SET state = 'pending', error = NULL, updated_at = ?2
          WHERE post_id = ?1 AND state = 'done'",
        params![post_id, fmt_ts(Utc::now())],
    )?)
}

/// Reset completed mirrors so they re-upload and rebuild their file ledger
/// (`storage sync --refresh`). Returns how many rows were reset.
pub fn requeue_done(conn: &Connection, sink: Option<&str>, limit: i64) -> Result<usize> {
    let sql = format!(
        "UPDATE mirrors SET state = 'pending', error = NULL, updated_at = ?2
          WHERE state = 'done' AND (?1 IS NULL OR sink = ?1)
            AND post_id IN (SELECT id FROM posts ORDER BY imported_at DESC LIMIT {})
          RETURNING post_id",
        limit.max(1)
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params![sink, fmt_ts(Utc::now())], |row| {
        row.get::<_, i64>(0)
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?.len())
}

/// One ledger file considered by `storage remote rm`.
#[derive(Debug, Clone)]
pub struct CleanupRow {
    pub post_id: i64,
    pub role: String,
    pub blob_hash: String,
    pub object_key: String,
    pub bytes: i64,
    /// How many other sinks' ledgers hold this blob for this post.
    pub other_copies: i64,
}

/// The files one sink holds in a given role. With `include_published`, the
/// published gallery is included too, but only for files that are merge or
/// compression derivatives of the post.
pub fn files_for_cleanup(
    conn: &Connection,
    sink: &str,
    role: &str,
    post: Option<i64>,
    include_published: bool,
) -> Result<Vec<CleanupRow>> {
    let mut stmt = conn.prepare(
        "SELECT post_id, role, blob_hash, object_key, bytes,
                (SELECT COUNT(*) FROM mirror_files o
                  WHERE o.post_id = mirror_files.post_id
                    AND o.sink != ?1
                    AND o.blob_hash = mirror_files.blob_hash) AS other_copies
           FROM mirror_files
          WHERE sink = ?1
            AND (?2 IS NULL OR post_id = ?2)
            AND (role = ?3
                 OR (?4 AND role = 'published'
                     AND (EXISTS (SELECT 1 FROM media_merges g
                                   WHERE g.post_id = mirror_files.post_id
                                     AND g.blob_hash = mirror_files.blob_hash)
                          OR EXISTS (SELECT 1 FROM media_compressions c
                                       WHERE c.post_id = mirror_files.post_id
                                         AND c.blob_hash = mirror_files.blob_hash))))
          ORDER BY post_id, object_key",
    )?;
    let rows = stmt.query_map(params![sink, post, role, include_published], |row| {
        Ok(CleanupRow {
            post_id: row.get(0)?,
            role: row.get(1)?,
            blob_hash: row.get(2)?,
            object_key: row.get(3)?,
            bytes: row.get(4)?,
            other_copies: row.get(5)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Forget the ledger rows of files deleted from one sink.
pub fn remove_files(
    conn: &Connection,
    sink: &str,
    files: &[(i64, &str, &str, &str)],
) -> Result<usize> {
    let payload = serde_json::to_string(
        &files
            .iter()
            .map(|(post_id, role, hash, key)| {
                serde_json::json!({
                    "post": post_id, "role": role, "hash": hash, "key": key
                })
            })
            .collect::<Vec<_>>(),
    )?;
    let removed = conn.execute(
        "DELETE FROM mirror_files WHERE sink = ?1 AND EXISTS (
             SELECT 1 FROM json_each(?2) j
              WHERE j.value ->> '$.post' = mirror_files.post_id
                AND j.value ->> '$.role' = mirror_files.role
                AND j.value ->> '$.hash' = mirror_files.blob_hash
                AND j.value ->> '$.key' = mirror_files.object_key)",
        params![sink, payload],
    )?;
    Ok(removed)
}
#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> crate::db::Db {
        crate::db::Db::open_in_memory().unwrap()
    }

    fn post(db: &crate::db::Db) -> i64 {
        post_with(db, "1")
    }

    fn post_with(db: &crate::db::Db, source_id: &str) -> i64 {
        let mut post = crate::source::NormalizedPost::new("pixiv", source_id);
        post.title = Some("x".into());
        db.with(|conn| {
            let (id, _) = crate::db::posts::upsert(conn, &post, &[])?;
            Ok(id)
        })
        .unwrap()
    }

    #[test]
    fn enqueue_done_and_refail_cycle() {
        let db = db();
        let post_id = post(&db);
        assert!(db.with(|conn| enqueue(conn, post_id, "local")).unwrap());
        // queuing twice keeps one row
        db.with(|conn| enqueue(conn, post_id, "local")).unwrap();
        let first_batch = db.with(|conn| pending(conn, None, 10)).unwrap();
        assert_eq!(first_batch.len(), 1);

        db.with(|conn| mark_done(conn, post_id, "local", Some("path/1"), 123))
            .unwrap();
        let stored = db
            .with(|conn| get(conn, post_id, "local"))
            .unwrap()
            .unwrap();
        assert!(stored.is_done());
        assert_eq!(stored.external_id.as_deref(), Some("path/1"));
        assert_eq!(stored.bytes, 123);
        assert!(db.with(|conn| pending(conn, None, 10)).unwrap().is_empty());

        // a done mirror is not re-queued by enqueue
        db.with(|conn| enqueue(conn, post_id, "local")).unwrap();
        assert!(db.with(|conn| pending(conn, None, 10)).unwrap().is_empty());

        // failures get a backoff before another automatic attempt
        db.with(|conn| enqueue(conn, post_id, "s3")).unwrap();
        db.with(|conn| mark_failed(conn, post_id, "s3", "boom"))
            .unwrap();
        assert!(
            db.with(|conn| pending(conn, Some("s3"), 10))
                .unwrap()
                .is_empty(),
            "a fresh failure is not retried immediately"
        );
        let later = Utc::now() + Duration::seconds(FAILED_RETRY_SECS + 1);
        let retry_rows = db
            .with(|conn| pending_at(conn, Some("s3"), 10, later))
            .unwrap();
        assert_eq!(retry_rows.len(), 1);
        assert_eq!(retry_rows[0].attempts, 1);
        assert_eq!(retry_rows[0].error.as_deref(), Some("boom"));

        // A resumable sink can checkpoint progress without marking the row done.
        db.with(|conn| set_external_id(conn, post_id, "s3", "{\"groups\":1}"))
            .unwrap();
        assert_eq!(
            db.with(|conn| get(conn, post_id, "s3"))
                .unwrap()
                .unwrap()
                .external_id
                .as_deref(),
            Some("{\"groups\":1}")
        );
    }

    #[test]
    fn pending_uploads_are_never_starved_by_failures() {
        let db = db();
        let broken = post_with(&db, "1");
        let healthy = post_with(&db, "2");
        db.with(|conn| {
            enqueue(conn, broken, "local")?;
            mark_failed(conn, broken, "local", "boom")?;
            enqueue(conn, healthy, "local")?;
            Ok(())
        })
        .unwrap();

        let later = Utc::now() + Duration::seconds(FAILED_RETRY_SECS + 1);
        let first = db.with(|conn| pending_at(conn, None, 1, later)).unwrap();
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].post_id, healthy, "pending work goes first");
        let all = db.with(|conn| pending_at(conn, None, 10, later)).unwrap();
        assert_eq!(all.len(), 2, "the failure is still retried eventually");
    }

    #[test]
    fn blocked_rows_leave_the_automatic_retry_pool() {
        let db = db();
        let post_id = post(&db);
        db.with(|conn| {
            enqueue(conn, post_id, "local")?;
            mark_blocked(conn, post_id, "local", "sink is no longer enabled")?;
            Ok(())
        })
        .unwrap();

        let later = Utc::now() + Duration::seconds(FAILED_RETRY_SECS + 1);
        assert!(
            db.with(|conn| pending_at(conn, None, 10, later))
                .unwrap()
                .is_empty()
        );
        let row = db
            .with(|conn| get(conn, post_id, "local"))
            .unwrap()
            .unwrap();
        assert_eq!(row.state, "blocked");
        assert_eq!(row.error.as_deref(), Some("sink is no longer enabled"));
    }

    #[test]
    fn summary_groups_by_sink_and_state() {
        let db = db();
        let post_id = post(&db);
        db.with(|conn| enqueue(conn, post_id, "local")).unwrap();
        db.with(|conn| enqueue(conn, post_id, "webdav")).unwrap();
        db.with(|conn| mark_done(conn, post_id, "webdav", None, 1))
            .unwrap();
        let rows = db.with(|conn| summary(conn)).unwrap();
        assert!(rows.contains(&("local".to_string(), "pending".to_string(), 1)));
        assert!(rows.contains(&("webdav".to_string(), "done".to_string(), 1)));
    }

    fn planned<'a>(
        role: &'a str,
        hash: &'a str,
        key: &'a str,
        uploaded: bool,
    ) -> super::super::archive::PlannedFile<'a> {
        super::super::archive::PlannedFile {
            role,
            blob_hash: hash,
            object_key: key,
            bytes: 7,
            uploaded,
        }
    }

    #[test]
    fn the_ledger_records_uploads_and_keeps_matching_rows() {
        let db = db();
        let post_id = post(&db);
        // the ledger's blob_hash references the blob catalogue
        for hash in ["aaa", "bbb", "ccc"] {
            db.with(|conn| {
                conn.execute(
                    "INSERT INTO blobs (hash, ext, bytes, created_at) VALUES (?1, 'png', 7, ?2)",
                    params![hash, fmt_ts(Utc::now())],
                )?;
                Ok(())
            })
            .unwrap();
        }
        let first = [
            planned("published", "aaa", "pixiv/x/1/00.png", true),
            planned("originals", "bbb", "pixiv/x/1/originals/bbb.png", true),
        ];
        db.with(|conn| record_files(conn, post_id, "s3", &first))
            .unwrap();
        let rows = db.with(|conn| files(conn, post_id, "s3")).unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|row| row.archived_at.is_none()));

        // a re-upload of the same plan keeps both rows (and would keep
        // archived_at); a new upload adds its row
        let second = [
            planned("published", "aaa", "pixiv/x/1/00.png", true),
            planned("originals", "bbb", "pixiv/x/1/originals/bbb.png", true),
            planned("edits", "ccc", "pixiv/x/1/edits/ccc.png", true),
        ];
        db.with(|conn| record_files(conn, post_id, "s3", &second))
            .unwrap();
        assert_eq!(db.with(|conn| files(conn, post_id, "s3")).unwrap().len(), 3);

        // a plan that drops a file drops its row: the key may hold new content
        let third = [planned("published", "ccc", "pixiv/x/1/00.png", true)];
        db.with(|conn| record_files(conn, post_id, "s3", &third))
            .unwrap();
        let rows = db.with(|conn| files(conn, post_id, "s3")).unwrap();
        assert_eq!(rows.len(), 1, "got {rows:?}");
        assert_eq!(rows[0].blob_hash, "ccc");
    }

    #[test]
    fn skipped_files_get_rows_only_from_earlier_uploads() {
        let db = db();
        let post_id = post(&db);
        db.with(|conn| {
            conn.execute(
                "INSERT INTO blobs (hash, ext, bytes, created_at) VALUES ('aaa', 'png', 7, ?1)",
                params![fmt_ts(Utc::now())],
            )?;
            Ok(())
        })
        .unwrap();
        // a pruned local copy is not uploaded now, and was never uploaded
        let never = [planned(
            "originals",
            "aaa",
            "pixiv/x/1/originals/aaa.png",
            false,
        )];
        db.with(|conn| record_files(conn, post_id, "webdav", &never))
            .unwrap();
        assert!(
            db.with(|conn| files(conn, post_id, "webdav"))
                .unwrap()
                .is_empty(),
            "the ledger must not claim a copy the sink does not hold"
        );

        // but when an earlier upload recorded it, the row survives a re-upload
        // that skips the (now pruned) file
        let uploaded = [planned(
            "originals",
            "aaa",
            "pixiv/x/1/originals/aaa.png",
            true,
        )];
        db.with(|conn| record_files(conn, post_id, "webdav", &uploaded))
            .unwrap();
        let skipped = [planned(
            "originals",
            "aaa",
            "pixiv/x/1/originals/aaa.png",
            false,
        )];
        db.with(|conn| record_files(conn, post_id, "webdav", &skipped))
            .unwrap();
        assert_eq!(
            db.with(|conn| files(conn, post_id, "webdav"))
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn requeue_resets_done_mirrors() {
        let db = db();
        let post_id = post(&db);
        db.with(|conn| enqueue(conn, post_id, "s3")).unwrap();
        db.with(|conn| mark_done(conn, post_id, "s3", Some("key"), 1))
            .unwrap();
        // a gallery edit re-queues the completed mirror
        assert_eq!(db.with(|conn| requeue_post(conn, post_id)).unwrap(), 1);
        let rows = db.with(|conn| pending(conn, Some("s3"), 10)).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].state, "pending");

        // and so does a full refresh, but only within the limit
        db.with(|conn| mark_done(conn, post_id, "s3", Some("key"), 1))
            .unwrap();
        assert_eq!(db.with(|conn| requeue_done(conn, None, 500)).unwrap(), 1);
        assert_eq!(db.with(|conn| requeue_done(conn, None, 500)).unwrap(), 0);
        db.with(|conn| mark_done(conn, post_id, "s3", Some("key"), 1))
            .unwrap();
        assert_eq!(
            db.with(|conn| requeue_done(conn, Some("webdav"), 500))
                .unwrap(),
            0
        );
    }

    #[test]
    fn cleanup_rows_follow_the_role_and_derivative_rules() {
        let db = db();
        let post_id = post(&db);
        // the ledger's blob_hash references the blob catalogue
        db.with(|conn| {
            conn.execute(
                "INSERT INTO blobs (hash, ext, bytes, created_at) VALUES ('h', 'png', 1, ?1)",
                params![fmt_ts(Utc::now())],
            )?;
            Ok(())
        })
        .unwrap();
        for (sink, role, key) in [
            ("s3", "published", "pixiv/1/00.png"),
            ("s3", "published", "pixiv/1/01.png"),
            ("s3", "originals", "pixiv/1/originals/orig.png"),
            ("webdav", "published", "pixiv/1/00.png"),
        ] {
            db.with(|conn| {
                conn.execute(
                    "INSERT INTO mirror_files (post_id, sink, role, blob_hash, object_key, bytes)
                     VALUES (?1, ?2, ?3, 'h', ?4, 1)",
                    params![post_id, sink, role, key],
                )?;
                Ok(())
            })
            .unwrap();
        }
        let originals = db
            .with(|conn| files_for_cleanup(conn, "s3", "originals", None, false))
            .unwrap();
        assert_eq!(originals.len(), 1);
        assert_eq!(originals[0].object_key, "pixiv/1/originals/orig.png");

        // without --include-published the published rows are out of scope
        let edits = db
            .with(|conn| files_for_cleanup(conn, "s3", "edits", None, false))
            .unwrap();
        assert!(edits.is_empty());

        // a published blob that became a compression derivative is included
        // only with the flag
        db.with(|conn| {
            conn.execute(
                "INSERT INTO media_compressions (post_id, first_ordinal, blob_hash, width, height)
                 VALUES (?1, 0, 'h', 8, 8)",
                params![post_id],
            )?;
            Ok(())
        })
        .unwrap();
        let strict = db
            .with(|conn| files_for_cleanup(conn, "s3", "edits", None, false))
            .unwrap();
        assert!(strict.is_empty());
        let published = db
            .with(|conn| files_for_cleanup(conn, "s3", "edits", None, true))
            .unwrap();
        assert_eq!(
            published.len(),
            2,
            "both published rows hold the derivative"
        );

        // the post filter narrows to one post
        let other = post_with(&db, "2");
        assert!(
            db.with(|conn| files_for_cleanup(conn, "s3", "originals", Some(other), false))
                .unwrap()
                .is_empty()
        );

        // removing the rows forgets exactly what the cleanup deleted
        db.with(|conn| {
            let files = vec![(post_id, "originals", "h", "pixiv/1/originals/orig.png")];
            remove_files(conn, "s3", &files)
        })
        .unwrap();
        assert!(
            db.with(|conn| files_for_cleanup(conn, "s3", "originals", None, false))
                .unwrap()
                .is_empty()
        );
        // and the other sink's rows survive
        let rows = db.with(|conn| files(conn, post_id, "webdav")).unwrap();
        assert_eq!(rows.len(), 1);
    }
}
