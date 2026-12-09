//! Per-post mirror bookkeeping (which sinks hold which post).

use std::collections::HashSet;

use crate::db::sql::{
    Connection, OptionalExtension, Row, TransactionBehavior, params, params_from_iter,
};
use chrono::{DateTime, Duration, Utc};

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

fn from_row(row: &Row) -> Result<Mirror> {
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
    // No conditional upsert: MySQL has no `ON DUPLICATE KEY UPDATE … WHERE`,
    // and PostgreSQL needs the target qualifier that MySQL rejects. Insert, then
    // reopen the row unless the sink already holds it.
    let now = fmt_ts(Utc::now());
    let inserted = conn.execute(
        "INSERT OR IGNORE INTO mirrors (post_id, sink, state, updated_at)
         VALUES (?1, ?2, 'pending', ?3)",
        params![post_id, sink, now],
    )?;
    if inserted > 0 {
        return Ok(true);
    }
    let reopened = conn.execute(
        "UPDATE mirrors SET state = 'pending', updated_at = ?3
         WHERE post_id = ?1 AND sink = ?2 AND state <> 'done'",
        params![post_id, sink, now],
    )?;
    Ok(reopened > 0)
}

/// Queue several posts for the given sinks, returning how many mirror rows
/// were opened or moved back to pending.
pub fn enqueue_many(conn: &Connection, post_ids: &[i64], sinks: &[&str]) -> Result<usize> {
    let mut queued = 0;
    for post_id in post_ids {
        for sink in sinks {
            if enqueue(conn, *post_id, sink)? {
                queued += 1;
            }
        }
    }
    Ok(queued)
}

