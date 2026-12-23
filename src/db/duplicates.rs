//! Persistent image fingerprints, candidate matches, and moderation dismissals.

use crate::db::sql::types::Value;
use crate::db::sql::{Connection, OptionalExtension, in_list, params, params_from_iter};

use crate::error::Result;

const PENDING: &str = "m.duplicate_indexed = 0 AND m.is_video = 0
    AND b.ext IN ('jpg', 'jpeg', 'png', 'webp')";
const WAITING_FROM: &str = "
    FROM media m JOIN blobs b ON b.hash = m.blob_hash
    LEFT JOIN duplicate_fingerprint_failures failure ON failure.blob_hash = m.blob_hash";
const READY: &str = "(failure.retry_at IS NULL OR failure.retry_at <= unixepoch())";
pub(crate) const MAX_HAMMING_DISTANCE: u32 = 5;
const MAX_ASPECT_RATIO: f64 = 1.10;

#[derive(Debug, Clone, Copy)]
pub struct Fingerprint {
    pub hash: i64,
    pub aspect: f64,
}

#[derive(Debug)]
pub struct PendingMedia {
    pub id: i64,
    pub post_id: i64,
    pub blob_hash: String,
    pub ext: String,
    pub fingerprinted: bool,
    pub fingerprint: Option<Fingerprint>,
}

pub fn pending(conn: &Connection, limit: i64) -> Result<Vec<PendingMedia>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT m.id, m.post_id, b.hash, b.ext, f.blob_hash IS NOT NULL, f.hash, f.aspect
         {WAITING_FROM}
         LEFT JOIN image_fingerprints f ON f.blob_hash = b.hash
         WHERE {PENDING} AND {READY} ORDER BY m.id LIMIT ?1"
    ))?;
    stmt.query_map([limit], |row| {
        let hash: Option<i64> = row.get(5)?;
        let aspect: Option<f64> = row.get(6)?;
        Ok(PendingMedia {
            id: row.get(0)?,
            post_id: row.get(1)?,
            blob_hash: row.get(2)?,
            ext: row.get(3)?,
            fingerprinted: row.get(4)?,
            fingerprint: hash
                .zip(aspect)
                .map(|(hash, aspect)| Fingerprint { hash, aspect }),
        })
    })?
    .collect::<Result<_>>()
}

pub fn has_pending(conn: &Connection) -> Result<bool> {
    conn.query_row(
        &format!("SELECT EXISTS(SELECT 1 {WAITING_FROM} WHERE {PENDING} AND {READY})"),
        [],
        |row| row.get(0),
    )
}

pub(crate) struct Progress {
    pub pending: i64,
    pub failed: i64,
}

pub(crate) fn progress(conn: &Connection) -> Result<Progress> {
    conn.query_row(
        &format!(
            "SELECT COUNT(CASE WHEN {READY} THEN 1 END),
                    COUNT(CASE WHEN failure.retry_at > unixepoch() THEN 1 END)
             {WAITING_FROM} WHERE {PENDING}"
        ),
        [],
        |row| {
            Ok(Progress {
                pending: row.get(0)?,
                failed: row.get(1)?,
            })
        },
    )
}

pub(crate) fn retry_failed(conn: &Connection) -> Result<usize> {
    conn.execute(
        &format!(
            "UPDATE duplicate_fingerprint_failures SET retry_at = 0
             WHERE retry_at > unixepoch() AND blob_hash IN (
                 SELECT m.blob_hash FROM media m JOIN blobs b ON b.hash = m.blob_hash
                 WHERE {PENDING}
             )"
        ),
        [],
    )
}

/// Discard every visual fingerprint and the near matches derived from them,
/// then queue all still images the worker can fingerprint. Exact blob-hash
/// matches are computed live, so posts, dismissals and recurring-media rules
/// stay untouched.
///
/// An in-flight batch may finish after this commits. It uses the same current
/// algorithm and leaves any other cleared row pending, so every image is still
/// processed again; concurrent batches do not need to hold a shared lock.
pub fn reindex(conn: &mut Connection) -> Result<i64> {
    super::transaction(conn, |conn| {
        conn.execute("DELETE FROM duplicate_matches", [])?;
        conn.execute("DELETE FROM image_fingerprints", [])?;
        conn.execute("DELETE FROM duplicate_fingerprint_failures", [])?;
        conn.execute(
            "UPDATE media SET duplicate_indexed = 0 WHERE duplicate_indexed <> 0",
            [],
        )?;
        conn.query_row(
            "SELECT COUNT(*)
             FROM media m JOIN blobs b ON b.hash = m.blob_hash
             WHERE m.duplicate_indexed = 0 AND m.is_video = 0
               AND b.ext IN ('jpg', 'jpeg', 'png', 'webp')",
            [],
            |row| row.get(0),
        )
    })
}

/// Exponential backoff (seconds) after `attempts` failed fingerprints of one
/// blob: 30 s, 60 s, … capped at one hour. Computed in Rust because SQLite,
/// PostgreSQL and MySQL spell `2^n` differently (and SQLite has no `power`).
fn backoff_secs(attempts: i64) -> i64 {
    let exponent = attempts.clamp(1, 8) as u32;
    (15i64 << exponent).min(3600)
}

