//! Persistence for media embeddings, failure backoff and nearest-neighbour search.
//!
//! Vectors are stored as little-endian `f32` blobs tagged with their model name
//! and dimension. Every read and search filters on both the model and the
//! dimension, so a changed model or a resized embedding space never mixes with
//! older rows. Search is a Rust cosine scan over the matching rows; the SQL is
//! portable across SQLite, PostgreSQL and MySQL.

use std::collections::BTreeMap;

use chrono::{DateTime, Duration, Utc};

use crate::db::sql::{Connection, OptionalExtension, Value, params, params_from_iter};
use crate::error::{Error, Result};

use super::{fmt_ts, parse_ts};

/// Extensions that can be sent to the still-image embedding sidecar. Video
/// extensions are intentionally absent; animated still formats (GIF, APNG,
/// animated WebP) are filtered by the indexer before a request is made.
pub const STILL_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "webp", "gif", "bmp", "avif"];
const STILL_EXTS_SQL: &str = "('jpg', 'jpeg', 'png', 'webp', 'gif', 'bmp', 'avif')";
const BACKOFF_BASE_SECS: i64 = 30;
const BACKOFF_CAP_SECS: i64 = 3600;
const MAX_ERROR_CHARS: usize = 500;
const RETRY_READY: &str = "1970-01-01T00:00:00+00:00";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingBlob {
    pub blob_hash: String,
    pub ext: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SearchHit {
    pub post_id: i64,
    pub blob_hash: String,
    pub score: f32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub attempts: i64,
    pub last_error: Option<String>,
    /// `None` when the blob was permanently skipped (an animated image).
    pub next_attempt_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Status {
    /// Distinct eligible still-image blobs referenced by saved posts.
    pub total: i64,
    /// Eligible blobs with an embedding for the requested model and dimension.
    pub embedded: i64,
    /// Eligible blobs with no current embedding that are ready to process now.
    pub pending: i64,
    /// Eligible blobs waiting for their failure backoff to elapse.
    pub failed: i64,
    /// Eligible blobs permanently skipped (for example animated images).
    pub skipped: i64,
}

fn dimensions_i64(dimensions: usize) -> Result<i64> {
    if dimensions == 0 {
        return Err(Error::invalid("embedding dimensions must be positive"));
    }
    i64::try_from(dimensions).map_err(|_| Error::invalid("embedding dimensions are too large"))
}

fn validate_model(model: &str) -> Result<()> {
    if model.is_empty() || model.len() > 255 || model.chars().any(char::is_control) {
        return Err(Error::invalid(
            "embedding model name must be 1-255 printable characters",
        ));
    }
    Ok(())
}

fn sanitize_error(error: &str) -> String {
    let cleaned: String = error
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .take(MAX_ERROR_CHARS)
        .collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        "embedding failed".to_string()
    } else {
        cleaned.to_string()
    }
}

/// Encode a vector as little-endian IEEE-754 `f32` values.
pub fn encode_vector(vector: &[f32]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(vector.len() * 4);
    for value in vector {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    bytes
}

/// Decode little-endian `f32` values and reject corrupt or non-finite rows.
pub fn decode_vector(bytes: &[u8], dimensions: usize) -> Result<Vec<f32>> {
    let expected = dimensions
        .checked_mul(4)
        .ok_or_else(|| Error::DbType("embedding dimensions overflow".into()))?;
    if bytes.len() != expected {
        return Err(Error::DbType(format!(
            "embedding vector has {} bytes, expected {expected}",
            bytes.len()
        )));
    }
    let mut vector = Vec::with_capacity(dimensions);
    for chunk in bytes.chunks_exact(4) {
        let value = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        if !value.is_finite() {
            return Err(Error::DbType(
                "embedding vector contains a non-finite value".into(),
            ));
        }
        vector.push(value);
    }
    Ok(vector)
}

/// Store one embedding row and clear any failure backoff for that blob/model.
pub fn store(
    conn: &Connection,
    blob_hash: &str,
    model: &str,
    dimensions: usize,
    vector: &[f32],
) -> Result<()> {
    validate_model(model)?;
    let dims = dimensions_i64(dimensions)?;
    if vector.len() != dimensions {
        return Err(Error::invalid(format!(
            "embedding has {} values, expected {dimensions}",
            vector.len()
        )));
    }
    if vector.iter().any(|value| !value.is_finite()) {
        return Err(Error::invalid(
            "embedding vector contains a non-finite value",
        ));
    }
    let encoded = encode_vector(vector);
    let created_at = fmt_ts(Utc::now());
    let tx = conn.transaction()?;
    tx.execute(
        "INSERT INTO media_embeddings (blob_hash, model, dimensions, vector, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (blob_hash, model) DO UPDATE SET
             dimensions = excluded.dimensions,
             vector = excluded.vector,
             created_at = excluded.created_at",
        params![blob_hash, model, dims, encoded, created_at],
    )?;
    tx.execute(
        "DELETE FROM embedding_failures WHERE blob_hash = ?1 AND model = ?2",
        params![blob_hash, model],
    )?;
    tx.commit()?;
    Ok(())
}

/// Load the vector for exactly this model and dimension. Rows for another
/// model or dimension are ignored, and a row with a corrupt byte length errors.
pub fn load(
    conn: &Connection,
    blob_hash: &str,
    model: &str,
    dimensions: usize,
) -> Result<Option<Vec<f32>>> {
    let dims = dimensions_i64(dimensions)?;
    let bytes: Option<Vec<u8>> = conn
        .query_row(
            "SELECT vector FROM media_embeddings
             WHERE blob_hash = ?1 AND model = ?2 AND dimensions = ?3",
            params![blob_hash, model, dims],
            |row| row.get(0),
        )
        .optional()?;
    bytes
        .map(|data| decode_vector(&data, dimensions))
        .transpose()
}

/// First still-image embedding for a post in the requested space, in gallery order.
pub fn vector_for_post(
    conn: &Connection,
    post_id: i64,
    model: &str,
    dimensions: usize,
) -> Result<Option<Vec<f32>>> {
    let dims = dimensions_i64(dimensions)?;
    let mut statement = conn.prepare(
        "SELECT e.vector
         FROM media m
         JOIN media_embeddings e ON e.blob_hash = m.blob_hash
              AND e.model = ?2 AND e.dimensions = ?3
         WHERE m.post_id = ?1 AND m.is_video = 0
         ORDER BY m.ordinal, m.blob_hash",
    )?;
    let rows = statement.query_map(params![post_id, model, dims], |row| {
        row.get::<_, Vec<u8>>(0)
    })?;
    for row in rows {
        let bytes = row?;
        if let Ok(vector) = decode_vector(&bytes, dimensions) {
            return Ok(Some(vector));
        }
    }
    Ok(None)
}

fn pending_at(
    conn: &Connection,
    model: &str,
    dimensions: usize,
    now: DateTime<Utc>,
    limit: i64,
) -> Result<Vec<PendingBlob>> {
    let dims = dimensions_i64(dimensions)?;
    if limit <= 0 {
        return Ok(Vec::new());
    }
    let now_text = fmt_ts(now);
    let sql = format!(
        "SELECT DISTINCT b.hash, b.ext
         FROM media m
         JOIN posts p ON p.id = m.post_id
         JOIN blobs b ON b.hash = m.blob_hash
         LEFT JOIN media_embeddings e
           ON e.blob_hash = b.hash AND e.model = ?1 AND e.dimensions = ?2
         LEFT JOIN embedding_failures f
           ON f.blob_hash = b.hash AND f.model = ?1
         WHERE m.is_video = 0
           AND b.ext IN {STILL_EXTS_SQL}
           AND e.blob_hash IS NULL
           AND (
             f.blob_hash IS NULL
             OR (f.next_attempt_at IS NOT NULL AND f.next_attempt_at <= ?3)
           )
         ORDER BY b.hash
         LIMIT ?4"
    );
    let mut statement = conn.prepare(&sql)?;
    let rows = statement.query_map(params![model, dims, now_text, limit], |row| {
        Ok(PendingBlob {
            blob_hash: row.get(0)?,
            ext: row.get(1)?,
        })
    })?;
    rows.collect()
}

/// Distinct still-image blobs on saved posts that are missing this model's
/// embedding and are not in a failure backoff or permanently skipped.
pub fn pending(
    conn: &Connection,
    model: &str,
    dimensions: usize,
    limit: i64,
) -> Result<Vec<PendingBlob>> {
    pending_at(conn, model, dimensions, Utc::now(), limit)
}

/// Deterministic pending query with an explicit clock (for retry/backoff tests).
pub fn pending_with_clock(
    conn: &Connection,
    model: &str,
    dimensions: usize,
    now: DateTime<Utc>,
    limit: i64,
) -> Result<Vec<PendingBlob>> {
    pending_at(conn, model, dimensions, now, limit)
}

pub fn has_pending(conn: &Connection, model: &str, dimensions: usize) -> Result<bool> {
    Ok(!pending_at(conn, model, dimensions, Utc::now(), 1)?.is_empty())
}

/// Exponential backoff after `attempts` failures: 30 s, 60 s, ... capped at 1 h.
fn backoff_secs(attempts: i64) -> i64 {
    let exponent = (attempts.max(1) - 1).clamp(0, 8) as u32;
    (BACKOFF_BASE_SECS << exponent).min(BACKOFF_CAP_SECS)
}

/// Record a failed embedding attempt and schedule its retry with backoff.
/// Returns false when the blob is already permanently skipped or still inside
/// an earlier backoff window.
pub fn record_failure(
    conn: &Connection,
    blob_hash: &str,
    model: &str,
    error: &str,
) -> Result<bool> {
    record_failure_with_clock(conn, blob_hash, model, error, Utc::now())
}

/// Deterministic failure/backoff recording with an explicit clock.
pub fn record_failure_with_clock(
    conn: &Connection,
    blob_hash: &str,
    model: &str,
    error: &str,
    now: DateTime<Utc>,
) -> Result<bool> {
    validate_model(model)?;
    let message = sanitize_error(error);
    let existing: Option<(i64, Option<String>)> = conn
        .query_row(
            "SELECT attempts, next_attempt_at FROM embedding_failures
             WHERE blob_hash = ?1 AND model = ?2",
            params![blob_hash, model],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    match existing {
        None => {
            let next = fmt_ts(now + Duration::seconds(backoff_secs(1)));
            let inserted = conn.execute(
                "INSERT OR IGNORE INTO embedding_failures
                     (blob_hash, model, attempts, last_error, next_attempt_at)
                 VALUES (?1, ?2, 1, ?3, ?4)",
                params![blob_hash, model, message, next],
            )?;
            Ok(inserted > 0)
        }
        Some((_, None)) => Ok(false),
        Some((attempts, Some(next_raw))) => {
            if parse_ts(&next_raw).is_some_and(|next| next > now) {
                return Ok(false);
            }
            let attempts = attempts.max(0).saturating_add(1);
            let next = fmt_ts(now + Duration::seconds(backoff_secs(attempts)));
            let updated = conn.execute(
                "UPDATE embedding_failures
                 SET attempts = ?3, last_error = ?4, next_attempt_at = ?5
                 WHERE blob_hash = ?1 AND model = ?2 AND next_attempt_at IS NOT NULL",
                params![blob_hash, model, attempts, message, next],
            )?;
            Ok(updated > 0)
        }
    }
}

/// Permanently exclude a blob from indexing for this model (for example an
/// animated image). The row lives in `embedding_failures` with a NULL
/// `next_attempt_at`, which the pending query never claims again.
pub fn mark_skipped(conn: &Connection, blob_hash: &str, model: &str, reason: &str) -> Result<()> {
    validate_model(model)?;
    let reason = sanitize_error(reason);
    conn.execute(
        "INSERT INTO embedding_failures
             (blob_hash, model, attempts, last_error, next_attempt_at)
         VALUES (?1, ?2, 0, ?3, NULL)
         ON CONFLICT (blob_hash, model) DO UPDATE SET
             attempts = 0,
             last_error = excluded.last_error,
             next_attempt_at = NULL",
        params![blob_hash, model, reason],
    )?;
    Ok(())
}

/// Remove a failure/skip row for one blob/model.
pub fn clear_failure(conn: &Connection, blob_hash: &str, model: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM embedding_failures WHERE blob_hash = ?1 AND model = ?2",
        params![blob_hash, model],
    )?;
    Ok(())
}

/// Make backed-off failures due immediately without resetting attempt counts.
/// Permanently skipped rows stay skipped.
pub fn retry_failed(conn: &Connection, model: &str) -> Result<usize> {
    conn.execute(
        "UPDATE embedding_failures SET next_attempt_at = ?2
         WHERE model = ?1 AND next_attempt_at IS NOT NULL",
        params![model, RETRY_READY],
    )
}

/// Read the failure/skip row for a blob/model, if any.
pub fn failure(conn: &Connection, blob_hash: &str, model: &str) -> Result<Option<Failure>> {
    conn.query_row(
        "SELECT attempts, last_error, next_attempt_at FROM embedding_failures
         WHERE blob_hash = ?1 AND model = ?2",
        params![blob_hash, model],
        |row| {
            let attempts: i64 = row.get(0)?;
            let last_error: Option<String> = row.get(1)?;
            let next_raw: Option<String> = row.get(2)?;
            Ok(Failure {
                attempts,
                last_error,
                next_attempt_at: next_raw.as_deref().and_then(parse_ts),
            })
        },
    )
    .optional()
}

fn status_at(
    conn: &Connection,
    model: &str,
    dimensions: usize,
    now: DateTime<Utc>,
) -> Result<Status> {
    let dims = dimensions_i64(dimensions)?;
    let now_text = fmt_ts(now);
    let sql = format!(
        "SELECT
            COUNT(DISTINCT b.hash),
            COUNT(DISTINCT CASE WHEN e.blob_hash IS NOT NULL THEN b.hash END),
            COUNT(DISTINCT CASE
                WHEN e.blob_hash IS NULL
                 AND (f.blob_hash IS NULL
                      OR (f.next_attempt_at IS NOT NULL AND f.next_attempt_at <= ?3))
                THEN b.hash END),
            COUNT(DISTINCT CASE
                WHEN e.blob_hash IS NULL
                 AND f.next_attempt_at IS NOT NULL AND f.next_attempt_at > ?3
                THEN b.hash END),
            COUNT(DISTINCT CASE
                WHEN e.blob_hash IS NULL
                 AND f.blob_hash IS NOT NULL AND f.next_attempt_at IS NULL
                THEN b.hash END)
         FROM media m
         JOIN posts p ON p.id = m.post_id
         JOIN blobs b ON b.hash = m.blob_hash
         LEFT JOIN media_embeddings e
           ON e.blob_hash = b.hash AND e.model = ?1 AND e.dimensions = ?2
         LEFT JOIN embedding_failures f
           ON f.blob_hash = b.hash AND f.model = ?1
         WHERE m.is_video = 0 AND b.ext IN {STILL_EXTS_SQL}"
    );
    conn.query_row(&sql, params![model, dims, now_text], |row| {
        Ok(Status {
            total: row.get(0)?,
            embedded: row.get(1)?,
            pending: row.get(2)?,
            failed: row.get(3)?,
            skipped: row.get(4)?,
        })
    })
}

/// Counts for the requested embedding space. The four parts partition `total`.
pub fn status(conn: &Connection, model: &str, dimensions: usize) -> Result<Status> {
    status_at(conn, model, dimensions, Utc::now())
}

/// Deterministic status counts with an explicit clock.
pub fn status_with_clock(
    conn: &Connection,
    model: &str,
    dimensions: usize,
    now: DateTime<Utc>,
) -> Result<Status> {
    status_at(conn, model, dimensions, now)
}

fn query_norm(vector: &[f32]) -> f64 {
    vector
        .iter()
        .map(|value| {
            let value = f64::from(*value);
            value * value
        })
        .sum::<f64>()
        .sqrt()
}

fn cosine(query: &[f32], query_norm: f64, vector: &[f32]) -> Option<f32> {
    let mut dot = 0.0_f64;
    let mut vector_sq = 0.0_f64;
    for (left, right) in query.iter().zip(vector) {
        let left = f64::from(*left);
        let right = f64::from(*right);
        dot += left * right;
        vector_sq += right * right;
    }
    let norm = vector_sq.sqrt();
    if !norm.is_finite() || norm <= 1e-12 {
        return None;
    }
    let score = dot / (query_norm * norm);
    score.is_finite().then_some(score as f32)
}

/// Rank saved posts by cosine similarity to `query` in one model/dimension
/// space. Multiple matching images of the same post collapse to its best hit;
/// ties sort by ascending post ID. Rows for another model or dimension, video
/// media, and `exclude_post_id` never appear.
pub fn search(
    conn: &Connection,
    model: &str,
    dimensions: usize,
    query: &[f32],
    exclude_post_id: Option<i64>,
    limit: usize,
) -> Result<Vec<SearchHit>> {
    let dims = dimensions_i64(dimensions)?;
    if query.len() != dimensions || query.iter().any(|value| !value.is_finite()) {
        return Err(Error::invalid(
            "search vector does not match the embedding dimensions",
        ));
    }
    if limit == 0 {
        return Ok(Vec::new());
    }
    let query_norm = query_norm(query);
    if !query_norm.is_finite() || query_norm <= 1e-12 {
        return Ok(Vec::new());
    }
    let mut values = vec![Value::Text(model.to_string()), Value::Integer(dims)];
    let mut sql = String::from(
        "SELECT m.post_id, m.blob_hash, e.vector
         FROM media_embeddings e
         JOIN media m ON m.blob_hash = e.blob_hash
         WHERE e.model = ?1 AND e.dimensions = ?2 AND m.is_video = 0",
    );
    if let Some(exclude) = exclude_post_id {
        sql.push_str(" AND m.post_id <> ?3");
        values.push(Value::Integer(exclude));
    }
    sql.push_str(" ORDER BY m.post_id, m.ordinal, m.blob_hash");
    let mut statement = conn.prepare(&sql)?;
    let rows = statement.query_map(params_from_iter(values), |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, Vec<u8>>(2)?,
        ))
    })?;
    let mut best: BTreeMap<i64, (String, f32)> = BTreeMap::new();
    for row in rows {
        let (post_id, blob_hash, bytes) = row?;
        let Ok(vector) = decode_vector(&bytes, dimensions) else {
            continue;
        };
        let Some(score) = cosine(query, query_norm, &vector) else {
            continue;
        };
        match best.get(&post_id) {
            Some((_, current)) if score <= *current => {}
            _ => {
                best.insert(post_id, (blob_hash, score));
            }
        }
    }
    let mut hits: Vec<SearchHit> = best
        .into_iter()
        .map(|(post_id, (blob_hash, score))| SearchHit {
            post_id,
            blob_hash,
            score,
        })
        .collect();
    hits.sort_by(|left, right| {
        right
            .score
            .total_cmp(&left.score)
            .then_with(|| left.post_id.cmp(&right.post_id))
    });
    hits.truncate(limit);
    Ok(hits)
}

