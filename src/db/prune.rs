//! Which confirmed sent posts may have their local media reclaimed.
//!
//! A post is a candidate when its latest confirmed delivery is older than the
//! retention cutoff, nothing is in flight for it (no active queue row, no
//! pending or running job) and its restore keep window has passed. Whether
//! every enabled sink actually holds the post's files is decided by
//! [`crate::storage::prune`] against the mirror ledger; this module only
//! narrows the search and protects shared blobs.

use std::collections::HashSet;

use chrono::{DateTime, Utc};

use super::fmt_ts;
use crate::db::sql::{
    Connection, OptionalExtension, Value, and_not_in, in_list, params, params_from_iter,
};
use crate::error::Result;

/// One file of a post's archive, identified the way the mirror ledger stores it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileKey {
    pub role: String,
    pub hash: String,
    pub key: String,
}

/// Posts whose local media may be reclaimed, oldest delivery first.
///
/// `limit` bounds how many rows this query returns, not how much a reclamation
/// pass may reclaim: the pass itself decides how many of these posts actually
/// have something to reclaim. The age condition is frozen in `cutoff` so a
/// preview and its application see the same candidates.
const CANDIDATE_SQL: &str = "WITH delivered AS (
             SELECT post_id, MAX(julianday(sent_at)) AS latest FROM (
                  SELECT post_id, sent_at FROM queue WHERE state = 'sent'
                  UNION ALL
                  SELECT post_id, sent_at FROM sends WHERE ok = 1
              ) AS deliveries GROUP BY post_id
         )
         SELECT p.id FROM posts p JOIN delivered d ON d.post_id = p.id
          WHERE d.latest BETWEEN julianday(p.imported_at) AND julianday(?1)
            AND (p.keep_local_until IS NULL
                 OR julianday(p.keep_local_until) <= julianday(?2))
            AND NOT EXISTS (SELECT 1 FROM queue q WHERE q.post_id = p.id
                AND q.state NOT IN ('sent', 'skipped'))
            AND NOT EXISTS (SELECT 1 FROM jobs j WHERE j.post_id = p.id
                AND j.state IN ('pending', 'running'))
          ORDER BY d.latest, p.id";

pub fn candidates(conn: &Connection, cutoff: DateTime<Utc>, limit: i64) -> Result<Vec<i64>> {
    let sql = format!("{CANDIDATE_SQL} LIMIT ?3");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(
        params![fmt_ts(cutoff), fmt_ts(Utc::now()), limit.max(1)],
        |row| row.get(0),
    )?;
    rows.collect::<Result<Vec<_>>>()
}

/// Every eligible post, oldest delivery first.
///
/// A reclamation pass scans all of them: the limit is applied to the posts
/// that actually have something to reclaim, so a long run of already-remote or
/// permanently-unmirrored posts cannot starve newer ones forever.
pub fn candidates_all(conn: &Connection, cutoff: DateTime<Utc>) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare(CANDIDATE_SQL)?;
    let rows = stmt.query_map(params![fmt_ts(cutoff), fmt_ts(Utc::now())], |row| {
        row.get(0)
    })?;
    rows.collect::<Result<Vec<_>>>()
}

// Keep SQL and bind lists bounded, including on MySQL where repeating a list
// in the UNION binds every occurrence again.
const ID_BATCH: usize = 512;

fn sorted_ids(ids: &[i64]) -> Vec<i64> {
    let mut ids = ids.to_vec();
    ids.sort_unstable();
    ids.dedup();
    ids
}

/// Blobs that must keep their local file even though the given posts are being
/// pruned: everything another (non-pruned) post still references, every poster
/// hash (posters are derived locally and are never archived), and every
/// independent source-snapshot medium.
///
/// Source snapshots are checked without regard to `pruning`: `source_media`
/// only exists for archive-only captures whose files are the only copy the
/// archive has, so they always stay local.
pub fn protected_hashes(conn: &Connection, pruning: &[i64]) -> Result<HashSet<String>> {
    let mut out = HashSet::new();
    let mut stmt = conn.prepare(
        "SELECT poster_hash FROM media_compressions WHERE poster_hash IS NOT NULL
         UNION SELECT poster_hash FROM media WHERE poster_hash IS NOT NULL
         UNION SELECT poster_hash FROM media_merge_sources WHERE poster_hash IS NOT NULL
         UNION SELECT blob_hash FROM source_media
         UNION SELECT poster_hash FROM source_media WHERE poster_hash IS NOT NULL",
    )?;
    for hash in stmt.query_map([], |row| row.get(0))? {
        out.insert(hash?);
    }

    // Partition the owner ID domain into disjoint bands. Each band excludes
    // *all* candidate IDs within its bounds; a bare chunked NOT IN would
    // wrongly protect blobs belonging to candidates in other chunks.
    let pruning = sorted_ids(pruning);
    let mut start = i64::MIN;
    for batch in pruning.chunks(ID_BATCH) {
        let end = batch[batch.len() - 1];
        // A densely packed band can contain no non-candidate owner at all.
        if end
            .checked_sub(start)
            .and_then(|span| usize::try_from(span).ok())
            != Some(batch.len() - 1)
        {
            protected_in_band(conn, &mut out, start, end, batch)?;
        }
        let Some(next) = end.checked_add(1) else {
            return Ok(out);
        };
        start = next;
    }
    protected_in_band(conn, &mut out, start, i64::MAX, &[])?;
    Ok(out)
}