pub(crate) fn record_failure(conn: &Connection, item: &PendingMedia) -> Result<bool> {
    // Back off per blob, so more copies of one unreadable image do not cause more retries.
    let eligible: bool = conn.query_row(
        "SELECT EXISTS (
             SELECT 1 FROM media WHERE id = ?1 AND post_id = ?2 AND blob_hash = ?3
             AND duplicate_indexed = 0 AND is_video = 0
         ) AND NOT EXISTS (SELECT 1 FROM image_fingerprints WHERE blob_hash = ?3)",
        params![item.id, item.post_id, item.blob_hash],
        |row| row.get(0),
    )?;
    if !eligible {
        return Ok(false);
    }
    let now = chrono::Utc::now().timestamp();
    let existing: Option<(i64, i64)> = conn
        .query_row(
            "SELECT attempts, retry_at FROM duplicate_fingerprint_failures WHERE blob_hash = ?1",
            [item.blob_hash.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    match existing {
        None => {
            let inserted = conn.execute(
                "INSERT OR IGNORE INTO duplicate_fingerprint_failures (blob_hash, attempts, retry_at)
                 VALUES (?1, 1, ?2)",
                params![item.blob_hash, now + 15],
            )?;
            Ok(inserted > 0)
        }
        Some((attempts, retry_at)) => {
            if retry_at > now {
                return Ok(false);
            }
            let updated = conn.execute(
                "UPDATE duplicate_fingerprint_failures SET attempts = ?2, retry_at = ?3
                 WHERE blob_hash = ?1 AND retry_at <= ?4",
                params![
                    item.blob_hash,
                    attempts + 1,
                    now + backoff_secs(attempts),
                    now
                ],
            )?;
            Ok(updated > 0)
        }
    }
}

/// Commit progress and matches together, discarding results for media that were replaced.
pub fn finish(
    conn: &mut Connection,
    item: &PendingMedia,
    fingerprint: Option<Fingerprint>,
) -> Result<()> {
    super::transaction(conn, |conn| {
        let marked = conn.execute(
            "UPDATE media SET duplicate_indexed = 1 WHERE id = ?1 AND post_id = ?2
             AND blob_hash = ?3 AND duplicate_indexed = 0 AND is_video = 0",
            params![item.id, item.post_id, item.blob_hash],
        )?;
        if marked == 0 {
            return Ok(());
        }
        conn.execute(
            "INSERT INTO image_fingerprints (blob_hash, hash, aspect) VALUES (?1, ?2, ?3)
             ON CONFLICT (blob_hash) DO NOTHING",
            params![
                item.blob_hash,
                fingerprint.map(|fp| fp.hash),
                fingerprint.map(|fp| fp.aspect)
            ],
        )?;
        conn.execute(
            "DELETE FROM duplicate_fingerprint_failures WHERE blob_hash = ?1",
            [&item.blob_hash],
        )?;
        if let Some(fingerprint) = fingerprint {
            for (hash, distance) in near_candidates(conn, item, fingerprint)? {
                insert_matches(conn, item, &hash, i64::from(distance) + 1)?;
            }
        }
        Ok(())
    })
}

fn near_candidates(
    conn: &Connection,
    item: &PendingMedia,
    fp: Fingerprint,
) -> Result<Vec<(String, u32)>> {
    // At distance <= 5, at least one of the four bands differs by at most one bit.
    let placeholders = vec!["?"; 17].join(", ");
    let filters = (0..4)
        .map(|band| format!("band{band} IN ({placeholders})"))
        .collect::<Vec<_>>();
    let sql = format!(
        "SELECT blob_hash, hash, aspect FROM image_fingerprints WHERE ({}) AND blob_hash <> ?",
        filters.join(" OR ")
    );
    let mut values = Vec::with_capacity(69);
    for band in 0..4 {
        let value = (fp.hash >> (band * 16)) & 65535;
        values.push(crate::db::sql::types::Value::Integer(value));
        for bit in 0..16 {
            values.push(crate::db::sql::types::Value::Integer(value ^ (1 << bit)));
        }
    }
    values.push(Value::Text(item.blob_hash.clone()));
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params_from_iter(values), |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, f64>(2)?,
        ))
    })?;
    let mut candidates = Vec::new();
    for row in rows {
        let (hash, other, aspect) = row?;
        let distance = (fp.hash ^ other).count_ones();
        if distance <= MAX_HAMMING_DISTANCE
            && (fp.aspect.max(aspect) / fp.aspect.min(aspect)) <= MAX_ASPECT_RATIO
        {
            candidates.push((hash, distance));
        }
    }
    Ok(candidates)
}