/// Seed the multi-post embedding fixture used by the indexer integration tests.
#[cfg(test)]
pub(crate) fn seed_index_test_fixture(conn: &Connection<'_>) -> Result<()> {
    conn.execute_batch(
        "INSERT INTO posts (id, source, source_id, imported_at, updated_at) VALUES
            (1, 'local', 'p1', '', ''), (2, 'local', 'p2', '', ''),
            (3, 'local', 'p3', '', ''), (4, 'local', 'p4', '', ''),
            (5, 'local', 'p5', '', ''), (6, 'local', 'p6', '', '');
         INSERT INTO blobs (hash, ext, bytes, created_at) VALUES
            ('red', 'jpg', 12, ''), ('orange', 'jpg', 15, ''),
            ('blue', 'jpg', 13, ''), ('video', 'mp4', 11, ''),
            ('anim', 'gif', 1, ''), ('still-gif', 'gif', 1, ''),
            ('source-only', 'jpg', 11, '');
         INSERT INTO media (id, post_id, ordinal, blob_hash, is_video) VALUES
            (1, 1, 0, 'red', 0), (2, 2, 0, 'orange', 0),
            (3, 3, 0, 'blue', 0), (4, 4, 0, 'video', 1),
            (5, 5, 0, 'anim', 0), (6, 6, 0, 'still-gif', 0);
         INSERT INTO source_posts (id, source, source_id, rating, imported_at, updated_at)
            VALUES (1, 'local', 'src', 'sfw', '', '');
         INSERT INTO source_media (source_post_id, ordinal, blob_hash, is_video, sensitive)
            VALUES (1, 0, 'source-only', 0, 0);",
    )
}

