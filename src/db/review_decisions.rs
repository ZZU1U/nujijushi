//! Review-decision event log and aggregate statistics for approval likelihood.
//!
//! The table only holds explicit verdict outcomes (`approved` / `rejected`):
//! manual decisions recorded by the web UI, bot and CLI, plus the one-time
//! backfill of verdicts that predate the log. Automatic hard-block rejections
//! are not recorded here. All SQL for the log lives in this module and uses
//! portable syntax (no `RETURNING`, no SQLite-only functions).

use std::fmt;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::approval::{ApprovalStats, DecisionCounts};
use crate::db::sql::{Connection, OptionalExtension, Row, params};
use crate::db::{fmt_ts, get_ts_required};
use crate::error::{Error, Result};
use crate::model::PostState;

/// Origin used for decisions taken in the admin UI, bot or CLI.
pub const ORIGIN_MANUAL: &str = "manual";
/// Origin of the one-time seed of verdicts that predate the decision log.
pub const ORIGIN_BACKFILL: &str = "backfill";

/// The two verdict outcomes stored in `post_review_decisions.decision`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReviewDecision {
    Approved,
    Rejected,
}

impl ReviewDecision {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Approved => "approved",
            Self::Rejected => "rejected",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "approved" => Some(Self::Approved),
            "rejected" => Some(Self::Rejected),
            _ => None,
        }
    }

    /// The decision represented by a post state, if it is an approve/reject
    /// verdict (archived and new are not decisions).
    pub fn from_state(state: PostState) -> Option<Self> {
        match state {
            PostState::Approved => Some(Self::Approved),
            PostState::Rejected => Some(Self::Rejected),
            PostState::New | PostState::Archived => None,
        }
    }

    /// The post state this decision corresponds to.
    pub const fn post_state(self) -> PostState {
        match self {
            Self::Approved => PostState::Approved,
            Self::Rejected => PostState::Rejected,
        }
    }
}

impl fmt::Display for ReviewDecision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One row of the review-decision audit log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecisionRecord {
    pub id: i64,
    pub post_id: i64,
    pub decision: ReviewDecision,
    pub actor: Option<String>,
    pub origin: String,
    pub created_at: DateTime<Utc>,
}

/// Overall counts plus the most recent events, for a decision-log summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecisionSummary {
    pub overall: DecisionCounts,
    pub recent: Vec<DecisionRecord>,
}

fn parse_decision(raw: &str) -> Result<ReviewDecision> {
    ReviewDecision::parse(raw)
        .ok_or_else(|| Error::DbType(format!("unknown review decision: {raw}")))
}

fn add_count(counts: &mut DecisionCounts, decision: ReviewDecision, count: i64) {
    let count = u64::try_from(count).unwrap_or(0);
    match decision {
        ReviewDecision::Approved => counts.approved = counts.approved.saturating_add(count),
        ReviewDecision::Rejected => counts.rejected = counts.rejected.saturating_add(count),
    }
}

const RECORD_COLUMNS: &str = "id, post_id, decision, actor, origin, created_at";

fn record_from_row(row: &Row) -> Result<DecisionRecord> {
    let raw: String = row.get("decision")?;
    Ok(DecisionRecord {
        id: row.get("id")?,
        post_id: row.get("post_id")?,
        decision: parse_decision(&raw)?,
        actor: row.get("actor")?,
        origin: row.get("origin")?,
        created_at: get_ts_required(row, "created_at")?,
    })
}

fn latest_decision(conn: &Connection<'_>, post_id: i64) -> Result<Option<ReviewDecision>> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT decision FROM post_review_decisions
             WHERE post_id = ?1 ORDER BY id DESC LIMIT 1",
            [post_id],
            |row| row.get(0),
        )
        .optional()?;
    raw.as_deref().map(parse_decision).transpose()
}

/// True when the last recorded decision for the post is already `decision`.
pub fn unchanged(conn: &Connection<'_>, post_id: i64, decision: ReviewDecision) -> Result<bool> {
    Ok(latest_decision(conn, post_id)? == Some(decision))
}

