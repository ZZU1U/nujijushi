//! Background job bookkeeping and job history.
use crate::db::sql::{
    Connection, OptionalExtension, Row, TransactionBehavior, params, params_from_iter, types::Value,
};

use std::collections::HashMap;

use chrono::Utc;

use crate::error::Result;

use super::{fmt_ts, get_ts, get_ts_required};

#[derive(Debug, Clone, PartialEq)]
pub struct Job {
    pub id: i64,
    pub kind: String,
    pub payload: Option<String>,
    pub state: String,
    pub progress: i64,
    pub total: i64,
    pub message: Option<String>,
    pub post_id: Option<i64>,
    pub source_post_id: Option<i64>,
    /// Telegram user that asked for the import (None for CLI/web).
    pub submitted_by: Option<i64>,
    pub created_at: chrono::DateTime<Utc>,
    pub updated_at: chrono::DateTime<Utc>,
    pub started_at: Option<chrono::DateTime<Utc>>,
    pub finished_at: Option<chrono::DateTime<Utc>>,
}

impl Job {
    pub fn is_active(&self) -> bool {
        matches!(self.state.as_str(), "pending" | "running")
    }
}

const COLUMNS: &str = "id, kind, payload, state, progress, total, message, post_id, submitted_by,
     created_at, updated_at, started_at, finished_at, source_post_id";

fn from_row(row: &Row) -> Result<Job> {
    Ok(Job {
        id: row.get("id")?,
        kind: row.get("kind")?,
        payload: row.get("payload")?,
        state: row.get("state")?,
        progress: row.get("progress")?,
        total: row.get("total")?,
        message: row.get("message")?,
        post_id: row.get("post_id")?,
        source_post_id: row.get("source_post_id")?,
        submitted_by: row.get("submitted_by")?,
        created_at: get_ts_required(row, "created_at")?,
        updated_at: get_ts_required(row, "updated_at")?,
        started_at: get_ts(row, "started_at")?,
        finished_at: get_ts(row, "finished_at")?,
    })
}

pub fn create(conn: &Connection, kind: &str, payload: &str, total: i64) -> Result<i64> {
    create_for(conn, kind, payload, total, None)
}

/// Same as [`create`] but records who asked (a Telegram user id).
pub fn create_for(
    conn: &Connection,
    kind: &str,
    payload: &str,
    total: i64,
    submitted_by: Option<i64>,
) -> Result<i64> {
    let now = fmt_ts(Utc::now());
    conn.execute(
        "INSERT INTO jobs (kind, payload, state, progress, total, submitted_by, created_at, updated_at)
         VALUES (?1, ?2, 'pending', 0, ?3, ?4, ?5, ?5)",
        params![kind, payload, total, submitted_by, now],
    )?;
    conn.last_insert_rowid()
}

pub fn set_state(conn: &Connection, id: i64, state: &str, message: Option<&str>) -> Result<()> {
    conn.execute(
        "UPDATE jobs SET state = ?1, message = COALESCE(?2, message), updated_at = ?3,
             started_at = CASE WHEN ?1 = 'running' AND state = 'pending' THEN ?3 ELSE started_at END,
             finished_at = CASE WHEN ?1 IN ('done', 'failed') AND state = 'running' THEN ?3
                                WHEN ?1 = 'pending' OR (?1 = 'running' AND state = 'pending') THEN NULL
                                ELSE finished_at END
         WHERE id = ?4",
        params![state, message, fmt_ts(Utc::now()), id],
    )?;
    Ok(())
}

pub fn label_running(conn: &Connection, id: i64, message: &str) -> Result<()> {
    let changed = conn.execute(
        "UPDATE jobs SET message = ?2, updated_at = ?3 WHERE id = ?1 AND state = 'running'",
        params![id, message, fmt_ts(Utc::now())],
    )?;
    if changed == 0 {
        return Err(crate::error::Error::invalid(
            "The job was interrupted. Retry it from Jobs.",
        ));
    }
    Ok(())
}