fn protected_in_band(
    conn: &Connection,
    out: &mut HashSet<String>,
    start: i64,
    end: i64,
    excluded: &[i64],
) -> Result<()> {
    // The owner key starts an index on each table, so each band can be
    // restricted at the index before testing this small list of exclusions.
    let owners = format!(
        "post_id BETWEEN ?1 AND ?2{}",
        and_not_in("post_id", 3, excluded.len())
    );
    let mut stmt = conn.prepare(&format!(
        "SELECT blob_hash FROM media WHERE {owners}
         UNION SELECT blob_hash FROM media_merge_sources WHERE {owners}
         UNION SELECT blob_hash FROM media_merges WHERE {owners}
         UNION SELECT blob_hash FROM media_compressions WHERE {owners}",
    ))?;
    let ids = [start, end].into_iter().chain(excluded.iter().copied());
    for hash in stmt.query_map(params_from_iter(ids), |row| row.get(0))? {
        out.insert(hash?);
    }
    Ok(())
}

/// Every blob hash the given posts reference, including hidden archive roles,
/// locally derived posters, and the media of their independent source snapshots.
///
/// A candidate whose outgoing gallery is empty cannot be planned against the
/// mirror ledger, so the caller protects all of these hashes instead.
pub(crate) fn owned_hashes_for_posts(conn: &Connection, ids: &[i64]) -> Result<Vec<String>> {
    let mut out = HashSet::new();
    for batch in ids.chunks(ID_BATCH) {
        let slots = in_list(1, batch.len());
        let mut stmt = conn.prepare(&format!(
            "SELECT blob_hash FROM media WHERE post_id IN {slots}
             UNION SELECT blob_hash FROM media_merge_sources WHERE post_id IN {slots}
             UNION SELECT blob_hash FROM media_merges WHERE post_id IN {slots}
             UNION SELECT blob_hash FROM media_compressions WHERE post_id IN {slots}
             UNION SELECT poster_hash FROM media
                  WHERE post_id IN {slots} AND poster_hash IS NOT NULL
             UNION SELECT poster_hash FROM media_merge_sources
                  WHERE post_id IN {slots} AND poster_hash IS NOT NULL
             UNION SELECT poster_hash FROM media_compressions
                  WHERE post_id IN {slots} AND poster_hash IS NOT NULL
             UNION SELECT sm.blob_hash FROM source_media sm
                  JOIN saved_post_sources link ON link.source_post_id = sm.source_post_id
                  WHERE link.post_id IN {slots}
             UNION SELECT sm.poster_hash FROM source_media sm
                  JOIN saved_post_sources link ON link.source_post_id = sm.source_post_id
                  WHERE link.post_id IN {slots} AND sm.poster_hash IS NOT NULL",
        ))?;
        for hash in stmt.query_map(params_from_iter(batch), |row| row.get(0))? {
            out.insert(hash?);
        }
    }
    Ok(out.into_iter().collect())
}