fn insert_matches(
    conn: &Connection,
    item: &PendingMedia,
    other_hash: &str,
    score: i64,
) -> Result<()> {
    conn.execute(
        "INSERT INTO duplicate_matches
         (left_media_id, right_media_id, left_post_id, right_post_id, distance)
         SELECT CASE WHEN other.post_id < current.post_id THEN other.id ELSE current.id END,
                CASE WHEN other.post_id < current.post_id THEN current.id ELSE other.id END,
                MIN(other.post_id, current.post_id), MAX(other.post_id, current.post_id), ?3
         FROM media current JOIN media other ON other.blob_hash = ?2
         JOIN posts a ON a.id = current.post_id JOIN posts b ON b.id = other.post_id
         WHERE current.id = ?1 AND other.duplicate_indexed = 1 AND a.source <> b.source
           AND NOT EXISTS (
               SELECT 1 FROM recurring_media r
               WHERE r.author_id = a.author_id AND r.blob_hash = ?2
           )
           AND NOT EXISTS (
               SELECT 1 FROM duplicate_dismissals d
               WHERE d.left_post_id = MIN(other.post_id, current.post_id)
                 AND d.right_post_id = MAX(other.post_id, current.post_id)
           )
         ON CONFLICT (left_media_id, right_media_id) DO NOTHING",
        params![item.id, other_hash, score],
    )?;
    Ok(())
}

/// Drop stored matches for one blob between two posts by the same author.
///
/// Exact same-hash pairs are computed live in [`pairs`]; only fingerprint rows
/// need cleaning up when a recurring-media rule starts hiding a blob.
pub fn suppress_for_rule(conn: &Connection, blob_hash: &str, author_id: i64) -> Result<usize> {
    conn.execute(
        "DELETE FROM duplicate_matches
         WHERE left_media_id IN (
             SELECT m.id FROM media m JOIN posts p ON p.id = m.post_id
             WHERE m.blob_hash = ?1 AND p.author_id = ?2
         ) AND right_media_id IN (
             SELECT m.id FROM media m JOIN posts p ON p.id = m.post_id
             WHERE m.blob_hash = ?1 AND p.author_id = ?2
         )",
        params![blob_hash, author_id],
    )
}

pub const PAGE_SIZE: i64 = 20;

// Match archived hashes independently of fingerprints, including originals
// displaced by a merge or compression. Use explicit merge membership for gapped merges.
const EXACT_MATCHES: &str = "
    WITH originals AS NOT MATERIALIZED (
        SELECT s.post_id, s.ordinal, s.blob_hash FROM media_merge_sources s
        WHERE EXISTS (
            SELECT 1 FROM media_merges m JOIN media_merge_members mm ON mm.merge_id = m.id
            WHERE m.post_id = s.post_id AND mm.source_ordinal = s.ordinal
        ) OR EXISTS (
            SELECT 1 FROM media_compressions c WHERE c.post_id = s.post_id
            AND c.first_ordinal = s.ordinal
        )
    ), boring (post_id, blob_hash) AS NOT MATERIALIZED (
        SELECT m.post_id, m.blob_hash FROM media m
        JOIN posts p ON p.id = m.post_id
        JOIN recurring_media r ON r.blob_hash = m.blob_hash AND r.author_id = p.author_id
        UNION ALL
        SELECT s.post_id, s.blob_hash FROM media_merge_sources s
        JOIN posts p ON p.id = s.post_id
        JOIN recurring_media r ON r.blob_hash = s.blob_hash AND r.author_id = p.author_id
    ), exact (left_post_id, right_post_id, left_ordinal, right_ordinal, blob_hash) AS NOT MATERIALIZED (
         SELECT matched.left_post_id, matched.right_post_id,
                matched.left_ordinal, matched.right_ordinal, matched.blob_hash
        FROM (
            SELECT a.post_id AS left_post_id, b.post_id AS right_post_id,
                   a.ordinal AS left_ordinal, b.ordinal AS right_ordinal,
                   a.blob_hash AS blob_hash
            FROM media a JOIN media b USING (blob_hash) WHERE a.post_id < b.post_id
            UNION ALL
            SELECT s.post_id, m.post_id, s.ordinal, m.ordinal, s.blob_hash
            FROM originals s JOIN media m USING (blob_hash) WHERE s.post_id < m.post_id
            UNION ALL
            SELECT m.post_id, s.post_id, m.ordinal, s.ordinal, s.blob_hash
            FROM media m JOIN originals s USING (blob_hash) WHERE m.post_id < s.post_id
            UNION ALL
            SELECT s.post_id, t.post_id, s.ordinal, t.ordinal, s.blob_hash
            FROM originals s JOIN originals t USING (blob_hash) WHERE s.post_id < t.post_id
         ) AS matched
        WHERE NOT (
            EXISTS (SELECT 1 FROM boring l
                     WHERE l.post_id = matched.left_post_id AND l.blob_hash = matched.blob_hash)
            AND EXISTS (SELECT 1 FROM boring r
                     WHERE r.post_id = matched.right_post_id AND r.blob_hash = matched.blob_hash)
        )
    )
";

fn exact_matches(conn: &Connection) -> std::borrow::Cow<'static, str> {
    if conn.dialect() == crate::db::Dialect::MySql {
        EXACT_MATCHES
            .replace(" AS NOT MATERIALIZED (", " AS (")
            .into()
    } else {
        EXACT_MATCHES.into()
    }
}