pub fn progress(conn: &Connection, id: i64, done: i64, total: i64) -> Result<()> {
    conn.execute(
        "UPDATE jobs SET progress = ?1, total = ?2, updated_at = ?3 WHERE id = ?4",
        params![done, total, fmt_ts(Utc::now()), id],
    )?;
    Ok(())
}

pub fn attach_post(conn: &Connection, id: i64, post_id: i64) -> Result<()> {
    conn.execute(
        "UPDATE jobs SET post_id = ?1 WHERE id = ?2",
        params![post_id, id],
    )?;
    Ok(())
}

pub(crate) fn attach_source(conn: &Connection, id: i64, source_post_id: i64) -> Result<()> {
    conn.execute(
        "UPDATE jobs SET source_post_id = (SELECT id FROM source_posts WHERE id = ?1)
        WHERE id = ?2",
        params![source_post_id, id],
    )?;
    Ok(())
}

pub fn get(conn: &Connection, id: i64) -> Result<Option<Job>> {
    conn.query_row(
        &format!("SELECT {COLUMNS} FROM jobs WHERE id = ?1"),
        [id],
        from_row,
    )
    .optional()
}

pub fn latest_kind(conn: &Connection, kind: &str) -> Result<Option<Job>> {
    conn.query_row(
        &format!("SELECT {COLUMNS} FROM jobs WHERE kind = ?1 ORDER BY id DESC LIMIT 1"),
        [kind],
        from_row,
    )
    .optional()
}

pub(crate) fn enqueue_cleanup(conn: &mut Connection, payload: &str) -> Result<Option<i64>> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let active: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM jobs WHERE kind = 'storage_cleanup' AND state IN ('pending', 'running'))",
        [],
        |row| row.get(0),
    )?;
    if active {
        return Ok(None);
    }
    let id = create(&tx, "storage_cleanup", payload, 0)?;
    tx.commit()?;
    Ok(Some(id))
}

pub fn list(conn: &Connection, limit: i64) -> Result<Vec<Job>> {
    list_before(conn, limit, None)
}

#[derive(serde::Serialize)]
pub(crate) struct JobDestination {
    pub id: i64,
    pub title: String,
}

#[derive(serde::Serialize)]
pub(crate) struct JobRelated {
    pub channel: Option<JobDestination>,
    pub post_id: Option<i64>,
    pub watch: Option<JobDestination>,
}

/// Resolve the records still present for a page of jobs without a query per row.
/// Channel and queue IDs can be reused after deletion; don't use a newer row.
pub(crate) fn related(conn: &Connection, jobs: &[Job]) -> Result<HashMap<i64, JobRelated>> {
    if jobs.is_empty() {
        return Ok(HashMap::new());
    }
    let ids = jobs.iter().map(|job| job.id).collect::<Vec<_>>();
    let dialect = conn.dialect();
    let number = format!(
        "CASE WHEN {} THEN {} END",
        dialect.integer_like("j.payload"),
        dialect.as_int("j.payload")
    );
    let import_channel = format!(
        "CASE WHEN j.kind = 'import_queue' THEN {} END",
        dialect.json_int("j.payload", "channel_id")
    );
    let sql = format!(
        "WITH targets AS (
            SELECT j.*,
                {number} AS number,
                {import_channel} AS import_channel
            FROM jobs j WHERE j.id IN ({})
         )
         SELECT j.id, c.id, c.title, p.id, w.id, w.name
         FROM targets j
         LEFT JOIN queue q ON j.kind = 'publish_item' AND q.id = j.number
            AND julianday(q.added_at) <= julianday(j.created_at)
         LEFT JOIN channels c ON c.id = CASE j.kind
            WHEN 'publish_item' THEN q.channel_id
            WHEN 'publish_channel' THEN j.number
            WHEN 'flush_channel' THEN j.number
            WHEN 'import_queue' THEN j.import_channel END
            AND julianday(c.created_at) <= julianday(j.created_at)
         LEFT JOIN posts p ON p.id = COALESCE(j.post_id, q.post_id,
            CASE WHEN j.kind IN ('suggest_tags', 'suggest_rating') THEN j.number END)
            AND julianday(p.imported_at) <= julianday(COALESCE(j.finished_at, j.updated_at))
         LEFT JOIN watched_sources w ON j.kind = 'watch_check' AND w.id = j.number",
        crate::db::sql::placeholders(1, ids.len())
    );
    let mut stmt = conn.prepare_cached(&sql)?;
    let rows = stmt.query_map(params_from_iter(ids), |row| {
        let destination = |id, title| -> Result<Option<JobDestination>> {
            Ok(match row.get::<_, Option<i64>>(id)? {
                Some(id) => Some(JobDestination {
                    id,
                    title: row.get(title)?,
                }),
                None => None,
            })
        };
        Ok((
            row.get(0)?,
            JobRelated {
                channel: destination(1, 2)?,
                post_id: row.get(3)?,
                watch: destination(4, 5)?,
            },
        ))
    })?;
    rows.collect::<Result<_>>()
}