/// Eligible posts whose completed mirror predates the file ledger: the mirror
/// row says `done` but there is not one `mirror_files` row for that sink.
///
/// A `done` mirror is not proof of what the sink holds, so these posts stay
/// local until `storage sync --refresh` rebuilds the ledger. The count is the
/// actionable hint for that rebuild; it is never turned into coverage.
pub fn done_without_ledger(conn: &Connection, pruning: &[i64], sinks: &[String]) -> Result<usize> {
    if pruning.is_empty() || sinks.is_empty() {
        return Ok(0);
    }

    // Counts may be summed because the chunks have no IDs in common. A post
    // missing two sinks' ledgers must still count only once.
    let pruning = sorted_ids(pruning);
    let mut total = 0;
    for batch in pruning.chunks(ID_BATCH) {
        let values = batch
            .iter()
            .copied()
            .map(Value::Integer)
            .chain(sinks.iter().cloned().map(Value::Text))
            .collect::<Vec<_>>();
        let count: i64 = conn.query_row(
            &format!(
                "SELECT COUNT(DISTINCT m.post_id) FROM mirrors m
              WHERE m.state = 'done'
                AND m.sink IN {}
                AND m.post_id IN {}
                AND NOT EXISTS (SELECT 1 FROM mirror_files f
                                 WHERE f.post_id = m.post_id AND f.sink = m.sink)",
                in_list(1 + batch.len(), sinks.len()),
                in_list(1, batch.len()),
            ),
            values,
            |row| row.get(0),
        )?;
        total += count.max(0) as usize;
    }
    Ok(total)
}

/// `<columns> IN ((…), …>` for the given files, starting at parameter `start`,
/// or a never-matching predicate when the list is empty.
fn file_filter(start: usize, files: &[FileKey]) -> String {
    if files.is_empty() {
        return "1 = 0".to_string();
    }
    format!(
        "(mirror_files.role, mirror_files.blob_hash, mirror_files.object_key) IN {}",
        crate::db::sql::tuple_in_list(start, files.len(), 3)
    )
}

fn file_values(files: &[FileKey]) -> Vec<crate::db::sql::Value> {
    files
        .iter()
        .flat_map(|file| {
            [
                crate::db::sql::Value::Text(file.role.clone()),
                crate::db::sql::Value::Text(file.hash.clone()),
                crate::db::sql::Value::Text(file.key.clone()),
            ]
        })
        .collect()
}

/// Mark files as archived: the sinks now hold the only copy. Idempotent; the
/// timestamp records the first mark, before unlinking, not a later retry.
pub fn mark_archived(conn: &Connection, post_id: i64, files: &[FileKey]) -> Result<usize> {
    let sql = format!(
        "UPDATE mirror_files SET archived_at = ?2
          WHERE post_id = ?1 AND archived_at IS NULL AND {}",
        file_filter(3, files)
    );
    let mut values = vec![
        crate::db::sql::Value::Integer(post_id),
        crate::db::sql::Value::Text(fmt_ts(Utc::now())),
    ];
    values.extend(file_values(files));
    conn.execute(&sql, values)
}

/// Take the archived mark back, e.g. when removing the local file failed or a
/// restore put it back.
pub fn clear_archived(conn: &Connection, post_id: i64, files: &[FileKey]) -> Result<usize> {
    let sql = format!(
        "UPDATE mirror_files SET archived_at = NULL
          WHERE post_id = ?1 AND {}",
        file_filter(2, files)
    );
    let mut values = vec![crate::db::sql::Value::Integer(post_id)];
    values.extend(file_values(files));
    conn.execute(&sql, values)
}

/// The extension of one blob, for paths written by a restore.
pub fn blob_ext(conn: &Connection, hash: &str) -> Result<Option<String>> {
    conn.query_row(
        "SELECT ext FROM blobs WHERE hash = ?1",
        params![hash],
        |row| row.get(0),
    )
    .optional()
}