pub fn get(conn: &Connection, post_id: i64, sink: &str) -> Result<Option<Mirror>> {
    conn.query_row(
        &format!("SELECT {COLUMNS} FROM mirrors WHERE post_id = ?1 AND sink = ?2"),
        params![post_id, sink],
        from_row,
    )
    .optional()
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
    let sink_param = conn.dialect().as_text("?1");
    let sql = format!(
        "SELECT {COLUMNS} FROM mirrors
         WHERE (state = 'pending'
                OR (state = 'failed' AND julianday(updated_at) <= julianday(?2)))
           AND ({sink_param} IS NULL OR sink = {sink_param})
         ORDER BY CASE state WHEN 'pending' THEN 0 ELSE 1 END, post_id, sink
         LIMIT {}",
        limit.max(1)
    );
    let cutoff = fmt_ts(now - Duration::seconds(FAILED_RETRY_SECS));
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params![sink, cutoff], from_row)?;
    rows.collect::<Result<Vec<_>>>()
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
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM mirrors WHERE post_id = ?1 AND state = 'blocked')",
        [post_id],
        |row| row.get(0),
    )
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
/// Rows for files no longer in the plan are dropped, except rows marked
/// `archived_at`: those are the only pointer to a remote-only copy and survive
/// role/key drift until an explicit remote removal deletes the object. Rows
/// whose role, hash and key still match are kept with their `archived_at`
/// intact, and files the upload actually wrote get new rows. A planned file
/// that was skipped because the local copy is gone gets no row unless an
/// earlier upload already placed the same content at the same key - the ledger
/// never claims a copy the sink does not hold.
pub fn record_files(
    conn: &Connection,
    post_id: i64,
    sink: &str,
    plan: &[super::archive::PlannedFile<'_>],
) -> Result<()> {
    // `new_unchecked` is the established pattern for `&Connection` helpers
    // (see `BlobStore::gc_matching`); the caller owns the db lock.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    record_files_in(&tx, post_id, sink, plan)?;
    tx.commit()?;
    Ok(())
}

/// [`record_files`] without its own transaction, for [`complete_upload`].
fn record_files_in(
    conn: &Connection,
    post_id: i64,
    sink: &str,
    plan: &[super::archive::PlannedFile<'_>],
) -> Result<()> {
    let mut values = vec![
        crate::db::sql::Value::Integer(post_id),
        crate::db::sql::Value::Text(sink.to_string()),
    ];
    for file in plan {
        values.push(crate::db::sql::Value::Text(file.role.to_string()));
        values.push(crate::db::sql::Value::Text(file.blob_hash.to_string()));
        values.push(crate::db::sql::Value::Text(file.object_key.to_string()));
    }
    // An empty plan re-records nothing, so every pending ledger row for the
    // post/sink goes (the old json_each form behaved the same way).
    let exclusion = if plan.is_empty() {
        String::new()
    } else {
        format!(
            " AND (mirror_files.role, mirror_files.blob_hash, mirror_files.object_key) NOT IN {}",
            crate::db::sql::tuple_in_list(3, plan.len(), 3)
        )
    };
    conn.execute(
        &format!(
            "DELETE FROM mirror_files WHERE post_id = ?1 AND sink = ?2
             AND archived_at IS NULL{exclusion}"
        ),
        values,
    )?;
    let mut insert = conn.prepare(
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
    Ok(())
}

/// Record a successful upload and the exact files it wrote in one IMMEDIATE
/// transaction. A crash or a ledger error rolls the `done` mark back, so a
/// completed mirror can never exist without the file proof local reclamation
/// trusts.
pub fn complete_upload(
    conn: &Connection,
    post_id: i64,
    sink: &str,
    external_id: Option<&str>,
    bytes: i64,
    plan: &[super::archive::PlannedFile<'_>],
) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    mark_done(&tx, post_id, sink, external_id, bytes)?;
    record_files_in(&tx, post_id, sink, plan)?;
    tx.commit()?;
    Ok(())
}

/// One reason a plan may not be uploaded to a sink without asking the operator
/// to restore or delete the old remote object first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadConflict {
    pub object_key: String,
    pub detail: String,
}

/// Check that an upload cannot lose remote-only content.
///
/// A planned file whose local copy is gone must already be recorded at exactly
/// the same role/hash/key, so the sink really holds what the new `post.json`
/// will claim. Separately, no planned write may reuse a key that an archived
/// ledger row still points at with a different hash: that object is the only
/// copy of older content. Returns the first conflict, or `None` when the plan
/// is safe to PUT.
pub fn upload_conflict(
    conn: &Connection,
    post_id: i64,
    sink: &str,
    plan: &[super::archive::PlannedFile<'_>],
) -> Result<Option<UploadConflict>> {
    use std::collections::{HashMap, HashSet};

    let rows = files(conn, post_id, sink)?;
    let exact: HashSet<(&str, &str, &str)> = rows
        .iter()
        .map(|row| {
            (
                row.role.as_str(),
                row.blob_hash.as_str(),
                row.object_key.as_str(),
            )
        })
        .collect();
    let mut archived: HashMap<&str, Vec<&str>> = HashMap::new();
    for row in &rows {
        if row.archived_at.is_some() {
            archived
                .entry(row.object_key.as_str())
                .or_default()
                .push(row.blob_hash.as_str());
        }
    }

    for file in plan {
        if let Some(hashes) = archived.get(file.object_key)
            && hashes.iter().any(|hash| *hash != file.blob_hash)
        {
            return Ok(Some(UploadConflict {
                object_key: file.object_key.to_string(),
                detail: format!(
                    "re-uploading would overwrite the only archived remote copy of another file at {}; run `nujijushi storage restore --post {post_id}` or remove that object from the sink first",
                    file.object_key,
                ),
            }));
        }
        if !file.uploaded && !exact.contains(&(file.role, file.blob_hash, file.object_key)) {
            return Ok(Some(UploadConflict {
                object_key: file.object_key.to_string(),
                detail: format!(
                    "{} ({}) has no local copy and the sink has no ledger row for it; run `nujijushi storage restore --post {post_id}` (or re-import the source) before re-uploading",
                    file.object_key,
                    &file.blob_hash[..file.blob_hash.len().min(8)],
                ),
            }));
        }
    }
    Ok(None)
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
    rows.collect::<Result<_>>()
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
    rows.collect::<Result<_>>()
}

/// One exact place a restorable sink is recorded to hold a blob:
/// `(sink, object_key)`. The key is the ledger's, never a guessed path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MirrorCopy {
    pub sink: String,
    pub object_key: String,
}

/// Every exact mirrored copy of one content hash, across every post.
///
/// Content-addressed provenance is global: two posts that share the same blob
/// also share the copies a sink recorded for it, so the serving path must not
/// filter by post. Only the given sinks are considered, and only their ledger
/// rows: an object that was never recorded is never assumed to exist.
pub fn copies_of_hash(conn: &Connection, hash: &str, sinks: &[&str]) -> Result<Vec<MirrorCopy>> {
    if sinks.is_empty() {
        return Ok(Vec::new());
    }
    let mut values: Vec<&str> = vec![hash];
    values.extend(sinks.iter().copied());
    let mut stmt = conn.prepare(&format!(
        "SELECT DISTINCT sink, object_key FROM mirror_files
          WHERE blob_hash = ?1
            AND sink IN {}
          ORDER BY sink, object_key",
        crate::db::sql::in_list(2, sinks.len())
    ))?;
    let rows = stmt.query_map(params_from_iter(values), |row| {
        Ok(MirrorCopy {
            sink: row.get(0)?,
            object_key: row.get(1)?,
        })
    })?;
    rows.collect::<Result<_>>()
}

/// The subset of `hashes` that at least one of `sinks` records as an exact
/// copy, in one query for a whole post page.
pub fn recorded_hashes(
    conn: &Connection,
    hashes: &[&str],
    sinks: &[&str],
) -> Result<HashSet<String>> {
    if hashes.is_empty() || sinks.is_empty() {
        return Ok(HashSet::new());
    }
    let sink_start = 1;
    let hash_start = sink_start + sinks.len();
    let mut values: Vec<&str> = sinks.to_vec();
    values.extend(hashes.iter().copied());
    let mut stmt = conn.prepare(&format!(
        "SELECT DISTINCT blob_hash FROM mirror_files
          WHERE sink IN {}
            AND blob_hash IN {}",
        crate::db::sql::in_list(sink_start, sinks.len()),
        crate::db::sql::in_list(hash_start, hashes.len())
    ))?;
    let rows = stmt.query_map(params_from_iter(values), |row| row.get(0))?;
    rows.collect::<Result<_>>()
}

/// Set a completed mirror back to pending so it re-uploads, e.g. after a
/// gallery edit changed what the sink should hold. Returns how many rows
/// were reset.
pub fn requeue_post(conn: &Connection, post_id: i64) -> Result<usize> {
    conn.execute(
        "UPDATE mirrors SET state = 'pending', error = NULL, updated_at = ?2
          WHERE post_id = ?1 AND state = 'done'",
        params![post_id, fmt_ts(Utc::now())],
    )
}

/// Reset completed mirrors so they re-upload and rebuild their file ledger
/// (`storage sync --refresh`), rotating through the archive.
///
/// Rows updated longest ago are reset first, and the requeue stamps
/// `updated_at`, so repeated limited refreshes visit different rows instead of
/// rebuilding the same newest posts forever. `post` narrows the refresh to one
/// post. Full-refresh semantics: completed rows are reset even when their
/// ledger is complete.
pub fn requeue_done_scoped(
    conn: &Connection,
    sink: Option<&str>,
    post: Option<i64>,
    limit: i64,
) -> Result<usize> {
    // No rowid and no RETURNING: the composite key selects the batch and the
    // affected-row count is the answer (MySQL needs the derived table so the
    // LIMIT is allowed inside the subquery).
    let sink_param = conn.dialect().as_text("?1");
    let post_param = conn.dialect().as_int("?2");
    let sql = format!(
        "UPDATE mirrors SET state = 'pending', error = NULL, updated_at = ?4
          WHERE (post_id, sink) IN (
              SELECT post_id, sink FROM (
                  SELECT post_id, sink FROM mirrors
                   WHERE state = 'done'
                     AND ({sink_param} IS NULL OR sink = {sink_param})
                     AND ({post_param} IS NULL OR post_id = {post_param})
                   ORDER BY updated_at, post_id, sink
                   LIMIT ?3
              ) AS queued
          )"
    );
    conn.execute(&sql, params![sink, post, limit.max(1), fmt_ts(Utc::now())])
}

/// How many completed mirrors `storage sync --refresh --dry-run` would reset
/// with the same scope and limit, without changing any rows.
pub fn refresh_target_count(
    conn: &Connection,
    sink: Option<&str>,
    post: Option<i64>,
    limit: i64,
) -> Result<usize> {
    let sink_param = conn.dialect().as_text("?1");
    let post_param = conn.dialect().as_int("?2");
    let count: i64 = conn.query_row(
        &format!(
            "SELECT COUNT(*) FROM (
                 SELECT post_id FROM mirrors
                  WHERE state = 'done'
                    AND ({sink_param} IS NULL OR sink = {sink_param})
                    AND ({post_param} IS NULL OR post_id = {post_param})
                  ORDER BY updated_at, post_id, sink
                  LIMIT ?3
             ) AS scoped"
        ),
        params![sink, post, limit.max(1)],
        |row| row.get::<_, i64>(0),
    )?;
    Ok(count as usize)
}

/// [`requeue_done_scoped`] without a post filter, kept for callers that only
/// refresh a sink.
pub fn requeue_done(conn: &Connection, sink: Option<&str>, limit: i64) -> Result<usize> {
    requeue_done_scoped(conn, sink, None, limit)
}

/// Posts an explicit `storage sync` can still move, oldest and least recently
/// attempted first:
///
/// * an enabled sink has no completed mirror for the post, or
/// * a completed restorable mirror has no file ledger at all (an archive
///   uploaded before `mirror_files` existed).
///
/// Ordering by the latest mirror attempt lets a small `--limit` walk the whole
/// archive across repeated calls instead of re-touching the newest posts.
pub fn backfill_targets(
    conn: &Connection,
    sinks: &[&str],
    restorable: &[&str],
    only_post: Option<i64>,
    limit: i64,
) -> Result<Vec<i64>> {
    let restore_start = 1 + sinks.len();
    let only_post_at = restore_start + restorable.len();
    let limit_at = only_post_at + 1;
    let only_post_param = conn.dialect().as_int(&format!("?{only_post_at}"));
    let wanted_cte = crate::db::sql::cte_values("sink", 1, sinks.len());
    let restore_cte = crate::db::sql::cte_values("sink", restore_start, restorable.len());
    let mut values: Vec<crate::db::sql::Value> = Vec::new();
    values.extend(
        sinks
            .iter()
            .map(|sink| crate::db::sql::Value::Text((*sink).to_string())),
    );
    values.extend(
        restorable
            .iter()
            .map(|sink| crate::db::sql::Value::Text((*sink).to_string())),
    );
    values.push(only_post.map_or(crate::db::sql::Value::Null, |id| {
        crate::db::sql::Value::Integer(id)
    }));
    values.push(crate::db::sql::Value::Integer(limit.max(1)));
    let mut stmt = conn.prepare(&format!(
        "WITH wanted(sink) AS ({wanted_cte}),
              restore(sink) AS ({restore_cte})
         SELECT p.id FROM posts p
          WHERE ({only_post_param} IS NULL OR p.id = {only_post_param})
            AND (
              EXISTS (SELECT 1 FROM wanted w
                       WHERE NOT EXISTS (
                         SELECT 1 FROM mirrors m
                          WHERE m.post_id = p.id AND m.sink = w.sink
                            AND m.state = 'done'))
              OR EXISTS (
                 SELECT 1 FROM mirrors m JOIN restore r ON r.sink = m.sink
                  WHERE m.post_id = p.id AND m.state = 'done'
                    AND NOT EXISTS (
                      SELECT 1 FROM mirror_files f
                       WHERE f.post_id = m.post_id AND f.sink = m.sink))
            )
          ORDER BY COALESCE(
                     (SELECT MAX(m.updated_at) FROM mirrors m WHERE m.post_id = p.id),
                     ''),
                   p.imported_at, p.id
          LIMIT ?{limit_at}"
    ))?;
    let rows = stmt.query_map(values, |row| row.get::<_, i64>(0))?;
    rows.collect::<Result<Vec<_>>>()
}

/// Re-open completed restorable mirrors whose file ledger is entirely missing,
/// so an explicit sync can rebuild it. Completed mirrors that already have a
/// ledger stay done; nothing in the background worker calls this.
pub fn requeue_unbackfilled(conn: &Connection, post_ids: &[i64], sinks: &[&str]) -> Result<usize> {
    if post_ids.is_empty() || sinks.is_empty() {
        return Ok(0);
    }
    let sink_start = 1 + post_ids.len();
    let updated_at = post_ids.len() + sinks.len() + 1;
    let mut values: Vec<crate::db::sql::Value> = post_ids
        .iter()
        .map(|id| crate::db::sql::Value::Integer(*id))
        .chain(
            sinks
                .iter()
                .map(|sink| crate::db::sql::Value::Text((*sink).to_string())),
        )
        .collect();
    values.push(crate::db::sql::Value::Text(fmt_ts(Utc::now())));
    let sql = format!(
        "UPDATE mirrors SET state = 'pending', error = NULL, updated_at = ?{updated_at}
          WHERE state = 'done'
            AND post_id IN {}
            AND sink IN {}
            AND NOT EXISTS (
              SELECT 1 FROM mirror_files f
               WHERE f.post_id = mirrors.post_id AND f.sink = mirrors.sink)",
        crate::db::sql::in_list(1, post_ids.len()),
        crate::db::sql::in_list(sink_start, sinks.len())
    );
    conn.execute(&sql, values)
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
    let post_param = conn.dialect().as_int("?2");
    let mut stmt = conn.prepare(&format!(
        "SELECT post_id, role, blob_hash, object_key, bytes,
                (SELECT COUNT(*) FROM mirror_files o
                  WHERE o.post_id = mirror_files.post_id
                    AND o.sink != ?1
                    AND o.blob_hash = mirror_files.blob_hash) AS other_copies
           FROM mirror_files
          WHERE sink = ?1
            AND ({post_param} IS NULL OR post_id = {post_param})
            AND (role = ?3
                 OR (?4 = 1 AND role = 'published'
                     AND (EXISTS (SELECT 1 FROM media_merges g
                                   WHERE g.post_id = mirror_files.post_id
                                     AND g.blob_hash = mirror_files.blob_hash)
                          OR EXISTS (SELECT 1 FROM media_compressions c
                                       WHERE c.post_id = mirror_files.post_id
                                         AND c.blob_hash = mirror_files.blob_hash))))
          ORDER BY post_id, object_key"
    ))?;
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
    rows.collect::<Result<_>>()
}

/// Forget the ledger rows of files deleted from one sink.
pub fn remove_files(
    conn: &Connection,
    sink: &str,
    files: &[(i64, &str, &str, &str)],
) -> Result<usize> {
    if files.is_empty() {
        return Ok(0);
    }
    let mut values = vec![crate::db::sql::Value::Text(sink.to_string())];
    for (post_id, role, hash, key) in files {
        values.push(crate::db::sql::Value::Integer(*post_id));
        values.push(crate::db::sql::Value::Text((*role).to_string()));
        values.push(crate::db::sql::Value::Text((*hash).to_string()));
        values.push(crate::db::sql::Value::Text((*key).to_string()));
    }
    let removed = conn.execute(
        &format!(
            "DELETE FROM mirror_files WHERE sink = ?1
             AND (mirror_files.post_id, mirror_files.role, mirror_files.blob_hash, mirror_files.object_key)
                 IN {}",
            crate::db::sql::tuple_in_list(2, files.len(), 4)
        ),
        values,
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

    fn blob_row(conn: &Connection, hash: &str) {
        conn.execute(
            "INSERT OR IGNORE INTO blobs (hash, ext, bytes, created_at) VALUES (?1, 'png', 7, ?2)",
            params![hash, fmt_ts(Utc::now())],
        )
        .unwrap();
    }

    #[test]
    fn backfill_targets_prefer_the_old_missing_post_over_done_newer_ones() {
        let db = db();
        let oldest = post_with(&db, "oldest");
        let middle = post_with(&db, "middle");
        let newest = post_with(&db, "newest");
        // the newest post is complete: a done row and an exact file ledger.
        db.with(|conn| {
            blob_row(conn, "aaa");
            enqueue(conn, newest, "s3")?;
            record_files(
                conn,
                newest,
                "s3",
                &[planned("published", "aaa", "pixiv/n/1/00.png", true)],
            )?;
            mark_done(conn, newest, "s3", Some("s3://x"), 7)?;
            Ok(())
        })
        .unwrap();

        let sinks = ["s3"];
        let restorable = ["s3"];
        let first = db
            .with(|conn| backfill_targets(conn, &sinks, &restorable, None, 1))
            .unwrap();
        assert_eq!(
            first,
            vec![oldest],
            "the oldest unfinished post comes first"
        );

        // one small sync later, the next call reaches the next-oldest post
        db.with(|conn| {
            blob_row(conn, "bbb");
            enqueue(conn, oldest, "s3")?;
            complete_upload(
                conn,
                oldest,
                "s3",
                Some("s3://y"),
                7,
                &[planned("published", "bbb", "pixiv/o/1/00.png", true)],
            )?;
            Ok(())
        })
        .unwrap();
        let second = db
            .with(|conn| backfill_targets(conn, &sinks, &restorable, None, 1))
            .unwrap();
        assert_eq!(second, vec![middle]);

        // a completed post is not a target, even when scoped to it
        let scoped = db
            .with(|conn| backfill_targets(conn, &sinks, &restorable, Some(newest), 1))
            .unwrap();
        assert!(scoped.is_empty());
    }

    #[test]
    fn done_mirrors_without_a_ledger_are_targets_and_reopen_on_sync_only() {
        let db = db();
        let post_id = post(&db);
        db.with(|conn| {
            enqueue(conn, post_id, "s3")?;
            mark_done(conn, post_id, "s3", Some("s3://legacy"), 7)?;
            Ok(())
        })
        .unwrap();

        let sinks = ["s3"];
        let restorable = ["s3"];
        let targets = db
            .with(|conn| backfill_targets(conn, &sinks, &restorable, None, 5))
            .unwrap();
        assert_eq!(targets, vec![post_id]);
        // a normal drain does not re-open it: only the explicit sync does.
        assert!(db.with(|conn| pending(conn, None, 5)).unwrap().is_empty());
        assert_eq!(
            db.with(|conn| requeue_unbackfilled(conn, &targets, &restorable))
                .unwrap(),
            1
        );
        assert_eq!(
            db.with(|conn| get(conn, post_id, "s3"))
                .unwrap()
                .unwrap()
                .state,
            "pending"
        );

        // once a ledger exists the completed row is left alone by a sync
        db.with(|conn| {
            blob_row(conn, "ccc");
            mark_done(conn, post_id, "s3", Some("s3://legacy"), 7)?;
            record_files(
                conn,
                post_id,
                "s3",
                &[planned("published", "ccc", "pixiv/x/1/00.png", true)],
            )?;
            Ok(())
        })
        .unwrap();
        assert!(
            db.with(|conn| backfill_targets(conn, &sinks, &restorable, None, 5))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn limited_refreshes_rotate_and_respect_the_post_scope() {
        let db = db();
        let a = post_with(&db, "a");
        let b = post_with(&db, "b");
        let c = post_with(&db, "c");
        db.with(|conn| {
            for (id, days) in [(a, 3), (b, 2), (c, 1)] {
                enqueue(conn, id, "s3")?;
                mark_done(conn, id, "s3", Some("s3://x"), 7)?;
                conn.execute(
                    "UPDATE mirrors SET updated_at = ?1
                      WHERE post_id = ?2 AND sink = 's3'",
                    params![fmt_ts(Utc::now() - Duration::days(days)), id],
                )?;
            }
            Ok(())
        })
        .unwrap();

        // a dry run reports the same scoped refresh window without changing it
        assert_eq!(
            db.with(|conn| refresh_target_count(conn, Some("s3"), None, 10))
                .unwrap(),
            3
        );
        assert_eq!(
            db.with(|conn| refresh_target_count(conn, Some("s3"), Some(b), 1))
                .unwrap(),
            1
        );

        // three one-row refreshes rotate through all three rows, oldest first
        for _ in 0..3 {
            assert_eq!(
                db.with(|conn| requeue_done_scoped(conn, Some("s3"), None, 1))
                    .unwrap(),
                1
            );
        }
        assert_eq!(
            db.with(|conn| requeue_done_scoped(conn, Some("s3"), None, 1))
                .unwrap(),
            0,
            "all rows were rotated before any was refreshed twice"
        );

        // full-refresh semantics: a completed row with a ledger is still reset,
        // and --post narrows the refresh to that post.
        db.with(|conn| {
            blob_row(conn, "ddd");
            for id in [a, b, c] {
                mark_done(conn, id, "s3", Some("s3://x"), 7)?;
            }
            record_files(
                conn,
                a,
                "s3",
                &[planned("published", "ddd", "pixiv/a/1/00.png", true)],
            )?;
            Ok(())
        })
        .unwrap();
        assert_eq!(
            db.with(|conn| requeue_done_scoped(conn, Some("s3"), Some(b), 10))
                .unwrap(),
            1
        );
        let states: Vec<(i64, String)> = db
            .with(|conn| {
                let mut stmt =
                    conn.prepare("SELECT post_id, state FROM mirrors ORDER BY post_id")?;
                let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
                rows.collect::<Result<Vec<_>>>()
            })
            .unwrap();
        assert_eq!(
            states,
            vec![
                (a, "done".to_string()),
                (b, "pending".to_string()),
                (c, "done".to_string())
            ]
        );
    }

    #[test]
    fn complete_upload_rolls_the_done_mark_back_when_the_ledger_fails() {
        let db = db();
        let post_id = post(&db);
        db.with(|conn| enqueue(conn, post_id, "s3")).unwrap();
        // "deadbeef" has no blobs row, so the ledger insert violates its FK.
        let error = db
            .with(|conn| {
                complete_upload(
                    conn,
                    post_id,
                    "s3",
                    Some("s3://x"),
                    7,
                    &[planned("published", "deadbeef", "pixiv/x/1/00.png", true)],
                )
            })
            .unwrap_err();
        assert!(!error.to_string().is_empty());
        let row = db.with(|conn| get(conn, post_id, "s3")).unwrap().unwrap();
        assert_eq!(row.state, "pending", "done was rolled back with the ledger");
        assert!(
            db.with(|conn| files(conn, post_id, "s3"))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn remote_only_plans_need_exact_rows_and_may_not_overwrite_archived_keys() {
        let db = db();
        let post_id = post(&db);
        db.with(|conn| {
            blob_row(conn, "aaa");
            blob_row(conn, "bbb");
            record_files(
                conn,
                post_id,
                "s3",
                &[
                    planned("published", "aaa", "pixiv/x/1/00.png", true),
                    planned("published", "bbb", "pixiv/x/1/01.png", true),
                ],
            )?;
            // both local files are now remote-only
            conn.execute(
                "UPDATE mirror_files SET archived_at = ?1
                  WHERE post_id = ?2 AND sink = 's3'",
                params![fmt_ts(Utc::now()), post_id],
            )?;
            Ok(())
        })
        .unwrap();

        // the unchanged remote-only plan is safe: every file has an exact row
        let unchanged = [
            planned("published", "aaa", "pixiv/x/1/00.png", false),
            planned("published", "bbb", "pixiv/x/1/01.png", false),
        ];
        assert!(
            db.with(|conn| upload_conflict(conn, post_id, "s3", &unchanged))
                .unwrap()
                .is_none()
        );

        // moving a missing file to a key with no exact row must ask for a restore
        let moved = [planned("published", "aaa", "pixiv/x/1/02.png", false)];
        let conflict = db
            .with(|conn| upload_conflict(conn, post_id, "s3", &moved))
            .unwrap()
            .unwrap();
        assert!(conflict.detail.contains("restore"), "{}", conflict.detail);

        // a write that would replace an archived object must be blocked
        let overwrite = [
            planned("published", "bbb", "pixiv/x/1/00.png", true),
            planned("published", "aaa", "pixiv/x/1/01.png", false),
        ];
        let conflict = db
            .with(|conn| upload_conflict(conn, post_id, "s3", &overwrite))
            .unwrap()
            .unwrap();
        assert!(conflict.detail.contains("overwrite"), "{}", conflict.detail);
    }

    #[test]
    fn archived_rows_survive_plan_drift_until_explicit_removal() {
        let db = db();
        let post_id = post(&db);
        db.with(|conn| {
            blob_row(conn, "aaa");
            blob_row(conn, "bbb");
            record_files(
                conn,
                post_id,
                "s3",
                &[
                    planned("published", "aaa", "pixiv/x/1/00.png", true),
                    planned("published", "bbb", "pixiv/x/1/01.png", true),
                ],
            )?;
            conn.execute(
                "UPDATE mirror_files SET archived_at = ?1
                  WHERE post_id = ?2 AND sink = 's3' AND blob_hash = 'aaa'",
                params![fmt_ts(Utc::now()), post_id],
            )?;
            // a role/key drift drops the unarchived bbb row but must keep the
            // only pointer to remote-only aaa.
            record_files(
                conn,
                post_id,
                "s3",
                &[planned(
                    "originals",
                    "aaa",
                    "pixiv/x/1/originals/aaa.png",
                    true,
                )],
            )?;
            Ok(())
        })
        .unwrap();
        let rows = db.with(|conn| files(conn, post_id, "s3")).unwrap();
        assert!(
            rows.iter().any(|row| {
                row.blob_hash == "aaa"
                    && row.object_key == "pixiv/x/1/00.png"
                    && row.archived_at.is_some()
            }),
            "the archived pointer survived: {rows:?}"
        );
        assert!(!rows.iter().any(|row| row.blob_hash == "bbb"));
    }

    #[test]
    fn mirrored_copies_are_found_by_exact_hash_across_posts_and_sinks() {
        let db = db();
        let first = post_with(&db, "1");
        let second = post_with(&db, "2");
        db.with(|conn| {
            blob_row(conn, "aaa");
            blob_row(conn, "bbb");
            blob_row(conn, "ccc");
            record_files(
                conn,
                first,
                "s3",
                &[planned(
                    "originals",
                    "aaa",
                    "pixiv/x/1/originals/aaa.png",
                    true,
                )],
            )?;
            // A different file recorded for another post and sink.
            record_files(
                conn,
                second,
                "webdav",
                &[planned("published", "bbb", "pixiv/x/2/00.png", true)],
            )?;
            Ok(())
        })
        .unwrap();

        // aaa was recorded for post 1 but its provenance is the content hash
        let copies = db
            .with(|conn| copies_of_hash(conn, "aaa", &["s3", "webdav"]))
            .unwrap();
        assert_eq!(
            copies,
            vec![MirrorCopy {
                sink: "s3".into(),
                object_key: "pixiv/x/1/originals/aaa.png".into(),
            }]
        );
        assert!(
            db.with(|conn| copies_of_hash(conn, "aaa", &["webdav"]))
                .unwrap()
                .is_empty(),
            "a sink that never recorded the file is not a candidate"
        );
        assert!(
            db.with(|conn| copies_of_hash(conn, "aaa", &[]))
                .unwrap()
                .is_empty()
        );

        let recorded = db
            .with(|conn| recorded_hashes(conn, &["aaa", "bbb", "ccc"], &["s3", "webdav"]))
            .unwrap();
        assert_eq!(
            recorded,
            HashSet::from(["aaa".to_string(), "bbb".to_string()])
        );
        assert!(
            db.with(|conn| recorded_hashes(conn, &["aaa"], &["local"]))
                .unwrap()
                .is_empty()
        );
        assert!(
            db.with(|conn| recorded_hashes(conn, &[], &["s3"]))
                .unwrap()
                .is_empty()
        );
    }
}