pub fn pairs(conn: &Connection, offset: i64) -> Result<Vec<(i64, i64)>> {
    let mut stmt = conn.prepare(&format!(
        "{}
         SELECT m.left_post_id, m.right_post_id FROM (
             SELECT left_post_id, right_post_id, distance FROM duplicate_matches
             UNION ALL
             SELECT left_post_id, right_post_id, 0 FROM exact
         ) m
         JOIN posts lp ON lp.id = m.left_post_id
         JOIN posts rp ON rp.id = m.right_post_id
         WHERE NOT EXISTS (SELECT 1 FROM duplicate_dismissals d
               WHERE d.left_post_id = m.left_post_id AND d.right_post_id = m.right_post_id)
           AND lp.state <> 'rejected' AND rp.state <> 'rejected'
         GROUP BY m.left_post_id, m.right_post_id
         ORDER BY MIN(m.distance), m.right_post_id DESC, m.left_post_id DESC
          LIMIT ?1 OFFSET ?2",
        exact_matches(conn),
    ))?;
    stmt.query_map(params![PAGE_SIZE + 1, offset], |row| {
        Ok((row.get(0)?, row.get(1)?))
    })?
    .collect::<Result<_>>()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PostDuplicateGroup {
    pub post_id: i64,
    pub exact: bool,
    pub matches: i64,
}

/// Matching posts for one post's detail view, including rejected peers so the
/// page can show their state. Dismissed inbox pairs stay hidden here.
pub(crate) fn for_post(conn: &Connection, post_id: i64) -> Result<Vec<PostDuplicateGroup>> {
    let mut stmt = conn.prepare(&format!(
        "{exact}
         SELECT other_post_id, MAX(is_exact), COUNT(*)
         FROM (
             SELECT right_post_id AS other_post_id, 0 AS is_exact
             FROM duplicate_matches WHERE left_post_id = ?1
             UNION ALL
             SELECT left_post_id AS other_post_id, 0 AS is_exact
             FROM duplicate_matches WHERE right_post_id = ?1
             UNION ALL
             SELECT right_post_id AS other_post_id, 1 AS is_exact
             FROM exact WHERE left_post_id = ?1
             UNION ALL
             SELECT left_post_id AS other_post_id, 1 AS is_exact
             FROM exact WHERE right_post_id = ?1
         ) raw
         WHERE NOT EXISTS (
             SELECT 1 FROM duplicate_dismissals d
             WHERE (d.left_post_id = ?1 AND d.right_post_id = raw.other_post_id)
                OR (d.left_post_id = raw.other_post_id AND d.right_post_id = ?1)
         )
         GROUP BY other_post_id
         ORDER BY is_exact DESC, COUNT(*) DESC, other_post_id DESC",
        exact = exact_matches(conn),
    ))?;
    let rows = stmt.query_map([post_id], |row| {
        Ok(PostDuplicateGroup {
            post_id: row.get(0)?,
            exact: row.get::<_, i64>(1)? != 0,
            matches: row.get(2)?,
        })
    })?;
    rows.collect()
}

/// How many distinct matching post pairs connect each other artist to one of
/// `account_ids`. Uses the same exact hashes and fingerprints as duplicate
/// review. A duplicate-inbox dismissal does not erase this evidence; only an
/// account already in this artist group is excluded.
pub(crate) fn artist_match_counts(
    conn: &Connection,
    account_ids: &[i64],
) -> Result<Vec<(i64, i64)>> {
    if account_ids.is_empty() {
        return Ok(Vec::new());
    }
    let list = in_list(1, account_ids.len());
    let sql = format!(
        "{exact}
         SELECT i.artist_id, COUNT(*)
         FROM (
             SELECT DISTINCT m.left_post_id, m.right_post_id,
                    lp.author_id AS left_author, rp.author_id AS right_author
             FROM (
                 SELECT left_post_id, right_post_id FROM duplicate_matches
                 UNION ALL
                 SELECT left_post_id, right_post_id FROM exact
             ) m
             JOIN posts lp ON lp.id = m.left_post_id
             JOIN posts rp ON rp.id = m.right_post_id
             WHERE (
                 (lp.author_id IN {list} AND rp.author_id IS NOT NULL
                    AND rp.author_id NOT IN {list})
                 OR (rp.author_id IN {list} AND lp.author_id IS NOT NULL
                    AND lp.author_id NOT IN {list})
             )
         ) pairs
         JOIN artist_identities i ON i.author_id = CASE
             WHEN pairs.left_author IN {list} THEN pairs.right_author
             ELSE pairs.left_author
         END
         GROUP BY i.artist_id",
        exact = exact_matches(conn),
        list = list
    );
    let mut stmt = conn.prepare(&sql)?;
    let values = account_ids.iter().copied().map(Value::Integer);
    stmt.query_map(params_from_iter(values), |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
    })?
    .collect()
}