/// Newest jobs with an exclusive id cursor. New arrivals at the top therefore
/// cannot duplicate or skip an older page while the user scrolls.
pub fn list_before(conn: &Connection, limit: i64, before: Option<i64>) -> Result<Vec<Job>> {
    list_before_filtered(conn, None, None, limit, before)
}

/// Newest jobs of one kind with an exclusive id cursor.
pub fn list_before_kind(
    conn: &Connection,
    kind: &str,
    limit: i64,
    before: Option<i64>,
) -> Result<Vec<Job>> {
    list_before_filtered(conn, Some(kind), None, limit, before)
}

/// Newest jobs matching optional kind/state filters, with an exclusive cursor.
pub fn list_before_filtered(
    conn: &Connection,
    kind: Option<&str>,
    state: Option<&str>,
    limit: i64,
    before: Option<i64>,
) -> Result<Vec<Job>> {
    let limit = limit.clamp(1, 100);
    let (mut clauses, mut values) = job_filter(kind, state);
    if let Some(before) = before {
        clauses.push("id < ?".into());
        values.push(Value::Integer(before));
    }
    let where_clause = if clauses.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", clauses.join(" AND "))
    };
    let sql = format!(
        "SELECT {COLUMNS} FROM jobs{where_clause} ORDER BY id DESC LIMIT ?{}",
        values.len() + 1
    );
    values.push(Value::Integer(limit));
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params_from_iter(values), from_row)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// Newest jobs of several kinds with an exclusive id cursor.
pub fn list_before_kinds(
    conn: &Connection,
    kinds: &[&str],
    limit: i64,
    before: Option<i64>,
) -> Result<Vec<Job>> {
    let limit = limit.clamp(1, 100);
    let mut clauses = vec![format!("kind IN ({})", vec!["?"; kinds.len()].join(", "))];
    let mut values: Vec<Value> = kinds
        .iter()
        .map(|kind| Value::Text((*kind).into()))
        .collect();
    if let Some(before) = before {
        clauses.push("id < ?".into());
        values.push(Value::Integer(before));
    }
    let sql = format!(
        "SELECT {COLUMNS} FROM jobs WHERE {} ORDER BY id DESC LIMIT ?{}",
        clauses.join(" AND "),
        values.len() + 1
    );
    values.push(Value::Integer(limit));
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params_from_iter(values), from_row)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// Count jobs newer than `after` that match the optional filters.
pub fn count_after(
    conn: &Connection,
    after: i64,
    kind: Option<&str>,
    state: Option<&str>,
) -> Result<i64> {
    let (mut clauses, mut values) = job_filter(kind, state);
    clauses.push("id > ?".into());
    values.push(Value::Integer(after));
    let sql = format!("SELECT COUNT(*) FROM jobs WHERE {}", clauses.join(" AND "));
    conn.query_row(&sql, params_from_iter(values), |row| row.get(0))
}

fn job_filter(kind: Option<&str>, state: Option<&str>) -> (Vec<String>, Vec<Value>) {
    let mut clauses = Vec::new();
    let mut values = Vec::new();
    if let Some(kind) = kind.filter(|value| !value.trim().is_empty()) {
        clauses.push("kind = ?".to_string());
        values.push(Value::Text(kind.to_string()));
    }
    if let Some(state) = state.filter(|value| !value.trim().is_empty()) {
        clauses.push("state = ?".to_string());
        values.push(Value::Text(state.to_string()));
    }
    (clauses, values)
}

