//! Which confirmed sent posts may have their local media reclaimed.
//!
//! A post is a candidate when its latest confirmed delivery is older than the
//! retention cutoff, nothing is in flight for it (no active queue row, no
//! pending or running job) and its restore keep window has passed. Whether
//! every enabled sink actually holds the post's files is decided by
//! [`crate::storage::prune`] against the mirror ledger; this module only
//! narrows the search and protects shared blobs.

use crate::db::sql::{Connection, OptionalExtension, params};
use chrono::{DateTime, Utc};

use super::fmt_ts;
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
          ORDER BY d.latest";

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

/// Blobs that must keep their local file even though the given posts are being
/// pruned: everything another (non-pruned) post still references, every poster
/// hash (posters are derived locally and are never archived), and every
/// independent source-snapshot medium.
///
/// Source snapshots are checked without regard to `pruning`: `source_media`
/// only exists for archive-only captures whose files are the only copy the
/// archive has, so they always stay local.
pub fn protected_hashes(
    conn: &Connection,
    pruning: &[i64],
) -> Result<std::collections::HashSet<String>> {
    let mut out = std::collections::HashSet::new();
    // No posts are being pruned: every reference is a protected one.
    let exclusion = |column: &str| -> String {
        if pruning.is_empty() {
            "1 = 1".to_string()
        } else {
            format!(
                "{column} NOT IN ({})",
                crate::db::sql::placeholders(1, pruning.len())
            )
        }
    };
    let union = format!(
        "SELECT DISTINCT m.blob_hash FROM media m
                    WHERE {m}
                 UNION SELECT DISTINCT s.blob_hash FROM media_merge_sources s
                    WHERE {s}
                 UNION SELECT DISTINCT g.blob_hash FROM media_merges g
                    WHERE {g}
                 UNION SELECT DISTINCT c.blob_hash FROM media_compressions c
                    WHERE {c}
                 UNION SELECT DISTINCT c.poster_hash FROM media_compressions c
                    WHERE c.poster_hash IS NOT NULL
                  UNION SELECT DISTINCT m.poster_hash FROM media m WHERE m.poster_hash IS NOT NULL
                  UNION SELECT DISTINCT s.poster_hash FROM media_merge_sources s
                     WHERE s.poster_hash IS NOT NULL
                  UNION SELECT DISTINCT sm.blob_hash FROM source_media sm
                  UNION SELECT DISTINCT sm.poster_hash FROM source_media sm
                     WHERE sm.poster_hash IS NOT NULL",
        m = exclusion("m.post_id"),
        s = exclusion("s.post_id"),
        g = exclusion("g.post_id"),
        c = exclusion("c.post_id"),
    );
    let values: Vec<crate::db::sql::Value> = pruning
        .iter()
        .map(|id| crate::db::sql::Value::Integer(*id))
        .collect();
    let mut stmt = conn.prepare(&union)?;
    let rows = stmt.query_map(values, |row| row.get::<_, String>(0))?;
    for hash in rows {
        out.insert(hash?);
    }
    Ok(out)
}

/// Every blob hash one post references, including hidden archive roles,
/// locally derived posters, and the media of its independent source snapshots.
///
/// A candidate whose outgoing gallery is empty cannot be planned against the
/// mirror ledger, so the caller protects all of these hashes instead.
pub fn owned_hashes(conn: &Connection, post_id: i64) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT blob_hash FROM media WHERE post_id = ?1
         UNION SELECT blob_hash FROM media_merge_sources WHERE post_id = ?1
         UNION SELECT blob_hash FROM media_merges WHERE post_id = ?1
         UNION SELECT blob_hash FROM media_compressions WHERE post_id = ?1
         UNION SELECT poster_hash FROM media
              WHERE post_id = ?1 AND poster_hash IS NOT NULL
         UNION SELECT poster_hash FROM media_merge_sources
              WHERE post_id = ?1 AND poster_hash IS NOT NULL
         UNION SELECT poster_hash FROM media_compressions
              WHERE post_id = ?1 AND poster_hash IS NOT NULL
         UNION SELECT sm.blob_hash FROM source_media sm
              JOIN saved_post_sources link ON link.source_post_id = sm.source_post_id
              WHERE link.post_id = ?1
         UNION SELECT sm.poster_hash FROM source_media sm
              JOIN saved_post_sources link ON link.source_post_id = sm.source_post_id
              WHERE link.post_id = ?1 AND sm.poster_hash IS NOT NULL",
    )?;
    let rows = stmt.query_map([post_id], |row| row.get(0))?;
    rows.collect::<Result<Vec<_>>>()
}

/// Eligible posts whose completed mirror predates the file ledger: the mirror
/// row says `done` but there is not one `mirror_files` row for that sink.
///
/// A `done` mirror is not proof of what the sink holds, so these posts stay
/// local until `storage sync --refresh` rebuilds the ledger. The count is the
/// actionable hint for that rebuild; it is never turned into coverage.
pub fn done_without_ledger(conn: &Connection, pruning: &[i64], sinks: &[String]) -> Result<usize> {
    let sink_start = 1 + pruning.len();
    let mut values: Vec<crate::db::sql::Value> = pruning
        .iter()
        .map(|id| crate::db::sql::Value::Integer(*id))
        .chain(
            sinks
                .iter()
                .map(|sink| crate::db::sql::Value::Text(sink.clone())),
        )
        .collect();
    values.reserve(0);
    let count: i64 = conn.query_row(
        &format!(
            "SELECT COUNT(DISTINCT m.post_id) FROM mirrors m
              WHERE m.state = 'done'
                AND m.sink IN {}
                AND m.post_id IN {}
                AND NOT EXISTS (SELECT 1 FROM mirror_files f
                                 WHERE f.post_id = m.post_id AND f.sink = m.sink)",
            crate::db::sql::in_list(sink_start, sinks.len()),
            crate::db::sql::in_list(1, pruning.len())
        ),
        values,
        |row| row.get(0),
    )?;
    Ok(count.max(0) as usize)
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
/// timestamp says when the local file was removed, not when it was planned.
pub fn mark_archived(conn: &Connection, post_id: i64, files: &[FileKey]) -> Result<usize> {
    let sql = format!(
        "UPDATE mirror_files SET archived_at = ?2
          WHERE post_id = ?1 AND {}",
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

        let hashes = db.with(|conn| owned_hashes(conn, id)).unwrap();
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
        let owned = db.with(|conn| owned_hashes(conn, pruned)).unwrap();
        for hash in ["snapshot", "snapshot-poster"] {
            assert!(
                owned.iter().any(|candidate| candidate == hash),
                "{hash} is missing from {owned:?}"
            );
        }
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
        let cleared = db.with(|conn| clear_archived(conn, id, &[file])).unwrap();
        assert_eq!(cleared, 2);
    }
}