/// Record an approve/reject decision for a post.
///
/// Returns `Ok(false)` without inserting when the post's latest recorded
/// decision is already the same verdict, so a repeated approve/reject or a
/// no-op form submit cannot create duplicate log events. A reversal always
/// inserts a new event. Blank actors are stored as `NULL`; a blank origin falls
/// back to [`ORIGIN_MANUAL`].
///
/// Callers that already know the previous state should use
/// [`record_transition`], which also ignores unchanged states. Callers may run
/// this inside their transaction together with the post state update.
pub fn record_decision(
    conn: &Connection<'_>,
    post_id: i64,
    decision: ReviewDecision,
    actor: Option<&str>,
    origin: &str,
) -> Result<bool> {
    if unchanged(conn, post_id, decision)? {
        return Ok(false);
    }
    let actor = actor.map(str::trim).filter(|value| !value.is_empty());
    let origin = origin.trim();
    let origin = if origin.is_empty() {
        ORIGIN_MANUAL
    } else {
        origin
    };
    conn.execute(
        "INSERT INTO post_review_decisions (post_id, decision, actor, origin, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            post_id,
            decision.as_str(),
            actor,
            origin,
            fmt_ts(Utc::now())
        ],
    )?;
    Ok(true)
}

/// Record a state transition only when it is an actual approve/reject change.
///
/// A no-op (`previous == next`) and transitions to or from non-verdict states
/// (`new`, `archived`) return `Ok(false)` and log nothing. Use this helper when
/// the caller has both the old and new state on hand; it cannot be fooled by
/// callers that update `posts.state` before or after calling the log.
pub fn record_transition(
    conn: &Connection<'_>,
    post_id: i64,
    previous: PostState,
    next: PostState,
    actor: Option<&str>,
    origin: &str,
) -> Result<bool> {
    if previous == next {
        return Ok(false);
    }
    let Some(decision) = ReviewDecision::from_state(next) else {
        return Ok(false);
    };
    record_decision(conn, post_id, decision, actor, origin)
}

/// All decisions for one post, oldest first.
pub fn for_post(conn: &Connection<'_>, post_id: i64) -> Result<Vec<DecisionRecord>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {RECORD_COLUMNS} FROM post_review_decisions
         WHERE post_id = ?1 ORDER BY id"
    ))?;
    let rows = stmt.query_map([post_id], record_from_row)?;
    rows.collect()
}

/// The most recent decision recorded for one post.
pub fn latest(conn: &Connection<'_>, post_id: i64) -> Result<Option<DecisionRecord>> {
    conn.query_row(
        &format!(
            "SELECT {RECORD_COLUMNS} FROM post_review_decisions
             WHERE post_id = ?1 ORDER BY id DESC LIMIT 1"
        ),
        [post_id],
        record_from_row,
    )
    .optional()
}

/// The most recent decisions across all posts, newest first.
pub fn recent(conn: &Connection<'_>, limit: i64) -> Result<Vec<DecisionRecord>> {
    if limit <= 0 {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare(&format!(
        "SELECT {RECORD_COLUMNS} FROM post_review_decisions
         ORDER BY id DESC LIMIT ?1"
    ))?;
    let rows = stmt.query_map([limit], record_from_row)?;
    rows.collect()
}

fn load_overall(conn: &Connection<'_>) -> Result<DecisionCounts> {
    let mut overall = DecisionCounts::default();
    let mut stmt =
        conn.prepare("SELECT decision, COUNT(*) FROM post_review_decisions GROUP BY decision")?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
    })?;
    for row in rows {
        let (raw, count) = row?;
        add_count(&mut overall, parse_decision(&raw)?, count);
    }
    Ok(overall)
}

/// Overall counts plus recent events in one call for a decision-log view.
pub fn summary(conn: &Connection<'_>, recent_limit: i64) -> Result<DecisionSummary> {
    Ok(DecisionSummary {
        overall: load_overall(conn)?,
        recent: recent(conn, recent_limit)?,
    })
}