/// All pairs of distinct artist representatives with live matching artwork,
/// ordered as `(smaller_artist_id, larger_artist_id, matching_post_pairs)`.
/// Uses the same exact hashes and fingerprints as duplicate review, including
/// pairs dismissed from the duplicate inbox.
pub(crate) fn artist_match_pairs(conn: &Connection) -> Result<Vec<(i64, i64, i64)>> {
    let sql = format!(
        "{exact}
         SELECT pair_left, pair_right, COUNT(*) FROM (
             SELECT CASE WHEN li.artist_id < ri.artist_id
                         THEN li.artist_id ELSE ri.artist_id END AS pair_left,
                    CASE WHEN li.artist_id < ri.artist_id
                         THEN ri.artist_id ELSE li.artist_id END AS pair_right,
                    m.left_post_id, m.right_post_id
             FROM (
                 SELECT left_post_id, right_post_id FROM duplicate_matches
                 UNION ALL
                 SELECT left_post_id, right_post_id FROM exact
             ) m
             JOIN posts lp ON lp.id = m.left_post_id
             JOIN posts rp ON rp.id = m.right_post_id
             JOIN artist_identities li ON li.author_id = lp.author_id
             JOIN artist_identities ri ON ri.author_id = rp.author_id
             WHERE lp.author_id IS NOT NULL AND rp.author_id IS NOT NULL
               AND lp.author_id <> rp.author_id
               AND li.artist_id <> ri.artist_id
         ) pairs
         GROUP BY pair_left, pair_right
         ORDER BY pair_left, pair_right",
        exact = exact_matches(conn),
    );
    let mut stmt = conn.prepare(&sql)?;
    stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<Result<Vec<_>>>()
        .map(|mut rows| {
            rows.sort_unstable();
            rows
        })
}

#[derive(Debug, serde::Serialize)]
pub struct Evidence {
    pub left_hash: String,
    pub right_hash: String,
    pub left_position: i64,
    pub right_position: i64,
    pub exact: bool,
}

pub fn evidence(conn: &Connection, left: i64, right: i64) -> Result<Vec<Evidence>> {
    let mut stmt = conn.prepare(&format!(
        "{}
         SELECT a.blob_hash, b.blob_hash, a.ordinal AS left_ordinal,
                b.ordinal AS right_ordinal, m.distance AS distance
         FROM duplicate_matches m JOIN media a ON a.id = m.left_media_id
         JOIN media b ON b.id = m.right_media_id
         WHERE m.left_post_id = ?1 AND m.right_post_id = ?2
         UNION
         SELECT blob_hash, blob_hash, left_ordinal, right_ordinal, 0
         FROM exact WHERE left_post_id = ?1 AND right_post_id = ?2
          ORDER BY distance, left_ordinal, right_ordinal",
        exact_matches(conn),
    ))?;
    stmt.query_map(params![left, right], |row| {
        Ok(Evidence {
            left_hash: row.get(0)?,
            right_hash: row.get(1)?,
            left_position: row.get::<_, i64>(2)? + 1,
            right_position: row.get::<_, i64>(3)? + 1,
            exact: row.get::<_, i64>(4)? == 0,
        })
    })?
    .collect::<Result<_>>()
}