/// Seed one saved post with a single media blob for failure/backoff tests.
#[cfg(test)]
pub(crate) fn seed_single_blob_fixture(
    conn: &Connection<'_>,
    hash: &str,
    ext: &str,
    bytes: i64,
) -> Result<()> {
    conn.execute_batch(
        "INSERT INTO posts (id, source, source_id, imported_at, updated_at)
            VALUES (1, 'local', 'p1', '', '');",
    )?;
    conn.execute(
        "INSERT INTO blobs (hash, ext, bytes, created_at) VALUES (?1, ?2, ?3, '')",
        params![hash, ext, bytes],
    )?;
    conn.execute(
        "INSERT INTO media (id, post_id, ordinal, blob_hash, is_video)
         VALUES (1, 1, 0, ?1, 0)",
        params![hash],
    )?;
    Ok(())
}

/// Seed two saved posts and their single media blobs for model-change tests.
#[cfg(test)]
pub(crate) fn seed_two_blob_fixture(
    conn: &Connection<'_>,
    first: &str,
    second: &str,
) -> Result<()> {
    conn.execute_batch(
        "INSERT INTO posts (id, source, source_id, imported_at, updated_at) VALUES
            (1, 'local', 'p1', '', ''), (2, 'local', 'p2', '', '');",
    )?;
    for (index, hash) in [first, second].into_iter().enumerate() {
        let id = index as i64 + 1;
        conn.execute(
            "INSERT INTO blobs (hash, ext, bytes, created_at) VALUES (?1, 'jpg', 9, '')",
            params![hash],
        )?;
        conn.execute(
            "INSERT INTO media (id, post_id, ordinal, blob_hash, is_video)
             VALUES (?1, ?2, 0, ?3, 0)",
            params![id, id, hash],
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Db;

    fn fixture(sql: &str) -> Db {
        let db = Db::open_in_memory().unwrap();
        db.with(|conn| {
            conn.execute_batch(sql)?;
            Ok(())
        })
        .unwrap();
        db
    }

    fn clock(seconds: i64) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-01-01T00:00:00+00:00")
            .unwrap()
            .with_timezone(&Utc)
            + Duration::seconds(seconds)
    }

    const PENDING_FIXTURE: &str = "
        INSERT INTO posts (id, source, source_id, imported_at, updated_at) VALUES
            (1, 'local', 'p1', '', ''), (2, 'local', 'p2', '', ''),
            (3, 'local', 'p3', '', ''), (4, 'local', 'p4', '', '');
        INSERT INTO blobs (hash, ext, bytes, created_at) VALUES
            ('a-still', 'jpg', 10, ''), ('b-still', 'png', 10, ''),
            ('c-anim', 'gif', 10, ''), ('d-video', 'mp4', 10, ''),
            ('e-source', 'jpg', 10, ''), ('f-other', 'jpg', 10, '');
        INSERT INTO media (id, post_id, ordinal, blob_hash, is_video) VALUES
            (1, 1, 0, 'a-still', 0), (2, 1, 1, 'a-still', 0),
            (3, 2, 0, 'b-still', 0), (4, 2, 1, 'd-video', 1),
            (5, 3, 0, 'c-anim', 0), (6, 4, 0, 'f-other', 0);
        INSERT INTO source_posts (id, source, source_id, rating, imported_at, updated_at)
            VALUES (1, 'local', 'src1', 'sfw', '', '');
        INSERT INTO source_media (source_post_id, ordinal, blob_hash, is_video, sensitive)
            VALUES (1, 0, 'e-source', 0, 0);
    ";

    #[test]
    fn vectors_store_as_little_endian_f32_and_are_space_filtered() {
        let db = fixture(
            "INSERT INTO blobs (hash, ext, bytes, created_at) VALUES ('vec', 'jpg', 1, '');",
        );
        assert_eq!(
            encode_vector(&[1.0, -2.5, 0.25]),
            [
                1.0_f32.to_le_bytes(),
                (-2.5_f32).to_le_bytes(),
                0.25_f32.to_le_bytes()
            ]
            .concat()
        );
        assert_eq!(
            decode_vector(&encode_vector(&[1.0, -2.5, 0.25]), 3).unwrap(),
            vec![1.0, -2.5, 0.25]
        );
        assert!(decode_vector(&[0, 0, 0], 1).is_err());
        assert!(decode_vector(&encode_vector(&[f32::NAN]), 1).is_err());

        db.with(|conn| {
            store(conn, "vec", "model-a", 3, &[1.0, 0.0, 0.0])?;
            assert_eq!(load(conn, "vec", "model-a", 3)?, Some(vec![1.0, 0.0, 0.0]));
            assert_eq!(load(conn, "vec", "model-b", 3)?, None);
            assert_eq!(load(conn, "vec", "model-a", 2)?, None);
            let raw: Vec<u8> = conn.query_row(
                "SELECT vector FROM media_embeddings
                 WHERE blob_hash = 'vec' AND model = 'model-a'",
                [],
                |row| row.get(0),
            )?;
            assert_eq!(raw, encode_vector(&[1.0, 0.0, 0.0]));

            // Same blob/model upserts; another model or dimension is separate.
            store(conn, "vec", "model-a", 3, &[0.0, 1.0, 0.0])?;
            assert_eq!(load(conn, "vec", "model-a", 3)?, Some(vec![0.0, 1.0, 0.0]));
            store(conn, "vec", "model-b", 2, &[0.6, 0.8])?;
            assert_eq!(load(conn, "vec", "model-b", 2)?, Some(vec![0.6, 0.8]));
            assert_eq!(load(conn, "vec", "model-a", 3)?, Some(vec![0.0, 1.0, 0.0]));

            assert!(store(conn, "vec", "model-a", 3, &[1.0]).is_err());
            assert!(store(conn, "vec", "model-a", 3, &[f32::NAN, 0.0, 0.0]).is_err());
            assert!(store(conn, "vec", "", 3, &[1.0, 0.0, 0.0]).is_err());
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn pending_claims_distinct_still_saved_blobs_and_respects_backoff_and_skips() {
        let db = fixture(PENDING_FIXTURE);
        db.with(|conn| {
            let start = clock(0);
            let hashes = |items: Vec<PendingBlob>| -> Vec<String> {
                items.into_iter().map(|item| item.blob_hash).collect()
            };
            assert_eq!(
                hashes(pending_with_clock(conn, "model-a", 3, start, 20)?),
                ["a-still", "b-still", "c-anim", "f-other"]
            );
            assert!(pending_with_clock(conn, "model-a", 3, start, 0)?.is_empty());

            store(conn, "a-still", "model-a", 3, &[1.0, 0.0, 0.0])?;
            assert_eq!(
                hashes(pending_with_clock(conn, "model-a", 3, start, 20)?),
                ["b-still", "c-anim", "f-other"]
            );
            // A row for a different dimension or model does not hide the blob.
            store(conn, "b-still", "model-a", 2, &[1.0, 0.0])?;
            assert_eq!(
                hashes(pending_with_clock(conn, "model-a", 3, start, 20)?),
                ["b-still", "c-anim", "f-other"]
            );
            store(conn, "a-still", "model-b", 3, &[1.0, 0.0, 0.0])?;
            assert_eq!(
                hashes(pending_with_clock(conn, "model-a", 3, start, 20)?),
                ["b-still", "c-anim", "f-other"]
            );

            // Failure schedules 30 s, then 60 s; early duplicate calls do not bump it.
            assert!(record_failure_with_clock(
                conn,
                "f-other",
                "model-a",
                "sidecar down",
                start
            )?);
            let failed = failure(conn, "f-other", "model-a")?.unwrap();
            assert_eq!(failed.attempts, 1);
            assert_eq!(failed.last_error.as_deref(), Some("sidecar down"));
            assert_eq!(failed.next_attempt_at, Some(start + Duration::seconds(30)));
            assert!(!record_failure_with_clock(
                conn,
                "f-other",
                "model-a",
                "again",
                start + Duration::seconds(10)
            )?);
            assert_eq!(
                hashes(pending_with_clock(
                    conn,
                    "model-a",
                    3,
                    start + Duration::seconds(29),
                    20
                )?),
                ["b-still", "c-anim"]
            );
            assert_eq!(
                hashes(pending_with_clock(
                    conn,
                    "model-a",
                    3,
                    start + Duration::seconds(30),
                    20
                )?),
                ["b-still", "c-anim", "f-other"]
            );
            assert!(record_failure_with_clock(
                conn,
                "f-other",
                "model-a",
                "still down",
                start + Duration::seconds(30)
            )?);
            let failed = failure(conn, "f-other", "model-a")?.unwrap();
            assert_eq!(failed.attempts, 2);
            assert_eq!(
                failed.next_attempt_at,
                Some(start + Duration::seconds(30 + 60))
            );

            // Animated/still-excluded blobs are permanently skipped for this model.
            mark_skipped(conn, "c-anim", "model-a", "animated image")?;
            let skipped = failure(conn, "c-anim", "model-a")?.unwrap();
            assert_eq!(skipped.attempts, 0);
            assert_eq!(skipped.next_attempt_at, None);
            assert!(!record_failure_with_clock(
                conn,
                "c-anim",
                "model-a",
                "should not resurrect",
                start + Duration::days(30)
            )?);
            assert_eq!(
                hashes(pending_with_clock(
                    conn,
                    "model-a",
                    3,
                    start + Duration::days(30),
                    20
                )?),
                ["b-still", "f-other"]
            );

            // Status partitions total at the request clock.
            assert_eq!(
                status_with_clock(conn, "model-a", 3, start + Duration::seconds(60))?,
                Status {
                    total: 4,
                    embedded: 1,
                    pending: 1,
                    failed: 1,
                    skipped: 1,
                }
            );
            // f-other is still backed off at +60 (due at +90); at +90 it is ready.
            assert_eq!(
                status_with_clock(conn, "model-a", 3, start + Duration::seconds(90))?,
                Status {
                    total: 4,
                    embedded: 1,
                    pending: 2,
                    failed: 0,
                    skipped: 1,
                }
            );

            // retry_failed makes backed-off rows due but leaves skipped rows alone.
            assert_eq!(retry_failed(conn, "model-a")?, 1);
            assert_eq!(
                hashes(pending_with_clock(conn, "model-a", 3, start, 20)?),
                ["b-still", "f-other"]
            );
            assert!(
                failure(conn, "c-anim", "model-a")?
                    .unwrap()
                    .next_attempt_at
                    .is_none()
            );

            // A successful store clears the backoff row.
            store(conn, "f-other", "model-a", 3, &[0.0, 1.0, 0.0])?;
            assert_eq!(failure(conn, "f-other", "model-a")?, None);
            assert_eq!(
                status_with_clock(conn, "model-a", 3, start)?,
                Status {
                    total: 4,
                    embedded: 2,
                    pending: 1,
                    failed: 0,
                    skipped: 1,
                }
            );
            assert!(has_pending(conn, "model-a", 3)?);
            store(conn, "b-still", "model-a", 3, &[0.0, 0.0, 1.0])?;
            assert!(!has_pending(conn, "model-a", 3)?);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn embedding_upserts_translate_for_postgres_and_mysql() {
        use crate::db::sql::Dialect;
        use crate::db::sql::dialect::plan;

        let statements = [
            (
                "INSERT INTO media_embeddings (blob_hash, model, dimensions, vector, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (blob_hash, model) DO UPDATE SET
                     dimensions = excluded.dimensions,
                     vector = excluded.vector,
                     created_at = excluded.created_at",
                5,
            ),
            (
                "INSERT INTO embedding_failures
                     (blob_hash, model, attempts, last_error, next_attempt_at)
                 VALUES (?1, ?2, 0, ?3, NULL)
                 ON CONFLICT (blob_hash, model) DO UPDATE SET
                     attempts = 0,
                     last_error = excluded.last_error,
                     next_attempt_at = NULL",
                3,
            ),
            (
                "INSERT OR IGNORE INTO embedding_failures
                     (blob_hash, model, attempts, last_error, next_attempt_at)
                 VALUES (?1, ?2, 1, ?3, ?4)",
                4,
            ),
        ];
        for dialect in [Dialect::Postgres, Dialect::MySql] {
            for (sql, count) in statements {
                let planned = plan(dialect, sql, count).unwrap();
                assert!(!planned.sql.is_empty());
                if dialect == Dialect::MySql {
                    assert!(
                        planned.sql.contains("ON DUPLICATE KEY UPDATE")
                            || planned.sql.contains("INSERT IGNORE"),
                        "unexpected MySQL rewrite: {}",
                        planned.sql
                    );
                }
            }
        }
    }

    #[test]
    fn search_ranks_cosines_collapses_posts_and_filters_model_and_dimension() {
        let db = fixture(
            "INSERT INTO posts (id, source, source_id, imported_at, updated_at) VALUES
                (1, 'local', 'p1', '', ''), (2, 'local', 'p2', '', ''),
                (3, 'local', 'p3', '', ''), (4, 'local', 'p4', '', ''),
                (5, 'local', 'p5', '', ''), (6, 'local', 'p6', '', ''),
                (7, 'local', 'p7', '', ''), (8, 'local', 'p8', '', '');
             INSERT INTO blobs (hash, ext, bytes, created_at) VALUES
                ('p1a', 'jpg', 1, ''), ('p1b', 'jpg', 1, ''),
                ('p2', 'jpg', 1, ''), ('p3', 'png', 1, ''),
                ('p4', 'jpg', 1, ''), ('p5', 'jpg', 1, ''),
                ('p6-video', 'mp4', 1, ''), ('p7-wrong', 'jpg', 1, ''),
                ('p8-other', 'jpg', 1, '');
             INSERT INTO media (id, post_id, ordinal, blob_hash, is_video) VALUES
                (1, 1, 0, 'p1a', 0), (2, 1, 1, 'p1b', 0),
                (3, 2, 0, 'p2', 0), (4, 3, 0, 'p3', 0),
                (5, 4, 0, 'p4', 0), (6, 5, 0, 'p5', 0),
                (7, 6, 0, 'p6-video', 1), (8, 7, 0, 'p7-wrong', 0),
                (9, 8, 0, 'p8-other', 0);",
        );
        db.with(|conn| {
            store(conn, "p1a", "model-m", 3, &[0.8, 0.6, 0.0])?;
            store(conn, "p1b", "model-m", 3, &[1.0, 0.0, 0.0])?;
            store(conn, "p2", "model-m", 3, &[0.8, 0.6, 0.0])?;
            store(conn, "p3", "model-m", 3, &[0.0, 1.0, 0.0])?;
            store(conn, "p4", "model-m", 3, &[0.0, 0.0, 1.0])?;
            store(conn, "p5", "model-m", 3, &[0.8, 0.6, 0.0])?;
            store(conn, "p6-video", "model-m", 3, &[1.0, 0.0, 0.0])?;
            store(conn, "p7-wrong", "model-m", 2, &[1.0, 0.0])?;
            store(conn, "p8-other", "other-model", 3, &[1.0, 0.0, 0.0])?;

            let hits = search(conn, "model-m", 3, &[1.0, 0.0, 0.0], None, 10)?;
            assert_eq!(
                hits.iter().map(|hit| hit.post_id).collect::<Vec<_>>(),
                [1, 2, 5, 3, 4]
            );
            assert_eq!(hits[0].blob_hash, "p1b");
            assert_eq!(hits[0].score, 1.0);
            assert!((hits[1].score - 0.8).abs() < 1e-6);
            assert!((hits[2].score - 0.8).abs() < 1e-6);

            // Cosine ignores the query's magnitude.
            let scaled = search(conn, "model-m", 3, &[2.0, 0.0, 0.0], None, 10)?;
            assert_eq!(
                scaled.iter().map(|hit| hit.post_id).collect::<Vec<_>>(),
                [1, 2, 5, 3, 4]
            );
            // A text-style query ranks the warm images above the blue/green ones.
            let warm = search(conn, "model-m", 3, &[0.6, 0.8, 0.0], None, 10)?;
            assert_eq!(
                warm.iter().map(|hit| hit.post_id).collect::<Vec<_>>(),
                [1, 2, 5, 3, 4]
            );
            assert_eq!(warm[0].blob_hash, "p1a");
            assert!((warm[0].score - 0.96).abs() < 1e-6);

            let excluded = search(conn, "model-m", 3, &[1.0, 0.0, 0.0], Some(1), 10)?;
            assert_eq!(
                excluded.iter().map(|hit| hit.post_id).collect::<Vec<_>>(),
                [2, 5, 3, 4]
            );
            let limited = search(conn, "model-m", 3, &[1.0, 0.0, 0.0], None, 2)?;
            assert_eq!(
                limited.iter().map(|hit| hit.post_id).collect::<Vec<_>>(),
                [1, 2]
            );
            assert!(search(conn, "model-m", 3, &[1.0, 0.0, 0.0], None, 0)?.is_empty());
            assert!(search(conn, "model-m", 3, &[0.0, 0.0, 0.0], None, 10)?.is_empty());
            assert!(search(conn, "model-m", 3, &[1.0, 0.0], None, 10).is_err());

            assert_eq!(
                vector_for_post(conn, 1, "model-m", 3)?,
                Some(vec![0.8, 0.6, 0.0])
            );
            assert_eq!(vector_for_post(conn, 1, "other-model", 3)?, None);
            assert_eq!(vector_for_post(conn, 6, "model-m", 3)?, None);
            Ok(())
        })
        .unwrap();
    }
}
