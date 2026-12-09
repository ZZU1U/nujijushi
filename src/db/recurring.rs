//! Author-scoped recurring media rules.
//!
//! A rule says "this author reposts this exact artwork". Adding one hides the
//! blob in every existing post by the author and in every future import, using
//! the same `(blob_hash, occurrence)` source enumeration as the manual gallery
//! visibility toggle. Removing a rule only stops future hiding: existing
//! hidden rows stay, because the curator otherwise loses visibility changes
//! they made (or that an earlier rule made) on posts they may not have looked
//! at again. Hiding is idempotent, so re-imports are safe.

use std::collections::HashSet;

use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use super::media_merges;
use crate::error::Result;

#[derive(Debug, serde::Serialize)]
pub struct RecurringRule {
    pub blob_hash: String,
    pub author_id: i64,
    pub author_name: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// Create a rule and backfill every existing post by the author that contains
/// the blob. Returns whether the rule was newly created.
pub fn add(conn: &mut Connection, blob_hash: &str, author_id: i64) -> Result<bool> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let created = tx.execute(
        "INSERT INTO recurring_media (blob_hash, author_id, created_at) VALUES (?1, ?2, ?3)
         ON CONFLICT (blob_hash, author_id) DO NOTHING",
        params![blob_hash, author_id, super::fmt_ts(Utc::now())],
    )? > 0;
    apply_to_author(&tx, author_id, blob_hash)?;
    tx.commit()?;
    Ok(created)
}

/// Delete a rule. Existing `media_hidden_sources` rows are deliberately left
/// alone: removal is not an unhide, so a post whose artwork was hidden stays
/// hidden until the curator flips that item back.
pub fn remove(conn: &Connection, blob_hash: &str, author_id: i64) -> Result<bool> {
    Ok(conn.execute(
        "DELETE FROM recurring_media WHERE blob_hash = ?1 AND author_id = ?2",
        params![blob_hash, author_id],
    )? > 0)
}