/// Id of a `pending`/`running` job with this kind and payload, if one exists.
///
/// Used to refuse a duplicate request (two "publish this channel" clicks) while
/// the first one is still in the worker.
pub fn find_active(conn: &Connection, kind: &str, payload: &str) -> Result<Option<i64>> {
    find_active_job(conn, kind, payload, false)
}

pub(crate) fn find_active_operator_import(conn: &Connection, payload: &str) -> Result<Option<i64>> {
    find_active_job(conn, crate::jobs::KIND_IMPORT, payload, true)
}

fn find_active_job(
    conn: &Connection,
    kind: &str,
    payload: &str,
    operator_only: bool,
) -> Result<Option<i64>> {
    conn.query_row(
        "SELECT id FROM jobs WHERE kind = ?1 AND payload = ?2
               AND state IN ('pending', 'running') AND (NOT ?3 OR submitted_by IS NULL)
               ORDER BY id DESC LIMIT 1",
        params![kind, payload, operator_only],
        |row| row.get(0),
    )
    .optional()
}

/// Active publishing work and five recent results for one channel.
pub fn channel_publish_activity(conn: &Connection, channel_id: i64) -> Result<Vec<Job>> {
    let mut stmt = conn.prepare(&format!(
        "WITH channel_jobs AS (
             SELECT {COLUMNS} FROM jobs
              WHERE (kind IN ('publish_channel', 'flush_channel')
                     AND payload = CAST(CAST(?1 AS INTEGER) AS TEXT))
                OR (kind = 'publish_item' AND EXISTS (
                    SELECT 1 FROM queue q WHERE q.id = CAST(jobs.payload AS INTEGER)
                    AND q.channel_id = ?1 AND jobs.created_at >= q.added_at
                ))
         )
         SELECT * FROM channel_jobs WHERE state IN ('pending', 'running')
         UNION ALL
         SELECT * FROM (SELECT * FROM channel_jobs
              WHERE state NOT IN ('pending', 'running') ORDER BY id DESC LIMIT 5) AS recent
         ORDER BY id DESC"
    ))?;
    stmt.query_map([channel_id], from_row)?
        .collect::<Result<_>>()
}

/// How many jobs of this kind are waiting for a worker slot (`pending`).
pub fn count_pending(conn: &Connection, kind: &str) -> Result<i64> {
    conn.query_row(
        "SELECT COUNT(*) FROM jobs WHERE kind = ?1 AND state = 'pending'",
        [kind],
        |row| row.get(0),
    )
}

/// Fail jobs left pending or running by a previous process. The restart time
/// is not the time the job stopped, so don't record it as `finished_at`.
pub fn reconcile_except(conn: &Connection, kinds: &[&str]) -> Result<usize> {
    let placeholders = vec!["?"; kinds.len()].join(", ");
    let sql = format!(
        "UPDATE jobs SET state = 'failed', message = 'interrupted by restart', updated_at = ?
         WHERE state IN ('pending', 'running') AND kind NOT IN ({placeholders})"
    );
    let now = fmt_ts(Utc::now());
    conn.execute(
        &sql,
        params_from_iter(std::iter::once(now.as_str()).chain(kinds.iter().copied())),
    )
}

pub fn interrupt_kind(conn: &Connection, kind: &str) -> Result<usize> {
    conn.execute(
        "UPDATE jobs SET state = 'failed', message = 'interrupted by restart', updated_at = ?1
         WHERE kind = ?2 AND state = 'running'",
        params![fmt_ts(Utc::now()), kind],
    )
}

pub fn running_of(conn: &Connection, kind: &str) -> Result<Vec<Job>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM jobs WHERE kind = ?1 AND state = 'running'"
    ))?;
    stmt.query_map([kind], from_row)?.collect::<Result<_>>()
}