/// Load every aggregate bucket needed by [`crate::approval::score`] in one call.
///
/// * `overall` counts all logged decisions.
/// * `by_author` groups decisions by `posts.author_id` (posts without an author
///   are omitted from this map).
/// * `by_source` groups decisions by `posts.source`.
/// * `by_tag` counts decisions touching each effective tag through the
///   `active_post_tags` view, so manual tags, inherited artist tags and source
///   tags (minus removals) are all reflected. Each post/tag pair is counted once
///   per decision event because the view groups by `(post_id, tag_id)`.
///
/// Reversals count as separate events (the old verdict and the new verdict are
/// both labelled examples). A tag edited onto a post later attributes that
/// post's earlier decisions to the tag, matching the current effective-tag view.
pub fn load_stats(conn: &Connection<'_>) -> Result<ApprovalStats> {
    let mut stats = ApprovalStats {
        overall: load_overall(conn)?,
        ..Default::default()
    };

    {
        let mut stmt = conn.prepare(
            "SELECT p.author_id, d.decision, COUNT(*)
             FROM post_review_decisions d
             JOIN posts p ON p.id = d.post_id
             WHERE p.author_id IS NOT NULL
             GROUP BY p.author_id, d.decision",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })?;
        for row in rows {
            let (author_id, raw, count) = row?;
            add_count(
                stats.by_author.entry(author_id).or_default(),
                parse_decision(&raw)?,
                count,
            );
        }
    }

    {
        let mut stmt = conn.prepare(
            "SELECT p.source, d.decision, COUNT(*)
             FROM post_review_decisions d
             JOIN posts p ON p.id = d.post_id
             GROUP BY p.source, d.decision",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })?;
        for row in rows {
            let (source, raw, count) = row?;
            add_count(
                stats.by_source.entry(source).or_default(),
                parse_decision(&raw)?,
                count,
            );
        }
    }

    {
        let mut stmt = conn.prepare(
            "SELECT t.name, d.decision, COUNT(*)
             FROM post_review_decisions d
             JOIN active_post_tags pt ON pt.post_id = d.post_id
             JOIN tags t ON t.id = pt.tag_id
             GROUP BY t.name, d.decision",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })?;
        for row in rows {
            let (tag, raw, count) = row?;
            add_count(
                stats.by_tag.entry(tag).or_default(),
                parse_decision(&raw)?,
                count,
            );
        }
    }

    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{Db, posts, transaction};

    fn seed(db: &Db) {
        db.with(|conn| {
            conn.execute_batch(
                "INSERT INTO authors (id, source, source_id, name, created_at) VALUES
                    (1, 'pixiv', '10', 'Author One', '2024-01-01T00:00:00Z'),
                    (2, 'pixiv', '20', 'Author Two', '2024-01-01T00:00:00Z');
                 INSERT INTO posts (id, source, source_id, author_id, state, imported_at, updated_at) VALUES
                    (1, 'pixiv', 'p1', 1, 'approved', '2024-01-01T00:00:00Z', '2024-01-01T00:00:00Z'),
                    (2, 'pixiv', 'p2', 1, 'rejected', '2024-01-01T00:00:00Z', '2024-01-01T00:00:00Z'),
                    (3, 'twitter', 'p3', 2, 'approved', '2024-01-01T00:00:00Z', '2024-01-01T00:00:00Z'),
                    (4, 'twitter', 'p4', NULL, 'approved', '2024-01-01T00:00:00Z', '2024-01-01T00:00:00Z'),
                    (5, 'pixiv', 'p5', 1, 'new', '2024-01-01T00:00:00Z', '2024-01-01T00:00:00Z');
                 INSERT INTO tags (id, name) VALUES
                    (1, 'portrait'), (2, 'common'), (3, 'removed'), (4, 'artist-tag'), (5, 'manual-tag');
                 INSERT INTO post_tags (post_id, tag_id, origin) VALUES
                    (1, 1, 'source'), (1, 2, 'source'), (1, 5, 'manual'),
                    (2, 1, 'source'), (2, 3, 'source'),
                    (3, 1, 'manual'), (3, 2, 'source');
                 INSERT INTO post_tag_removals (post_id, tag_id) VALUES (2, 3);
                 INSERT INTO artist_tags (author_id, tag_id) VALUES (2, 4);",
            )?;
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn empty_log_has_zero_counts_and_no_events() {
        let db = Db::open_in_memory().unwrap();
        db.with(|conn| {
            assert_eq!(load_stats(conn)?, ApprovalStats::default());
            assert_eq!(summary(conn, 10)?.overall, DecisionCounts::default());
            assert!(summary(conn, 10)?.recent.is_empty());
            assert!(recent(conn, 10)?.is_empty());
            assert!(for_post(conn, 1)?.is_empty());
            assert_eq!(latest(conn, 1)?, None);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn decisions_dedupe_unchanged_verdicts_and_log_reversals() {
        let db = Db::open_in_memory().unwrap();
        seed(&db);
        db.with(|conn| {
            assert!(!unchanged(conn, 1, ReviewDecision::Approved)?);
            assert!(record_decision(
                conn,
                1,
                ReviewDecision::Approved,
                Some(" web:alice "),
                "manual"
            )?);
            assert!(unchanged(conn, 1, ReviewDecision::Approved)?);
            assert!(!record_decision(
                conn,
                1,
                ReviewDecision::Approved,
                Some("web:bob"),
                "manual"
            )?);
            assert!(record_decision(
                conn,
                1,
                ReviewDecision::Rejected,
                Some("telegram:42"),
                "manual"
            )?);
            assert!(!unchanged(conn, 1, ReviewDecision::Approved)?);
            assert!(unchanged(conn, 1, ReviewDecision::Rejected)?);
            assert!(!record_decision(
                conn,
                1,
                ReviewDecision::Rejected,
                None,
                "manual"
            )?);

            let events = for_post(conn, 1)?;
            assert_eq!(events.len(), 2);
            assert_eq!(events[0].decision, ReviewDecision::Approved);
            assert_eq!(events[0].actor.as_deref(), Some("web:alice"));
            assert_eq!(events[0].origin, ORIGIN_MANUAL);
            assert_eq!(events[1].decision, ReviewDecision::Rejected);
            assert_eq!(events[1].actor.as_deref(), Some("telegram:42"));
            assert_eq!(events[1].post_id, 1);
            assert!(events[0].id < events[1].id);
            assert_eq!(events[0].decision.post_state(), PostState::Approved);
            assert_eq!(ReviewDecision::from_state(PostState::Archived), None);
            assert_eq!(
                ReviewDecision::from_state(PostState::Rejected),
                Some(ReviewDecision::Rejected)
            );

            // Blank actor and origin are normalised.
            assert!(record_decision(
                conn,
                2,
                ReviewDecision::Rejected,
                Some("  "),
                "  "
            )?);
            let stored = latest(conn, 2)?.unwrap();
            assert_eq!(stored.actor, None);
            assert_eq!(stored.origin, ORIGIN_MANUAL);

            // An explicit non-manual origin is preserved.
            assert!(record_decision(
                conn,
                3,
                ReviewDecision::Approved,
                None,
                "import"
            )?);
            assert_eq!(latest(conn, 3)?.unwrap().origin, "import");
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn transition_helper_ignores_no_ops_and_non_verdict_states() {
        let db = Db::open_in_memory().unwrap();
        seed(&db);
        db.with(|conn| {
            assert!(!record_transition(
                conn,
                5,
                PostState::New,
                PostState::New,
                Some("cli"),
                ORIGIN_MANUAL
            )?);
            assert!(!record_transition(
                conn,
                5,
                PostState::New,
                PostState::Archived,
                Some("cli"),
                ORIGIN_MANUAL
            )?);
            assert!(record_transition(
                conn,
                5,
                PostState::New,
                PostState::Approved,
                Some("cli"),
                ORIGIN_MANUAL
            )?);
            assert!(!record_transition(
                conn,
                5,
                PostState::Approved,
                PostState::Approved,
                Some("cli"),
                ORIGIN_MANUAL
            )?);
            assert!(record_transition(
                conn,
                5,
                PostState::Approved,
                PostState::Rejected,
                Some("cli"),
                ORIGIN_MANUAL
            )?);
            assert!(!record_transition(
                conn,
                5,
                PostState::Rejected,
                PostState::Rejected,
                Some("cli"),
                ORIGIN_MANUAL
            )?);
            assert!(!record_transition(
                conn,
                5,
                PostState::Rejected,
                PostState::Archived,
                Some("cli"),
                ORIGIN_MANUAL
            )?);
            let events = for_post(conn, 5)?;
            assert_eq!(
                events
                    .iter()
                    .map(|event| event.decision)
                    .collect::<Vec<_>>(),
                [ReviewDecision::Approved, ReviewDecision::Rejected]
            );
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn recent_and_summary_return_newest_events_in_order() {
        let db = Db::open_in_memory().unwrap();
        seed(&db);
        db.with(|conn| {
            record_decision(
                conn,
                1,
                ReviewDecision::Approved,
                Some("cli"),
                ORIGIN_MANUAL,
            )?;
            record_decision(
                conn,
                2,
                ReviewDecision::Rejected,
                Some("cli"),
                ORIGIN_MANUAL,
            )?;
            record_decision(
                conn,
                3,
                ReviewDecision::Approved,
                Some("web:a"),
                ORIGIN_MANUAL,
            )?;

            let newest = recent(conn, 2)?;
            assert_eq!(newest.len(), 2);
            assert_eq!(newest[0].post_id, 3);
            assert_eq!(newest[1].post_id, 2);
            assert!(newest[0].id > newest[1].id);
            assert!(recent(conn, 0)?.is_empty());
            assert!(recent(conn, -5)?.is_empty());

            let summary = summary(conn, 2)?;
            assert_eq!(summary.overall, DecisionCounts::new(2, 1));
            assert_eq!(summary.recent.len(), 2);
            assert_eq!(summary.recent[0].post_id, 3);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn load_stats_groups_by_author_source_and_effective_tags() {
        let db = Db::open_in_memory().unwrap();
        seed(&db);
        db.with(|conn| {
            record_decision(
                conn,
                1,
                ReviewDecision::Approved,
                Some("cli"),
                ORIGIN_MANUAL,
            )?;
            record_decision(
                conn,
                2,
                ReviewDecision::Rejected,
                Some("cli"),
                ORIGIN_MANUAL,
            )?;
            record_decision(
                conn,
                3,
                ReviewDecision::Approved,
                Some("web:a"),
                ORIGIN_MANUAL,
            )?;
            record_decision(conn, 4, ReviewDecision::Approved, None, ORIGIN_MANUAL)?;
            record_decision(
                conn,
                1,
                ReviewDecision::Rejected,
                Some("cli"),
                ORIGIN_MANUAL,
            )?;

            let stats = load_stats(conn)?;
            assert_eq!(stats.overall, DecisionCounts::new(3, 2));
            assert_eq!(stats.sample_size(), 5);

            assert_eq!(stats.by_author.get(&1), Some(&DecisionCounts::new(1, 2)));
            assert_eq!(stats.by_author.get(&2), Some(&DecisionCounts::new(1, 0)));
            assert_eq!(stats.by_author.len(), 2);

            assert_eq!(
                stats.by_source.get("pixiv"),
                Some(&DecisionCounts::new(1, 2))
            );
            assert_eq!(
                stats.by_source.get("twitter"),
                Some(&DecisionCounts::new(2, 0))
            );
            assert_eq!(stats.by_source.len(), 2);

            // Effective tags: source + manual + inherited artist tags count,
            // removed source tags do not, and duplicate origins count once.
            assert_eq!(
                stats.by_tag.get("portrait"),
                Some(&DecisionCounts::new(2, 2))
            );
            assert_eq!(stats.by_tag.get("common"), Some(&DecisionCounts::new(2, 1)));
            assert_eq!(
                stats.by_tag.get("manual-tag"),
                Some(&DecisionCounts::new(1, 1))
            );
            assert_eq!(
                stats.by_tag.get("artist-tag"),
                Some(&DecisionCounts::new(1, 0))
            );
            assert!(!stats.by_tag.contains_key("removed"));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn decision_and_state_change_roll_back_together() {
        let db = Db::open_in_memory().unwrap();
        seed(&db);
        let result: Result<()> = db.with(|conn| {
            transaction(conn, |conn| {
                posts::set_state(conn, 5, PostState::Approved)?;
                record_transition(
                    conn,
                    5,
                    PostState::New,
                    PostState::Approved,
                    Some("cli"),
                    ORIGIN_MANUAL,
                )?;
                Err(Error::invalid("abort the batch"))
            })
        });
        assert!(result.is_err());
        db.with(|conn| {
            assert_eq!(posts::get(conn, 5)?.state, PostState::New);
            assert!(for_post(conn, 5)?.is_empty());
            assert_eq!(load_stats(conn)?.sample_size(), 0);
            Ok(())
        })
        .unwrap();
    }
}