/// Keep a restored post's files local until `until`, so the retention sweep
/// does not undo the restore on its next pass.
pub fn keep_local_until(conn: &Connection, post_id: i64, until: DateTime<Utc>) -> Result<()> {
    conn.execute(
        "UPDATE posts SET keep_local_until = ?2 WHERE id = ?1",
        params![post_id, fmt_ts(until)],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Db;
    use crate::db::posts::NewMedia;

    fn db() -> Db {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path().join("t.sqlite3")).unwrap();
        std::mem::forget(dir);
        db
    }

    fn blob(conn: &Connection, hash: &str) {
        conn.execute(
            "INSERT OR IGNORE INTO blobs (hash, ext, bytes, created_at) VALUES (?1, 'png', 10, ?2)",
            params![hash, fmt_ts(Utc::now())],
        )
        .unwrap();
    }

    fn sent_post(db: &Db, days_ago: i64, media: &[NewMedia]) -> i64 {
        db.with(|conn| {
            conn.execute(
                "INSERT OR IGNORE INTO channels (id, title, tg_id, created_at) VALUES (1, 'c', '-1001', '2026-01-01')",
                [],
            )?;
            for item in media {
                blob(conn, &item.blob_hash);
            }
            let mut post = crate::source::NormalizedPost::new("pixiv", days_ago.to_string());
            post.title = Some("x".into());
            let (id, _) = crate::db::posts::upsert(conn, &post, media)?;
            // imported before it was sent, as a real archive entry would be
            conn.execute(
                "UPDATE posts SET imported_at = ?2, updated_at = ?2 WHERE id = ?1",
                params![id, fmt_ts(Utc::now() - chrono::Duration::days(days_ago + 5))],
            )?;
            let sent = fmt_ts(Utc::now() - chrono::Duration::days(days_ago));
            conn.execute(
                "INSERT INTO queue (post_id, channel_id, state, sent_at, added_at) VALUES (?1, 1, 'sent', ?2, ?2)",
                params![id, sent],
            )?;
            Ok(id)
        })
        .unwrap()
    }

    fn media(hash: &str) -> NewMedia {
        NewMedia {
            blob_hash: hash.into(),
            ext: "png".into(),
            mime: None,
            width: Some(8),
            height: Some(8),
            bytes: 10,
            is_video: false,
            poster_hash: None,
            sensitive: false,
            meta_json: None,
        }
    }

    fn candidate_ids(db: &Db, days: i64, limit: i64) -> Vec<i64> {
        let cutoff = Utc::now() - chrono::Duration::days(days);
        db.with(|conn| candidates(conn, cutoff, limit)).unwrap()
    }

    #[test]
    fn old_delivered_posts_are_candidates_and_recent_ones_are_not() {
        let db = db();
        let old = sent_post(&db, 5, &[media("a")]);
        let recent = sent_post(&db, 1, &[media("b")]);
        let ids = candidate_ids(&db, 2, 50);
        assert!(ids.contains(&old));
        assert!(!ids.contains(&recent), "the send is too recent");
    }

    #[test]
    fn posts_with_work_in_flight_are_skipped() {
        let db = db();
        let id = sent_post(&db, 5, &[media("a")]);
        // a queued (not yet sent) delivery blocks pruning
        db.with(|conn| {
            conn.execute(
                "UPDATE queue SET state = 'queued', sent_at = NULL WHERE post_id = ?1",
                params![id],
            )?;
            Ok(())
        })
        .unwrap();
        assert!(!candidate_ids(&db, 2, 50).contains(&id));
        // an unknown send must block too: it may need a manual resolution
        db.with(|conn| {
            conn.execute(
                "UPDATE queue SET state = 'unknown' WHERE post_id = ?1 AND state = 'queued'",
                params![id],
            )?;
            Ok(())
        })
        .unwrap();
        assert!(!candidate_ids(&db, 2, 50).contains(&id));
        // and so does a running job that may read the local files
        db.with(|conn| {
            conn.execute(
                "DELETE FROM queue WHERE post_id = ?1 AND state = 'unknown'",
                params![id],
            )?;
            conn.execute(
                "INSERT INTO jobs (kind, state, post_id, created_at, updated_at)
                  VALUES ('merge_media', 'running', ?1, ?2, ?2)",
                params![id, fmt_ts(Utc::now())],
            )?;
            Ok(())
        })
        .unwrap();
        assert!(!candidate_ids(&db, 2, 50).contains(&id));
    }

    #[test]
    fn a_restore_keep_window_blocks_pruning() {
        let db = db();
        let id = sent_post(&db, 5, &[media("a")]);
        db.with(|conn| {
            conn.execute(
                "UPDATE posts SET keep_local_until = ?2 WHERE id = ?1",
                params![id, fmt_ts(Utc::now() + chrono::Duration::days(7))],
            )?;
            Ok(())
        })
        .unwrap();
        assert!(!candidate_ids(&db, 2, 50).contains(&id));
        db.with(|conn| {
            conn.execute(
                "UPDATE posts SET keep_local_until = ?2 WHERE id = ?1",
                params![id, fmt_ts(Utc::now() - chrono::Duration::days(1))],
            )?;
            Ok(())
        })
        .unwrap();
        assert!(candidate_ids(&db, 2, 50).contains(&id));
    }

    #[test]
    fn hashes_used_by_other_posts_or_as_posters_are_protected() {
        let db = db();
        // the pruned post uses "shared" and "solo"; a too-recent post also
        // uses "shared", and the pruned post has a video poster "poster"
        let mut video = media("shared");
        video.is_video = true;
        video.poster_hash = Some("poster".into());
        let pruned = sent_post(&db, 5, &[video, media("solo")]);
        let other = sent_post(&db, 1, &[media("shared")]);

        let protected = db.with(|conn| protected_hashes(conn, &[pruned])).unwrap();
        assert!(
            protected.contains("shared"),
            "a blob another post still uses must stay local"
        );
        assert!(
            protected.contains("poster"),
            "posters are derived locally and never archived"
        );
        assert!(
            !protected.contains("solo"),
            "the pruned post's own file is not protected by itself"
        );
        assert_ne!(pruned, other);
    }

    #[test]
    fn owned_hashes_include_hidden_roles_and_posters() {
        let db = db();
        let id = sent_post(&db, 5, &[media("shown")]);
        db.with(|conn| {
            for hash in ["hidden", "merged", "squeezed"] {
                conn.execute(
                    "INSERT INTO blobs (hash, ext, bytes, created_at)
                     VALUES (?1, 'png', 3, ?2)",
                    params![hash, fmt_ts(Utc::now())],
                )?;
            }
            conn.execute(
                "INSERT INTO media_merge_sources
                 (post_id, ordinal, blob_hash, is_video, sensitive)
                 VALUES (?1, 0, 'hidden', 0, 0)",
                [id],
            )?;
            conn.execute(
                "INSERT INTO media_merges
                 (post_id, first_ordinal, last_ordinal, blob_hash, width, height)
                 VALUES (?1, 0, 1, 'merged', 8, 8)",
                [id],
            )?;
            conn.execute(
                "INSERT INTO media_compressions
                 (post_id, first_ordinal, blob_hash, width, height, poster_hash)
                 VALUES (?1, 1, 'squeezed', 4, 4, 'poster')",
                [id],
            )?;
            Ok(())
        })
        .unwrap();

        let hashes = db.with(|conn| owned_hashes_for_posts(conn, &[id])).unwrap();
        for expected in ["shown", "hidden", "merged", "squeezed", "poster"] {
            assert!(
                hashes.iter().any(|hash| hash == expected),
                "{expected} is missing from {hashes:?}"
            );
        }
    }

    #[test]
    fn independent_source_snapshot_files_always_stay_local() {
        let db = db();
        let pruned = sent_post(&db, 5, &[media("a")]);
        db.with(|conn| {
            for hash in ["snapshot", "snapshot-poster"] {
                blob(conn, hash);
            }
            conn.execute(
                "INSERT INTO source_posts
                     (source, source_id, rating, imported_at, updated_at, owns_media)
                 VALUES ('pixiv', 'archive-only', 'sfw',
                         '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', 1)",
                [],
            )?;
            let source_id = conn.last_insert_rowid()?;
            conn.execute(
                "INSERT INTO source_media
                     (source_post_id, ordinal, blob_hash, is_video, poster_hash, sensitive)
                 VALUES (?1, 0, 'snapshot', 0, 'snapshot-poster', 0)",
                [source_id],
            )?;
            conn.execute(
                "INSERT INTO saved_post_sources (post_id, source_post_id) VALUES (?1, ?2)",
                params![pruned, source_id],
            )?;
            Ok(())
        })
        .unwrap();

        // Even when the post sharing the snapshot is being pruned, the
        // snapshot's own archive stays local: it is the only copy.
        let protected = db.with(|conn| protected_hashes(conn, &[pruned])).unwrap();
        for hash in ["snapshot", "snapshot-poster"] {
            assert!(
                protected.contains(hash),
                "{hash} is the independent snapshot's only copy"
            );
        }

        // A post with an empty outgoing gallery protects everything it owns,
        // including the media of its snapshots.
        let owned = db
            .with(|conn| owned_hashes_for_posts(conn, &[pruned]))
            .unwrap();
        for hash in ["snapshot", "snapshot-poster"] {
            assert!(
                owned.iter().any(|candidate| candidate == hash),
                "{hash} is missing from {owned:?}"
            );
        }
    }

    #[test]
    fn large_candidate_lists_keep_exact_owner_and_legacy_membership() {
        let db = db();
        db.with(|conn| {
            let tx = conn.transaction()?;
            for hash in ["candidate-only", "shared", "snapshot", "poster", "before", "after"] {
                blob(&tx, hash);
            }
            tx.execute_batch(
                "WITH RECURSIVE ids(id) AS (
                     SELECT 1 UNION ALL SELECT id + 2 FROM ids WHERE id < 65999
                 ), owners AS (
                     SELECT id FROM ids UNION ALL SELECT -1
                     UNION ALL SELECT 1024 UNION ALL SELECT 66000
                 )
                 INSERT INTO posts(id, source, source_id, imported_at, updated_at)
                 SELECT id, 'pixiv', CAST(id AS TEXT), '2026-01-01', '2026-01-01' FROM owners;
                 INSERT INTO media(post_id, ordinal, blob_hash, poster_hash) VALUES
                     (-1, 0, 'before', NULL), (66000, 0, 'after', NULL),
                     (1, 0, 'candidate-only', 'poster'), (65999, 0, 'candidate-only', NULL),
                     (1, 1, 'shared', NULL), (1024, 0, 'shared', NULL), (1025, 0, 'snapshot', NULL);
                 INSERT INTO source_posts(id, source, source_id, rating, imported_at, updated_at, owns_media)
                 VALUES (1, 'pixiv', 'snapshot', 'sfw', '2026-01-01', '2026-01-01', 1);
                 INSERT INTO source_media(source_post_id, ordinal, blob_hash, is_video, sensitive)
                 VALUES (1, 0, 'snapshot', 0, 0);
                 INSERT INTO saved_post_sources(post_id, source_post_id) VALUES (1025, 1);
                 INSERT INTO mirrors(post_id, sink, state, updated_at) VALUES
                     (1023, 's3', 'done', '2026-01-01'), (1023, 'webdav', 'done', '2026-01-01'),
                     (65999, 'webdav', 'done', '2026-01-01'), (1025, 's3', 'done', '2026-01-01'),
                     (1024, 's3', 'done', '2026-01-01'), (3, 'local', 'done', '2026-01-01'),
                     (5, 's3', 'pending', '2026-01-01');
                 INSERT INTO mirror_files(post_id, sink, role, blob_hash, object_key, bytes)
                 VALUES (1025, 's3', 'published', 'snapshot', 'pixiv/1025/00.png', 10);",
            )?;

            // Unsorted IDs, with a duplicate and candidates on both sides of
            // the first band boundary. This exceeds SQLite's bind ceiling.
            let mut candidates: Vec<_> = (1..=65999).rev().step_by(2).collect();
            candidates.push(1023);
            let expected = ["before", "after", "shared", "snapshot", "poster"]
                .map(str::to_string)
                .into_iter()
                .collect();
            assert_eq!(protected_hashes(&tx, &candidates)?, expected);
            assert_eq!(
                done_without_ledger(&tx, &candidates, &["s3".into(), "webdav".into()])?,
                2
            );

            // Both helpers are safe inside a caller-owned transaction and do
            // not change its lifetime or leave connection-local state behind.
            tx.rollback()?;
            assert!(protected_hashes(conn, &candidates)?.is_empty());
            assert_eq!(done_without_ledger(conn, &candidates, &["s3".into()])?, 0);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn archived_marks_set_and_clear_across_every_sink() {
        let db = db();
        let id = sent_post(&db, 5, &[media("a")]);
        let file = FileKey {
            role: "published".into(),
            hash: "a".into(),
            key: "pixiv/5/00.png".into(),
        };
        for sink in ["s3", "webdav"] {
            db.with(|conn| {
                conn.execute(
                    "INSERT INTO mirror_files (post_id, sink, role, blob_hash, object_key, bytes)
                     VALUES (?1, ?2, 'published', 'a', 'pixiv/5/00.png', 10)",
                    params![id, sink],
                )?;
                Ok(())
            })
            .unwrap();
        }
        let set = db
            .with(|conn| mark_archived(conn, id, std::slice::from_ref(&file)))
            .unwrap();
        assert_eq!(set, 2, "both sinks' rows are marked");
        db.with(|conn| {
            // Deliberately older than now, so a rewrite cannot pass because
            // both calls use the same second-resolution clock value.
            conn.execute(
                "UPDATE mirror_files SET archived_at = '2026-01-01T00:00:00Z' WHERE post_id = ?1",
                [id],
            )?;
            assert_eq!(mark_archived(conn, id, std::slice::from_ref(&file))?, 0);
            let preserved: i64 = conn.query_row(
                "SELECT COUNT(*) FROM mirror_files WHERE post_id = ?1 AND archived_at = '2026-01-01T00:00:00Z'",
                [id],
                |row| row.get(0),
            )?;
            assert_eq!(preserved, 2, "an already marked row keeps its timestamp");
            Ok(())
        })
        .unwrap();
        let cleared = db.with(|conn| clear_archived(conn, id, &[file])).unwrap();
        assert_eq!(cleared, 2);
    }
}