pub fn list(conn: &Connection) -> Result<Vec<RecurringRule>> {
    let mut statement = conn.prepare(
        "SELECT r.blob_hash, r.author_id, a.name, r.created_at
         FROM recurring_media r LEFT JOIN authors a ON a.id = r.author_id
         ORDER BY r.created_at, r.blob_hash, r.author_id",
    )?;
    Ok(statement
        .query_map([], |row| {
            let created_at: String = row.get(3)?;
            Ok(RecurringRule {
                blob_hash: row.get(0)?,
                author_id: row.get(1)?,
                author_name: row.get(2)?,
                created_at: super::parse_ts(&created_at).ok_or_else(|| {
                    rusqlite::Error::FromSqlConversionFailure(
                        3,
                        rusqlite::types::Type::Text,
                        Box::new(std::io::Error::other(format!(
                            "bad recurring_media.created_at: {created_at}"
                        ))),
                    )
                })?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

/// Hide every source item of one post whose `(post author, blob)` has a rule.
/// Returns the number of hidden rows inserted (0 when all were already hidden).
pub(crate) fn apply_to_post(conn: &Connection, post_id: i64) -> Result<usize> {
    let author_id: Option<i64> = conn
        .query_row(
            "SELECT author_id FROM posts WHERE id = ?1",
            [post_id],
            |row| row.get::<_, Option<i64>>(0),
        )
        .optional()?
        .flatten();
    let Some(author_id) = author_id else {
        return Ok(0);
    };
    let rules: HashSet<String> = conn
        .prepare("SELECT blob_hash FROM recurring_media WHERE author_id = ?1")?
        .query_map([author_id], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    if rules.is_empty() {
        return Ok(0);
    }
    let mut insert = conn.prepare(
        "INSERT OR IGNORE INTO media_hidden_sources (post_id, blob_hash, occurrence)
         VALUES (?1, ?2, ?3)",
    )?;
    let mut inserted = 0;
    for (blob_hash, occurrence) in media_merges::source_keys_for_post(conn, post_id)? {
        if rules.contains(&blob_hash) {
            inserted += insert.execute(params![post_id, blob_hash, occurrence])?;
        }
    }
    Ok(inserted)
}

/// Backfill one `(author, blob)` rule across every existing post by the author
/// that still references the blob, either as a source or after a gallery edit.
pub(crate) fn apply_to_author(conn: &Connection, author_id: i64, blob_hash: &str) -> Result<usize> {
    let post_ids: Vec<i64> = conn
        .prepare(
            "SELECT p.id FROM posts p
             WHERE p.author_id = ?1
               AND (EXISTS (SELECT 1 FROM media m
                            WHERE m.post_id = p.id AND m.blob_hash = ?2)
                    OR EXISTS (SELECT 1 FROM media_merge_sources s
                               WHERE s.post_id = p.id AND s.blob_hash = ?2))
             ORDER BY p.id",
        )?
        .query_map(params![author_id, blob_hash], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut inserted = 0;
    for post_id in post_ids {
        inserted += apply_to_post(conn, post_id)?;
    }
    Ok(inserted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Db;
    use crate::db::posts::{self, NewMedia};
    use crate::source::{NormalizedPost, PostAuthor};

    struct Fixture {
        _home: tempfile::TempDir,
        db: Db,
        config: crate::config::Config,
    }

    fn fixture() -> Fixture {
        let home = tempfile::tempdir().unwrap();
        let config = crate::config::Config::load_from_home(home.path().to_owned()).unwrap();
        let db = Db::open_in_memory().unwrap();
        Fixture {
            _home: home,
            db,
            config,
        }
    }

    fn still(hash: &str) -> NewMedia {
        NewMedia {
            blob_hash: hash.into(),
            ext: "png".into(),
            mime: Some("image/png".into()),
            width: Some(8),
            height: Some(8),
            bytes: 10,
            is_video: false,
            poster_hash: None,
            sensitive: false,
            meta_json: None,
        }
    }

    fn author(source_id: &str, name: &str) -> PostAuthor {
        PostAuthor {
            source_id: source_id.into(),
            name: Some(name.into()),
            handle: None,
            url: None,
        }
    }

    impl Fixture {
        fn post(&self, source_id: &str, author: &PostAuthor, media: &[NewMedia]) -> i64 {
            let mut post = NormalizedPost::new("pixiv", source_id);
            post.author = Some(author.clone());
            self.db
                .with(|conn| posts::upsert(conn, &post, media).map(|(id, _)| id))
                .unwrap()
        }

        fn author_id(&self, source_id: &str) -> i64 {
            self.db
                .with(|conn| {
                    conn.query_row(
                        "SELECT id FROM authors WHERE source = 'pixiv' AND source_id = ?1",
                        [source_id],
                        |row| row.get(0),
                    )
                    .map_err(Into::into)
                })
                .unwrap()
        }

        fn hidden(&self, post_id: i64) -> Vec<(String, i64)> {
            self.db
                .with(|conn| {
                    let mut statement = conn.prepare(
                        "SELECT blob_hash, occurrence FROM media_hidden_sources
                         WHERE post_id = ?1 ORDER BY blob_hash, occurrence",
                    )?;
                    Ok(statement
                        .query_map([post_id], |row| Ok((row.get(0)?, row.get(1)?)))?
                        .collect::<rusqlite::Result<_>>()?)
                })
                .unwrap()
        }

        fn outgoing_hashes(&self, post_id: i64) -> Vec<String> {
            self.db
                .with(|conn| {
                    Ok(super::super::media_merges::outgoing_post(conn, post_id)?
                        .media
                        .into_iter()
                        .map(|item| item.blob_hash)
                        .collect())
                })
                .unwrap()
        }
    }

    #[test]
    fn add_list_and_remove_round_trip() {
        let f = fixture();
        let artist = author("artist", "Artist");
        f.post("one", &artist, &[still("a")]);
        let author_id = f.author_id("artist");

        assert!(f.db.with(|conn| add(conn, "a", author_id)).unwrap());
        assert!(
            !f.db.with(|conn| add(conn, "a", author_id)).unwrap(),
            "a repeated add is not a new rule"
        );
        let rules = f.db.with(|conn| list(conn)).unwrap();
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].blob_hash, "a");
        assert_eq!(rules[0].author_id, author_id);
        assert_eq!(rules[0].author_name.as_deref(), Some("Artist"));

        assert!(f.db.with(|conn| remove(conn, "a", author_id)).unwrap());
        assert!(!f.db.with(|conn| remove(conn, "a", author_id)).unwrap());
        assert!(f.db.with(|conn| list(conn)).unwrap().is_empty());
    }

    #[test]
    fn add_backfills_occurrence_correct_hidden_rows() {
        let f = fixture();
        let artist = author("artist", "Artist");
        // "a" appears twice, interleaved with another blob: occurrences 0 and 1.
        let first = f.post("one", &artist, &[still("a"), still("b"), still("a")]);
        let second = f.post("two", &artist, &[still("b"), still("a")]);
        let other_author = author("other", "Other");
        let not_this_author = f.post("three", &other_author, &[still("a")]);
        // No author means no rule can match.
        let anonymous = {
            let mut post = NormalizedPost::new("pixiv", "four");
            post.author = None;
            f.db.with(|conn| posts::upsert(conn, &post, &[still("a")]))
                .unwrap()
                .0
        };
        let author_id = f.author_id("artist");

        let inserted = f.db.with(|conn| add(conn, "a", author_id)).unwrap();
        assert!(inserted);
        assert_eq!(
            f.hidden(first),
            [("a".to_owned(), 0), ("a".to_owned(), 1)],
            "both occurrences of the blob are hidden, and nothing else"
        );
        assert_eq!(f.hidden(second), [("a".to_owned(), 0)]);
        assert!(f.hidden(not_this_author).is_empty());
        assert!(f.hidden(anonymous).is_empty());
        assert_eq!(f.outgoing_hashes(first), ["b"]);
        assert_eq!(f.outgoing_hashes(second), ["b"]);
    }

    #[test]
    fn apply_to_post_is_idempotent_and_hides_every_rule_hit() {
        let f = fixture();
        let artist = author("artist", "Artist");
        let post_id = f.post("one", &artist, &[still("a"), still("b"), still("c")]);
        let author_id = f.author_id("artist");
        f.db.with(|conn| add(conn, "a", author_id)).unwrap();
        f.db.with(|conn| add(conn, "c", author_id)).unwrap();
        assert_eq!(f.hidden(post_id).len(), 2);

        let again = f.db.with(|conn| apply_to_post(conn, post_id)).unwrap();
        assert_eq!(again, 0, "already-hidden rows are not inserted twice");
        assert_eq!(f.hidden(post_id).len(), 2);

        // A manually unhidden row is restored by the next application, which
        // is how a re-import keeps a rule authoritative.
        f.db.with(|conn| {
            conn.execute(
                "DELETE FROM media_hidden_sources WHERE post_id = ?1 AND blob_hash = 'a'",
                [post_id],
            )?;
            Ok(())
        })
        .unwrap();
        assert_eq!(f.db.with(|conn| apply_to_post(conn, post_id)).unwrap(), 1);
        assert_eq!(f.hidden(post_id).len(), 2);
    }

    #[test]
    fn removing_a_rule_leaves_existing_hides_in_place() {
        let f = fixture();
        let artist = author("artist", "Artist");
        let existing = f.post("one", &artist, &[still("a"), still("b")]);
        let author_id = f.author_id("artist");
        f.db.with(|conn| add(conn, "a", author_id)).unwrap();
        assert_eq!(f.hidden(existing), [("a".to_owned(), 0)]);

        f.db.with(|conn| remove(conn, "a", author_id)).unwrap();
        assert_eq!(
            f.hidden(existing),
            [("a".to_owned(), 0)],
            "removal must not unhide what an earlier rule hid"
        );
        assert_eq!(f.outgoing_hashes(existing), ["b"]);

        // A newly imported post is no longer hidden by the removed rule.
        let later = f.post("two", &artist, &[still("a")]);
        assert!(f.hidden(later).is_empty());
        assert_eq!(f.outgoing_hashes(later), ["a"]);
    }

    #[test]
    fn imports_hide_ruled_media_and_reimports_stay_idempotent() {
        let f = fixture();
        let artist = author("artist", "Artist");
        // An earlier post by the author proves the rule exists before the
        // import that must pick it up.
        f.post("seed", &artist, &[still("seed"), still("a")]);
        let author_id = f.author_id("artist");
        assert!(f.db.with(|conn| add(conn, "a", author_id)).unwrap());

        let mut post = NormalizedPost::new("pixiv", "fresh");
        post.author = Some(artist.clone());
        let media = [still("a"), still("b")];
        let stored =
            f.db.with(|conn| posts::store_import(conn, &post, &media, None, false, &f.config))
                .unwrap();
        let post_id = stored.post_id.unwrap();
        assert!(stored.created);
        assert_eq!(f.hidden(post_id), [("a".to_owned(), 0)]);
        assert_eq!(f.outgoing_hashes(post_id), ["b"]);

        // Re-importing the same source refreshes media and re-applies the rule
        // without duplicating hidden rows.
        let reimported =
            f.db.with(|conn| posts::store_import(conn, &post, &media, None, false, &f.config))
                .unwrap();
        assert!(!reimported.created);
        assert_eq!(f.hidden(post_id), [("a".to_owned(), 0)]);
        assert_eq!(f.outgoing_hashes(post_id), ["b"]);
    }

    #[test]
    fn imports_without_an_author_are_left_alone() {
        let f = fixture();
        let artist = author("artist", "Artist");
        f.post("seed", &artist, &[still("a")]);
        let author_id = f.author_id("artist");
        f.db.with(|conn| add(conn, "a", author_id)).unwrap();

        // A post with no author cannot match an author-scoped rule, and the
        // import must not fail on the empty author join.
        let post = NormalizedPost::new("local", "anonymous");
        let media = [still("a")];
        let stored =
            f.db.with(|conn| posts::store_import(conn, &post, &media, None, false, &f.config))
                .unwrap();
        let post_id = stored.post_id.unwrap();
        assert!(f.hidden(post_id).is_empty());
        assert_eq!(f.outgoing_hashes(post_id), ["a"]);
    }
}