pub fn interrupt_running(conn: &Connection, id: i64) -> Result<usize> {
    conn.execute(
        "UPDATE jobs SET state = 'failed', message = 'interrupted by restart', updated_at = ?2
         WHERE id = ?1 AND state = 'running'",
        params![id, fmt_ts(Utc::now())],
    )
}

/// Atomically take up to `limit` pending jobs of any kind (state -> running).
pub fn claim_pending(conn: &Connection, limit: i64) -> Result<Vec<Job>> {
    claim_matching(conn, "", &[], limit)
}

/// Same, but only jobs whose `kind` is one of `kinds`.
///
/// The worker uses this to keep publish/upload jobs out of the import slots: a
/// gallery-dl run can take minutes, and a queued "publish now" must not wait
/// behind it.
pub fn claim_pending_of(conn: &Connection, kinds: &[&str], limit: i64) -> Result<Vec<Job>> {
    if kinds.is_empty() || limit <= 0 {
        return Ok(Vec::new());
    }
    // the placeholders and the `kind` list are built here, never from user input
    let placeholders = vec!["?"; kinds.len()].join(", ");
    let filter = format!(" AND kind IN ({placeholders})");
    claim_matching(conn, &filter, kinds, limit)
}

fn claim_matching(conn: &Connection, filter: &str, kinds: &[&str], limit: i64) -> Result<Vec<Job>> {
    let ids: Vec<i64> = {
        let sql = format!(
            "SELECT id FROM jobs WHERE state = 'pending'{filter} ORDER BY id LIMIT ?{}",
            kinds.len() + 1
        );
        let mut stmt = conn.prepare(&sql)?;
        let bound = kinds
            .iter()
            .map(|kind| crate::db::sql::types::Value::Text(kind.to_string()))
            .chain(std::iter::once(crate::db::sql::types::Value::Integer(
                limit,
            )));
        let rows = stmt.query_map(params_from_iter(bound), |row| row.get::<_, i64>(0))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        out
    };
    // A worker only receives the claims if this whole batch is committed.
    // A full SQLite disk midway through must not strand earlier rows as running.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut claimed = Vec::new();
    for id in ids {
        let updated = tx.execute(
            "UPDATE jobs SET state = 'running', started_at = ?1, updated_at = ?1
             WHERE id = ?2 AND state = 'pending'",
            params![fmt_ts(Utc::now()), id],
        )?;
        if updated > 0
            && let Some(job) = get(&tx, id)?
        {
            claimed.push(job);
        }
    }
    tx.commit()?;
    Ok(claimed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> crate::db::Db {
        crate::db::Db::open_in_memory().unwrap()
    }

    #[test]
    fn find_active_ignores_finished_jobs() {
        let db = db();
        let id = db
            .with(|conn| create(conn, "publish_channel", "7", 0))
            .unwrap();
        // pending and running both count: a second click must be refused
        for state in ["pending", "running"] {
            db.with({
                let state = state.to_string();
                move |conn| set_state(conn, id, &state, None)
            })
            .unwrap();
            assert_eq!(
                db.with(|conn| find_active(conn, "publish_channel", "7"))
                    .unwrap(),
                Some(id),
                "a {state} job blocks the duplicate"
            );
        }
        // a different payload, or another kind, is a different action
        assert_eq!(
            db.with(|conn| find_active(conn, "publish_channel", "8"))
                .unwrap(),
            None
        );
        assert_eq!(
            db.with(|conn| find_active(conn, "publish_item", "7"))
                .unwrap(),
            None
        );
        // finished jobs no longer block anything
        for state in ["done", "failed"] {
            db.with({
                let state = state.to_string();
                move |conn| set_state(conn, id, &state, None)
            })
            .unwrap();
            assert_eq!(
                db.with(|conn| find_active(conn, "publish_channel", "7"))
                    .unwrap(),
                None,
                "a {state} job does not block"
            );
        }
    }

    #[test]
    fn claim_pending_of_takes_only_the_kinds_asked_for() {
        let db = db();
        let import = db.with(|conn| create(conn, "import", "a", 0)).unwrap();
        let publish = db
            .with(|conn| create(conn, "publish_channel", "1", 0))
            .unwrap();
        db.with(|conn| create(conn, "import", "b", 0)).unwrap();

        // the quick claim takes the publish and leaves every import alone
        let quick = db
            .with(|conn| claim_pending_of(conn, &["publish_channel", "publish_item"], 4))
            .unwrap();
        assert_eq!(
            quick.iter().map(|job| job.id).collect::<Vec<_>>(),
            vec![publish],
            "publish jobs are claimed outside the import slots"
        );

        // a zero limit claims nothing: no import slot is free
        assert!(
            db.with(|conn| claim_pending_of(conn, &["import"], 0))
                .unwrap()
                .is_empty()
        );
        // and the import claim only ever sees imports
        let imports = db
            .with(|conn| claim_pending_of(conn, &["import"], 5))
            .unwrap();
        assert_eq!(imports.len(), 2, "both queued imports wait for a slot");
        assert_eq!(imports[0].id, import);
        assert!(imports.iter().all(|job| job.kind == "import"));
    }

    #[test]
    fn sqlite_full_rolls_back_all_claims_in_the_batch() {
        db().with(|conn| {
            let first = create(conn, "import", "first", 0)?;
            let second = create(conn, "import", "second", 0)?;
            let pages: u32 = conn.query_row("PRAGMA page_count", [], |row| row.get(0))?;
            conn.pragma_update(None, "max_page_count", pages)?;
            // Force an SQLite allocation failure on the second claim only.
            conn.execute_batch(&format!(
                "CREATE TEMP TRIGGER fail_second_claim AFTER UPDATE OF state ON jobs
                 WHEN NEW.id = {second} AND NEW.state = 'running' BEGIN
                   UPDATE jobs SET message = zeroblob(1048576) WHERE id = NEW.id;
                 END;"
            ))?;
            let error = claim_pending(conn, 2).unwrap_err();
            assert!(error.is_storage_full(), "{error}");
            assert_eq!(get(conn, first)?.unwrap().state, "pending");
            assert_eq!(get(conn, second)?.unwrap().state, "pending");
            conn.execute_batch("DROP TRIGGER fail_second_claim;")?;
            assert_eq!(claim_pending(conn, 2)?.len(), 2);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn job_timing_tracks_state_transitions_not_progress_updates() {
        let db = db();
        db.with(|conn| {
            let id = create(conn, "import", "example", 0)?;
            let pending = get(conn, id)?.unwrap();
            assert_eq!(pending.started_at, None);
            assert_eq!(pending.finished_at, None);

            let running = claim_pending(conn, 1)?.pop().unwrap();
            assert_eq!(running.started_at, Some(running.updated_at));
            assert_eq!(running.finished_at, None);
            // A worker can label an already-claimed job by setting 'running' again.
            set_state(conn, id, "running", Some("importing"))?;
            progress(conn, id, 1, 2)?;
            assert_eq!(get(conn, id)?.unwrap().started_at, running.started_at);

            set_state(conn, id, "failed", Some("fixture failure"))?;
            let failed = get(conn, id)?.unwrap();
            assert_eq!(failed.finished_at, Some(failed.updated_at));
            set_state(conn, id, "failed", Some("updated failure"))?;
            assert_eq!(get(conn, id)?.unwrap().finished_at, failed.finished_at);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn count_pending_counts_only_waiting_jobs_of_that_kind() {
        let db = db();
        for kind in ["import", "import", "publish_channel"] {
            db.with({
                let kind = kind.to_string();
                move |conn| create(conn, &kind, "x", 0)
            })
            .unwrap();
        }
        assert_eq!(
            db.with(|conn| count_pending(conn, "import")).unwrap(),
            2,
            "imports wait for a slot"
        );
        // the worker claimed one import, so one import is left waiting …
        db.with(|conn| claim_pending(conn, 1)).unwrap();
        assert_eq!(db.with(|conn| count_pending(conn, "import")).unwrap(), 1);
        // … and the count is per kind: the queued publish is untouched by it
        assert_eq!(
            db.with(|conn| count_pending(conn, "publish_channel"))
                .unwrap(),
            1,
            "publishing is not what /import reports"
        );
    }
}