pub fn dismiss(conn: &Connection, first: i64, second: i64) -> Result<bool> {
    let (left, right) = (first.min(second), first.max(second));
    // INSERT OR IGNORE reports whether the dismissal is new as an affected-row
    // count on every backend, so no RETURNING is needed.
    let insert = "INSERT OR IGNORE INTO duplicate_dismissals (left_post_id, right_post_id)";
    let exact = exact_matches(conn);
    let head = if conn.dialect() == crate::db::Dialect::MySql {
        // MySQL attaches a CTE to the SELECT half of INSERT ... SELECT.
        format!("{insert} {exact}")
    } else {
        format!("{exact} {insert}")
    };
    let inserted = conn.execute(
        &format!(
            "{head}
         SELECT ?1, ?2 FROM (SELECT 1) AS one WHERE EXISTS (
             SELECT 1 FROM duplicate_matches WHERE left_post_id = ?1 AND right_post_id = ?2
             UNION ALL
             SELECT 1 FROM exact WHERE left_post_id = ?1 AND right_post_id = ?2
         )"
        ),
        params![left, right],
    )?;
    Ok(inserted > 0)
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

    #[test]
    fn suppress_for_rule_removes_only_same_blob_same_author_stored_pairs() {
        let db = fixture(
            "INSERT INTO authors (id, source, source_id, created_at) VALUES
                 (1, 'pixiv', 'a1', ''), (2, 'twitter', 'a2', '');
             INSERT INTO posts (id, source, source_id, author_id, imported_at, updated_at) VALUES
                 (1, 'pixiv', 'p1', 1, '', ''), (2, 'twitter', 'p2', 1, '', ''),
                 (3, 'pixiv', 'p3', 2, '', '');
             INSERT INTO blobs (hash, ext, bytes, created_at) VALUES
                 ('shared', 'png', 10, ''), ('other', 'png', 10, '');
             INSERT INTO media (id, post_id, ordinal, blob_hash) VALUES
                 (1, 1, 0, 'shared'), (2, 2, 0, 'shared'), (3, 3, 0, 'shared'),
                 (4, 1, 1, 'other'), (5, 2, 1, 'other');
             INSERT INTO duplicate_matches
                 (left_media_id, right_media_id, left_post_id, right_post_id, distance)
                 VALUES (1, 2, 1, 2, 2), (1, 3, 1, 3, 2), (4, 5, 1, 2, 2);",
        );

        db.with(|conn| {
            assert_eq!(suppress_for_rule(conn, "shared", 1)?, 1);
            assert_eq!(
                suppress_for_rule(conn, "shared", 1)?,
                0,
                "the remaining rows are not both same-blob same-author"
            );
            let mut statement = conn.prepare(
                "SELECT left_media_id, right_media_id FROM duplicate_matches
                 ORDER BY left_media_id, right_media_id",
            )?;
            let remaining = statement
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<Result<Vec<(i64, i64)>>>()?;
            // Different author (1,3) and different blob (4,5) survive.
            assert_eq!(remaining, [(1, 3), (4, 5)]);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn pairs_hides_exact_matches_only_when_both_posts_are_ruled_boring() {
        let db = fixture(
            "INSERT INTO authors (id, source, source_id, created_at) VALUES
                 (1, 'pixiv', 'a1', ''), (2, 'twitter', 'a2', '');
             INSERT INTO posts (id, source, source_id, author_id, imported_at, updated_at) VALUES
                 (1, 'pixiv', 'p1', 1, '', ''), (2, 'twitter', 'p2', 1, '', ''),
                 (3, 'pixiv', 'p3', 2, '', '');
             INSERT INTO blobs (hash, ext, bytes, created_at) VALUES
                 ('same', 'png', 10, '');
             INSERT INTO media (id, post_id, ordinal, blob_hash) VALUES
                 (1, 1, 0, 'same'), (2, 2, 0, 'same'), (3, 3, 0, 'same');",
        );

        db.with(|conn| {
            assert_eq!(pairs(conn, 0)?, [(2, 3), (1, 3), (1, 2)]);

            conn.execute(
                "INSERT INTO recurring_media (blob_hash, author_id, created_at)
                 VALUES ('same', 1, '')",
                [],
            )?;
            // Posts 1 and 2 share the author, so their exact pair disappears.
            assert_eq!(pairs(conn, 0)?, [(2, 3), (1, 3)]);
            let evidence = evidence(conn, 2, 3)?;
            assert_eq!(evidence.len(), 1);
            assert!(evidence[0].exact);
            assert_eq!(evidence[0].left_hash, "same");
            assert_eq!(evidence[0].right_hash, "same");

            conn.execute(
                "INSERT INTO recurring_media (blob_hash, author_id, created_at)
                 VALUES ('same', 2, '')",
                [],
            )?;
            assert!(pairs(conn, 0)?.is_empty());

            conn.execute(
                "DELETE FROM recurring_media WHERE blob_hash = 'same' AND author_id = 1",
                [],
            )?;
            // Only post 3's author remains ruled; no pair has both sides ruled.
            assert_eq!(pairs(conn, 0)?, [(2, 3), (1, 3), (1, 2)]);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn pairs_filters_originals_branches_by_author_rule() {
        let db = fixture(
            "INSERT INTO authors (id, source, source_id, created_at) VALUES
                 (1, 'pixiv', 'a1', '');
             INSERT INTO posts (id, source, source_id, author_id, imported_at, updated_at) VALUES
                 (1, 'pixiv', 'p1', 1, '', ''), (2, 'twitter', 'p2', 1, '', ''),
                 (3, 'pixiv', 'p3', 1, '', '');
             INSERT INTO blobs (hash, ext, bytes, created_at) VALUES
                 ('shared', 'png', 10, ''), ('merged-a', 'png', 10, ''),
                 ('merged-b', 'png', 10, '');
             INSERT INTO media (id, post_id, ordinal, blob_hash) VALUES
                 (1, 2, 0, 'shared');
             INSERT INTO media_merge_sources (post_id, ordinal, blob_hash, is_video, sensitive)
                 VALUES (1, 0, 'shared', 0, 0), (3, 0, 'shared', 0, 0);
             INSERT INTO media_compressions (post_id, first_ordinal, blob_hash, width, height)
                 VALUES (1, 0, 'merged-a', 10, 10), (3, 0, 'merged-b', 10, 10);",
        );

        db.with(|conn| {
            assert_eq!(pairs(conn, 0)?, [(2, 3), (1, 3), (1, 2)]);

            conn.execute(
                "INSERT INTO recurring_media (blob_hash, author_id, created_at)
                 VALUES ('shared', 1, '')",
                [],
            )?;
            assert!(
                pairs(conn, 0)?.is_empty(),
                "originals<->media and originals<->originals pairs are filtered"
            );
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn record_match_skips_a_shared_blob_ruled_for_the_indexed_post_author() {
        let db = fixture(
            "INSERT INTO authors (id, source, source_id, created_at) VALUES
                 (1, 'pixiv', 'a1', ''), (2, 'twitter', 'a2', '');
             INSERT INTO posts (id, source, source_id, author_id, imported_at, updated_at) VALUES
                 (1, 'pixiv', 'p1', 1, '', ''), (2, 'twitter', 'p2', 1, '', ''),
                 (3, 'pixiv', 'p3', 2, '', '');
             INSERT INTO blobs (hash, ext, bytes, created_at) VALUES
                 ('current', 'png', 10, ''), ('near', 'png', 10, '');
             INSERT INTO media (id, post_id, ordinal, blob_hash, duplicate_indexed) VALUES
                 (1, 1, 0, 'current', 0), (2, 2, 0, 'near', 1), (3, 3, 0, 'near', 1);",
        );
        let item = PendingMedia {
            id: 1,
            post_id: 1,
            blob_hash: "current".into(),
            ext: "png".into(),
            fingerprinted: false,
            fingerprint: None,
        };
        let matches = || {
            db.with(|conn| {
                conn.query_row("SELECT COUNT(*) FROM duplicate_matches", [], |row| {
                    row.get::<_, i64>(0)
                })
            })
            .unwrap()
        };

        db.with(|conn| insert_matches(conn, &item, "near", 2))
            .unwrap();
        assert_eq!(matches(), 1, "pixiv to twitter near match is stored");

        db.with(|conn| {
            conn.execute("DELETE FROM duplicate_matches", [])?;
            conn.execute(
                "INSERT INTO recurring_media (blob_hash, author_id, created_at)
                 VALUES ('near', 2, '')",
                [],
            )?;
            insert_matches(conn, &item, "near", 2)?;
            Ok(())
        })
        .unwrap();
        assert_eq!(
            matches(),
            1,
            "another author's rule does not suppress the match"
        );

        db.with(|conn| {
            conn.execute("DELETE FROM duplicate_matches", [])?;
            conn.execute(
                "INSERT INTO recurring_media (blob_hash, author_id, created_at)
                 VALUES ('near', 1, '')",
                [],
            )?;
            insert_matches(conn, &item, "near", 2)?;
            Ok(())
        })
        .unwrap();
        assert_eq!(
            matches(),
            0,
            "the indexed post's author rule suppresses the match"
        );

        db.with(|conn| {
            conn.execute(
                "DELETE FROM recurring_media WHERE blob_hash = 'near' AND author_id = 1",
                [],
            )?;
            conn.execute(
                "INSERT INTO recurring_media (blob_hash, author_id, created_at)
                 VALUES ('current', 1, '')",
                [],
            )?;
            insert_matches(conn, &item, "near", 2)?;
            Ok(())
        })
        .unwrap();
        assert_eq!(matches(), 1, "only the matched blob's rule is consulted");
    }

    #[test]
    fn reindex_clears_visual_state_and_keeps_exact_and_moderation_rows() {
        let db = fixture(
            "INSERT INTO posts (id, source, source_id, imported_at, updated_at) VALUES
                 (1, 'pixiv', 'p1', '', ''), (2, 'danbooru', 'p2', '', ''),
                 (3, 'twitter', 'p3', '', '');
             INSERT INTO blobs (hash, ext, bytes, created_at) VALUES
                 ('same', 'png', 10, ''), ('near', 'jpg', 10, ''), ('animated', 'gif', 10, '');
             INSERT INTO media (id, post_id, ordinal, blob_hash, duplicate_indexed) VALUES
                 (1, 1, 0, 'same', 1), (2, 2, 0, 'same', 1), (3, 3, 0, 'near', 1),
                 (4, 3, 1, 'animated', 1);
             INSERT INTO image_fingerprints (blob_hash, hash, aspect) VALUES
                 ('same', 7, 1.25), ('near', 9, 1.25);
             INSERT INTO duplicate_matches
                 (left_media_id, right_media_id, left_post_id, right_post_id, distance)
                 VALUES (2, 3, 2, 3, 2);
             INSERT INTO duplicate_fingerprint_failures (blob_hash, attempts, retry_at)
                 VALUES ('animated', 3, 9999999999);
             INSERT INTO duplicate_dismissals (left_post_id, right_post_id) VALUES (1, 3);",
        );
        db.with(|conn| {
            assert_eq!(reindex(conn)?, 3);
            for table in [
                "image_fingerprints",
                "duplicate_matches",
                "duplicate_fingerprint_failures",
            ] {
                let count: i64 =
                    conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                        row.get(0)
                    })?;
                assert_eq!(count, 0, "{table} must be cleared");
            }
            let pending = pending(conn, 10)?;
            assert_eq!(pending.len(), 3);
            assert!(pending.iter().all(|item| !item.fingerprinted));
            assert_eq!(
                pairs(conn, 0)?,
                [(1, 2)],
                "exact matches stay live and the dismissal stays in force"
            );
            let dismissed: i64 = conn.query_row(
                "SELECT COUNT(*) FROM duplicate_dismissals WHERE left_post_id = 1 AND right_post_id = 3",
                [],
                |row| row.get(0),
            )?;
            assert_eq!(dismissed, 1);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn artist_match_counts_links_groups_through_live_and_fingerprint_matches() {
        let db = fixture(
            "INSERT INTO authors (id, source, source_id, created_at) VALUES
                 (1, 'pixiv', 'a', ''), (2, 'twitter', 'b', ''),
                 (3, 'fanbox', 'c', ''), (4, 'local', 'd', ''), (5, 'danbooru', 'e', '');
             INSERT INTO artist_groups (id) VALUES (100);
             INSERT INTO artist_group_members (author_id, group_id) VALUES (1, 100), (2, 100);
             INSERT INTO artist_group_owners (group_id, author_id) VALUES (100, 1);
             INSERT INTO posts (id, source, source_id, author_id, imported_at, updated_at) VALUES
                 (1, 'pixiv', 'p1', 1, '', ''), (2, 'twitter', 'p2', 2, '', ''),
                 (3, 'fanbox', 'p3', 3, '', ''), (4, 'local', 'p4', 4, '', ''),
                 (5, 'danbooru', 'p5', 5, '', ''), (6, 'pixiv', 'p6', 1, '', ''),
                 (7, 'local', 'p7', 4, '', '');
             INSERT INTO blobs (hash, ext, bytes, created_at) VALUES
                 ('shared', 'png', 1, ''), ('unique-b', 'png', 1, ''),
                 ('unique-d', 'png', 1, ''), ('unique-e', 'png', 1, '');
             INSERT INTO media (id, post_id, ordinal, blob_hash) VALUES
                 (1, 1, 0, 'shared'), (2, 2, 0, 'shared'), (3, 3, 0, 'shared'),
                 (4, 4, 0, 'unique-d'), (5, 5, 0, 'unique-e'),
                 (6, 6, 0, 'unique-b'), (7, 7, 0, 'unique-d');
             INSERT INTO duplicate_matches
                 (left_media_id, right_media_id, left_post_id, right_post_id, distance)
                 VALUES (1, 3, 1, 3, 2), (6, 7, 6, 7, 1);
             INSERT INTO duplicate_dismissals (left_post_id, right_post_id) VALUES (6, 7);",
        );
        db.with(|conn| {
            // Posts 1 and 2 share 'shared' with post 3 (two distinct pairs
            // across the group boundary). Their shared image within the group
            // is ignored, and the fingerprint row repeats the exact match
            // between posts 1 and 3 without double counting it.
            let mut counts = artist_match_counts(conn, &[1, 2])?;
            counts.sort_unstable();
            assert_eq!(
                counts,
                [(3, 2), (4, 1)],
                "dismissing the 6-7 pair hides it from the inbox, not from merge evidence"
            );
            // From the solo artist's side the whole first group is one artist.
            let mut counts = artist_match_counts(conn, &[3])?;
            counts.sort_unstable();
            assert_eq!(counts, [(1, 2)]);
            // The dismissed pair 6-7 still links artist 4 to the first group.
            let mut counts = artist_match_counts(conn, &[4])?;
            counts.sort_unstable();
            assert_eq!(counts, [(1, 1)]);
            // No other artist shares anything with the unrelated account.
            assert!(artist_match_counts(conn, &[5])?.is_empty());
            assert!(artist_match_counts(conn, &[])?.is_empty());
            // An authorless post is never suggested as another artist.
            conn.execute("UPDATE posts SET author_id = NULL WHERE id = 3", [])?;
            let mut counts = artist_match_counts(conn, &[1, 2])?;
            counts.sort_unstable();
            assert_eq!(counts, [(4, 1)]);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn rejected_posts_leave_the_inbox_but_keep_matching_artwork_evidence() {
        let db = fixture(
            "INSERT INTO authors (id, source, source_id, created_at) VALUES
                 (1, 'pixiv', 'a', ''), (2, 'twitter', 'b', '');
             INSERT INTO posts (id, source, source_id, author_id, imported_at, updated_at) VALUES
                 (1, 'pixiv', 'p1', 1, '', ''), (2, 'twitter', 'p2', 2, '', '');
             INSERT INTO blobs (hash, ext, bytes, created_at) VALUES ('shared', 'png', 1, '');
             INSERT INTO media (id, post_id, ordinal, blob_hash) VALUES
                 (1, 1, 0, 'shared'), (2, 2, 0, 'shared');",
        );
        db.with(|conn| {
            assert_eq!(pairs(conn, 0)?, [(1, 2)]);
            assert_eq!(
                for_post(conn, 1)?,
                [PostDuplicateGroup {
                    post_id: 2,
                    exact: true,
                    matches: 1,
                }]
            );
            conn.execute("UPDATE posts SET state = 'rejected' WHERE id = 2", [])?;
            assert!(
                pairs(conn, 0)?.is_empty(),
                "a rejected post resolves the pair in the duplicate inbox"
            );
            assert_eq!(
                for_post(conn, 1)?[0].post_id,
                2,
                "the post page still shows the rejected duplicate for context"
            );
            let mut counts = artist_match_counts(conn, &[1])?;
            counts.sort_unstable();
            assert_eq!(
                counts,
                [(2, 1)],
                "rejecting the duplicate does not erase matching-artwork merge evidence"
            );
            conn.execute(
                "INSERT INTO duplicate_dismissals (left_post_id, right_post_id) VALUES (1, 2)",
                [],
            )?;
            assert!(for_post(conn, 1)?.is_empty());
            let mut counts = artist_match_counts(conn, &[1])?;
            counts.sort_unstable();
            assert_eq!(
                counts,
                [(2, 1)],
                "dismissing the pair still leaves merge evidence intact"
            );
            Ok(())
        })
        .unwrap();
    }
}
