//! Persistence and scoring for the learned approval model.
//!
//! The pure training logic lives in [`crate::approval_model`]. This module
//! loads the latest explicit verdicts (`manual` and `backfill`, newest by
//! timestamp then id per post) with their metadata, appends every retrain
//! attempt to `approval_models`, marks at most one promoted model active, and
//! exposes the read-only scoring and status APIs used by the web layer.
//!
//! `score_posts` never writes post state or review history. It returns learned
//! estimates only while a promoted validated model with the expected feature
//! schema and finite weights is active; otherwise it falls back to the exact
//! heuristic calculation in [`crate::approval`] (cold start below 10 decisions
//! still yields no estimate).

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::approval::{self, ApprovalEstimate, ApprovalSource, PostSignals};
use crate::approval_model::{
    self, ApprovalMetadata, ApprovalModel, AttemptDecision, AttemptReport, FEATURE_COUNT,
    FEATURE_VERSION, FallbackReason, LabeledPost, MIN_CLASS_POSTS, MIN_TRAINING_POSTS,
    ModelMetrics, VALIDATION_FRACTION_PERCENT,
};
use crate::db::review_decisions::{self, ReviewDecision};
use crate::db::sql::{Connection, OptionalExtension, Row, params};
use crate::db::{fmt_ts, get_ts_required, parse_ts, posts};
use crate::error::{Error, Result};

const ATTEMPT_COLUMNS: &str = "id, version, active, status, decision, fallback_reason, \
     trained_at, feature_version, fingerprint, weights, \
     labeled_approved, labeled_rejected, training_approved, training_rejected, \
     validation_approved, validation_rejected, \
     model_log_loss, model_auc, model_brier, \
     heuristic_log_loss, heuristic_auc, heuristic_brier";

/// The currently promoted, validated model shown as `active_model` in status.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActiveModel {
    pub version: String,
    pub trained_at: DateTime<Utc>,
    pub training_approved: u64,
    pub training_rejected: u64,
    pub validation_approved: u64,
    pub validation_rejected: u64,
    pub model_metrics: ModelMetrics,
    pub heuristic_metrics: ModelMetrics,
}

impl ActiveModel {
    /// Total deduplicated labeled examples used for training and validation.
    pub fn labeled_total(&self) -> u64 {
        self.training_approved
            .saturating_add(self.training_rejected)
            .saturating_add(self.validation_approved)
            .saturating_add(self.validation_rejected)
    }
}

/// One persisted retrain attempt, shown as `latest_attempt` in status.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttemptRecord {
    pub id: i64,
    pub version: String,
    pub attempted_at: DateTime<Utc>,
    /// `promoted`, `fallback`, or `insufficient_history`.
    pub status: String,
    /// `promoted`, `rejected`, or `insufficient_history`.
    pub decision: String,
    pub fallback_reason: Option<String>,
    pub labeled_approved: u64,
    pub labeled_rejected: u64,
    pub training_approved: u64,
    pub training_rejected: u64,
    pub validation_approved: u64,
    pub validation_rejected: u64,
    pub model_metrics: Option<ModelMetrics>,
    pub heuristic_metrics: Option<ModelMetrics>,
}

/// Serializable model status for `GET /api/v1/approval/model`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelStatus {
    pub active_source: ApprovalSource,
    pub active_model: Option<ActiveModel>,
    pub latest_attempt: Option<AttemptRecord>,
    pub current_labeled_approved: u64,
    pub current_labeled_rejected: u64,
    pub minimum_labeled_posts: u64,
    pub minimum_class_posts: u64,
    pub validation_fraction_percent: u64,
    pub training_ready: bool,
    /// Null when ready, otherwise `not_enough_labeled_posts`,
    /// `not_enough_approved_examples`, or `not_enough_rejected_examples`.
    pub ready_reason: Option<String>,
}

/// Machine-readable result of one retrain call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RetrainDecision {
    Promoted,
    Rejected,
    InsufficientHistory,
    Unchanged,
}

impl RetrainDecision {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Promoted => "promoted",
            Self::Rejected => "rejected",
            Self::InsufficientHistory => "insufficient_history",
            Self::Unchanged => "unchanged",
        }
    }
}

/// Result of [`retrain`], including active state and a human-readable message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RetrainOutcome {
    /// True only when this call promoted a new learned model.
    pub changed: bool,
    pub decision: RetrainDecision,
    pub fallback_reason: Option<String>,
    pub message: String,
    /// Active promoted model after the attempt (`None` when only heuristic is
    /// available; a previously promoted model survives a rejected candidate).
    pub model: Option<ActiveModel>,
    pub status: ModelStatus,
}

struct StoredModel {
    model: ApprovalModel,
    active: ActiveModel,
}

impl StoredModel {
    fn sample_size(&self) -> u64 {
        self.active.labeled_total()
    }
}

struct StoredAttempt {
    record: AttemptRecord,
    feature_version: String,
    fingerprint: String,
}

fn count_u64(row: &Row, column: &str) -> Result<u64> {
    let value: i64 = row.get(column)?;
    Ok(u64::try_from(value).unwrap_or(0))
}

fn optional_metrics(row: &Row, prefix: &str) -> Result<Option<ModelMetrics>> {
    let log_loss: Option<f64> = row.get(format!("{prefix}_log_loss"))?;
    let auc: Option<f64> = row.get(format!("{prefix}_auc"))?;
    let brier: Option<f64> = row.get(format!("{prefix}_brier"))?;
    Ok(match (log_loss, auc, brier) {
        (Some(log_loss), Some(auc), Some(brier)) => Some(ModelMetrics {
            log_loss,
            auc,
            brier,
        }),
        _ => None,
    })
}

fn attempt_from_row(row: &Row) -> Result<StoredAttempt> {
    let record = AttemptRecord {
        id: row.get("id")?,
        version: row.get("version")?,
        attempted_at: get_ts_required(row, "trained_at")?,
        status: row.get("status")?,
        decision: row.get("decision")?,
        fallback_reason: row.get("fallback_reason")?,
        labeled_approved: count_u64(row, "labeled_approved")?,
        labeled_rejected: count_u64(row, "labeled_rejected")?,
        training_approved: count_u64(row, "training_approved")?,
        training_rejected: count_u64(row, "training_rejected")?,
        validation_approved: count_u64(row, "validation_approved")?,
        validation_rejected: count_u64(row, "validation_rejected")?,
        model_metrics: optional_metrics(row, "model")?,
        heuristic_metrics: optional_metrics(row, "heuristic")?,
    };
    Ok(StoredAttempt {
        record,
        feature_version: row.get("feature_version")?,
        fingerprint: row.get("fingerprint")?,
    })
}

fn model_from_row(row: &Row) -> Result<Option<StoredModel>> {
    let feature_version: String = row.get("feature_version")?;
    let status: String = row.get("status")?;
    if feature_version != FEATURE_VERSION || status != "promoted" {
        return Ok(None);
    }
    let raw_weights: String = row.get("weights")?;
    let Ok(weights) = serde_json::from_str::<Vec<f64>>(&raw_weights) else {
        return Ok(None);
    };
    if weights.len() != FEATURE_COUNT || !weights.iter().all(|weight| weight.is_finite()) {
        return Ok(None);
    }
    let Some(model_metrics) = optional_metrics(row, "model")? else {
        return Ok(None);
    };
    let Some(heuristic_metrics) = optional_metrics(row, "heuristic")? else {
        return Ok(None);
    };
    if !model_metrics.is_valid() || !heuristic_metrics.is_valid() {
        return Ok(None);
    }
    let version: String = row.get("version")?;
    if version.is_empty() {
        return Ok(None);
    }
    let active = ActiveModel {
        version: version.clone(),
        trained_at: get_ts_required(row, "trained_at")?,
        training_approved: count_u64(row, "training_approved")?,
        training_rejected: count_u64(row, "training_rejected")?,
        validation_approved: count_u64(row, "validation_approved")?,
        validation_rejected: count_u64(row, "validation_rejected")?,
        model_metrics,
        heuristic_metrics,
    };
    Ok(Some(StoredModel {
        model: ApprovalModel::new(version, weights),
        active,
    }))
}

fn load_active_model(conn: &Connection<'_>) -> Result<Option<StoredModel>> {
    let stored = conn
        .query_row(
            &format!(
                "SELECT {ATTEMPT_COLUMNS} FROM approval_models
                 WHERE active = 1 ORDER BY id DESC LIMIT 1"
            ),
            [],
            model_from_row,
        )
        .optional()?;
    Ok(stored.flatten())
}

fn load_latest_attempt(conn: &Connection<'_>) -> Result<Option<StoredAttempt>> {
    conn.query_row(
        &format!("SELECT {ATTEMPT_COLUMNS} FROM approval_models ORDER BY id DESC LIMIT 1"),
        [],
        attempt_from_row,
    )
    .optional()
}

const LATEST_EXPLICIT_SQL: &str = "SELECT d.id, d.post_id, d.decision, d.created_at
     FROM post_review_decisions d
     WHERE d.origin IN ('manual', 'backfill')
       AND d.id = (
           SELECT d2.id FROM post_review_decisions d2
           WHERE d2.post_id = d.post_id AND d2.origin IN ('manual', 'backfill')
           ORDER BY d2.created_at DESC, d2.id DESC LIMIT 1
       )";

/// Count the current latest explicit verdicts per post (`manual`/`backfill`).
fn load_labeled_counts(conn: &Connection<'_>) -> Result<(u64, u64)> {
    let mut approved = 0u64;
    let mut rejected = 0u64;
    let mut stmt = conn.prepare(
        "SELECT d.decision, COUNT(*) FROM post_review_decisions d
         WHERE d.origin IN ('manual', 'backfill')
           AND d.id = (
               SELECT d2.id FROM post_review_decisions d2
               WHERE d2.post_id = d.post_id AND d2.origin IN ('manual', 'backfill')
               ORDER BY d2.created_at DESC, d2.id DESC LIMIT 1
           )
         GROUP BY d.decision",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
    })?;
    for row in rows {
        let (raw, count) = row?;
        let count = u64::try_from(count).unwrap_or(0);
        match ReviewDecision::parse(&raw) {
            Some(ReviewDecision::Approved) => {
                approved = approved.saturating_add(count);
            }
            Some(ReviewDecision::Rejected) => {
                rejected = rejected.saturating_add(count);
            }
            None => return Err(Error::DbType(format!("unknown review decision: {raw}"))),
        }
    }
    Ok((approved, rejected))
}

/// Load deduplicated latest explicit verdicts with post metadata, oldest first.
fn load_labeled_posts(conn: &Connection<'_>) -> Result<Vec<LabeledPost>> {
    let rows = {
        let mut stmt = conn.prepare(&format!(
            "{LATEST_EXPLICIT_SQL} ORDER BY d.created_at ASC, d.id ASC"
        ))?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?;
        rows.collect::<Result<Vec<_>>>()?
    };
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let post_ids: Vec<i64> = rows.iter().map(|(_, post_id, _, _)| *post_id).collect();
    let loaded = posts::get_many(conn, &post_ids)?;
    let mut examples = Vec::with_capacity(rows.len());
    for (decision_id, post_id, raw_decision, raw_created_at) in rows {
        let decision = ReviewDecision::parse(&raw_decision)
            .ok_or_else(|| Error::DbType(format!("unknown review decision: {raw_decision}")))?;
        let decided_at = parse_ts(&raw_created_at).ok_or_else(|| {
            Error::DbType(format!("bad timestamp in created_at: {raw_created_at}"))
        })?;
        let post = loaded
            .get(&post_id)
            .ok_or_else(|| Error::NotFound(format!("post {post_id}")))?;
        examples.push(LabeledPost {
            post_id,
            decision_id,
            decided_at,
            approved: decision == ReviewDecision::Approved,
            metadata: ApprovalMetadata::from_post(post),
        });
    }
    Ok(examples)
}

fn ready_reason(approved: u64, rejected: u64) -> Option<String> {
    let labeled = approved.saturating_add(rejected);
    if labeled < MIN_TRAINING_POSTS {
        Some(FallbackReason::NotEnoughLabeledPosts.as_str().to_string())
    } else if approved < MIN_CLASS_POSTS {
        Some(
            FallbackReason::NotEnoughApprovedExamples
                .as_str()
                .to_string(),
        )
    } else if rejected < MIN_CLASS_POSTS {
        Some(
            FallbackReason::NotEnoughRejectedExamples
                .as_str()
                .to_string(),
        )
    } else {
        None
    }
}

fn build_status(
    active: Option<StoredModel>,
    latest: Option<StoredAttempt>,
    approved: u64,
    rejected: u64,
) -> ModelStatus {
    let reason = ready_reason(approved, rejected);
    ModelStatus {
        active_source: if active.is_some() {
            ApprovalSource::Learned
        } else {
            ApprovalSource::Heuristic
        },
        active_model: active.map(|stored| stored.active),
        latest_attempt: latest.map(|stored| stored.record),
        current_labeled_approved: approved,
        current_labeled_rejected: rejected,
        minimum_labeled_posts: MIN_TRAINING_POSTS,
        minimum_class_posts: MIN_CLASS_POSTS,
        validation_fraction_percent: VALIDATION_FRACTION_PERCENT,
        training_ready: reason.is_none(),
        ready_reason: reason,
    }
}

/// Model and labeled-data status for the admin approval-model panel.
///
/// Counts include only the latest explicit verdict per post from the `manual`
/// and `backfill` origins. `training_ready` reflects the overall labeled-post
/// and per-class minimums; a chronological split can still reject an attempt
/// if either split lacks a class.
pub fn model_status(conn: &Connection<'_>) -> Result<ModelStatus> {
    let active = load_active_model(conn)?;
    let latest = load_latest_attempt(conn)?;
    let (approved, rejected) = load_labeled_counts(conn)?;
    Ok(build_status(active, latest, approved, rejected))
}

fn estimate_for_post(
    active: Option<&StoredModel>,
    labeled: &[LabeledPost],
    heuristic_stats: &approval::ApprovalStats,
    post: &crate::model::Post,
) -> Option<ApprovalEstimate> {
    if let Some(stored) = active {
        let metadata = ApprovalMetadata::from_post(post);
        // Learned features use deduplicated latest explicit verdicts and
        // exclude the scored post's own verdict, matching training semantics.
        let history = approval_model::FeatureHistory::from_labeled_posts(labeled, Some(post.id));
        let features = history.features(&metadata);
        if let Some(probability) = stored.model.probability(&features) {
            return Some(ApprovalEstimate::learned(
                probability,
                stored.sample_size(),
                stored.model.version.clone(),
            ));
        }
    }
    let ai_generated = post.tags.iter().any(|tag| tag == "ai_generated");
    let signals = PostSignals::from_post(post).with_ai_generated(Some(ai_generated));
    // Heuristic fallback stays on the raw decision-log statistics exactly as
    // before (including reversals and the post's own verdict).
    let likelihood = approval::score(heuristic_stats, &signals)?;
    let components = approval::heuristic_components(heuristic_stats, &signals);
    Some(ApprovalEstimate::heuristic(
        likelihood,
        components.probability,
    ))
}

/// Score a batch of posts without changing any stored state.
///
/// The returned map contains one [`ApprovalEstimate`] per existing post when an
/// estimate is available. A promoted validated model supplies learned
/// estimates (with the model version and training-plus-validation sample size)
/// whose evidence comes from deduplicated latest explicit verdicts excluding
/// each target post's own verdict; otherwise the heuristic supplies the exact
/// existing estimate from raw decision-log statistics (including returning no
/// entry during the <10-decision cold start). Missing ids are simply omitted.
pub fn score_posts(
    conn: &Connection<'_>,
    post_ids: &[i64],
) -> Result<HashMap<i64, ApprovalEstimate>> {
    if post_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let mut unique = post_ids.to_vec();
    unique.sort_unstable();
    unique.dedup();
    let loaded = posts::get_many(conn, &unique)?;
    let active = load_active_model(conn)?;
    let labeled = if active.is_some() {
        load_labeled_posts(conn)?
    } else {
        Vec::new()
    };
    let heuristic_stats = review_decisions::load_stats(conn)?;
    let mut estimates = HashMap::with_capacity(loaded.len());
    for (id, post) in &loaded {
        if let Some(estimate) = estimate_for_post(active.as_ref(), &labeled, &heuristic_stats, post)
        {
            estimates.insert(*id, estimate);
        }
    }
    Ok(estimates)
}

/// Convenience wrapper around [`score_posts`] for one post.
pub fn score_post(conn: &Connection<'_>, post_id: i64) -> Result<Option<ApprovalEstimate>> {
    Ok(score_posts(conn, &[post_id])?.remove(&post_id))
}

fn persisted_status(report: &AttemptReport) -> &'static str {
    match report.decision {
        AttemptDecision::Promoted => "promoted",
        AttemptDecision::Rejected => "fallback",
        AttemptDecision::InsufficientHistory => match report.fallback_reason {
            Some(reason) if !reason.is_minimum_history() => "fallback",
            _ => "insufficient_history",
        },
    }
}

fn metric_fields(metrics: Option<ModelMetrics>) -> (Option<f64>, Option<f64>, Option<f64>) {
    match metrics {
        Some(metrics) => (
            Some(metrics.log_loss),
            Some(metrics.auc),
            Some(metrics.brier),
        ),
        None => (None, None, None),
    }
}

fn keeping_label(status: &ModelStatus) -> String {
    match &status.active_model {
        Some(model) => format!("keeping active model {}", model.version),
        None => "using heuristic fallback".to_string(),
    }
}

fn retrain_message(report: &AttemptReport, status: &ModelStatus) -> String {
    match report.decision {
        AttemptDecision::Promoted => match (&report.model_metrics, &report.heuristic_metrics) {
            (Some(model), Some(heuristic)) => format!(
                "Promoted approval model {}: validation log loss {:.4} vs heuristic {:.4}, AUC {:.3} vs {:.3}.",
                report.version, model.log_loss, heuristic.log_loss, model.auc, heuristic.auc
            ),
            _ => format!("Promoted approval model {}.", report.version),
        },
        AttemptDecision::Rejected => {
            let reason = report
                .fallback_reason
                .map(FallbackReason::as_str)
                .unwrap_or("rejected");
            match (&report.model_metrics, &report.heuristic_metrics) {
                (Some(model), Some(heuristic)) => format!(
                    "Candidate approval model rejected ({}): validation log loss {:.4} vs heuristic {:.4}, AUC {:.3} vs {:.3}; {}.",
                    reason,
                    model.log_loss,
                    heuristic.log_loss,
                    model.auc,
                    heuristic.auc,
                    keeping_label(status)
                ),
                _ => format!(
                    "Approval model attempt failed ({}); {}.",
                    reason,
                    keeping_label(status)
                ),
            }
        }
        AttemptDecision::InsufficientHistory => {
            let reason = report
                .fallback_reason
                .unwrap_or(FallbackReason::NotEnoughLabeledPosts);
            let counts = report.counts;
            match reason {
                FallbackReason::NotEnoughLabeledPosts => format!(
                    "Not enough labeled posts: need at least {} with at least {} approved and {} rejected (currently {} labeled: {} approved, {} rejected).",
                    MIN_TRAINING_POSTS,
                    MIN_CLASS_POSTS,
                    MIN_CLASS_POSTS,
                    counts.labeled_total(),
                    counts.labeled_approved,
                    counts.labeled_rejected
                ),
                FallbackReason::NotEnoughApprovedExamples => format!(
                    "Not enough approved examples: need at least {} approved (currently {} approved, {} rejected).",
                    MIN_CLASS_POSTS, counts.labeled_approved, counts.labeled_rejected
                ),
                FallbackReason::NotEnoughRejectedExamples => format!(
                    "Not enough rejected examples: need at least {} rejected (currently {} approved, {} rejected).",
                    MIN_CLASS_POSTS, counts.labeled_approved, counts.labeled_rejected
                ),
                other => format!(
                    "Cannot train a validated approval model ({}); {}.",
                    other.as_str(),
                    keeping_label(status)
                ),
            }
        }
    }
}

fn retrain_in_tx(conn: &Connection<'_>, now: DateTime<Utc>) -> Result<RetrainOutcome> {
    let examples = load_labeled_posts(conn)?;
    let report = approval_model::train_and_evaluate(&examples);
    let latest = load_latest_attempt(conn)?;
    let active_model = load_active_model(conn)?;

    if let Some(previous) = &latest {
        let known_decision = matches!(
            previous.record.decision.as_str(),
            "promoted" | "rejected" | "insufficient_history"
        );
        // A promoted latest attempt needs a usable active model; otherwise the
        // retrain must run again and re-promote to repair the inconsistency.
        let active_consistent = previous.record.decision != "promoted" || active_model.is_some();
        if known_decision
            && active_consistent
            && previous.feature_version == FEATURE_VERSION
            && previous.fingerprint == report.fingerprint
        {
            let status = model_status(conn)?;
            let message = match &status.latest_attempt {
                Some(attempt) => format!(
                    "Approval model unchanged: the current labeled data already matches the latest evaluated attempt (version {}).",
                    attempt.version
                ),
                None => "Approval model unchanged: the current labeled data was already evaluated."
                    .to_string(),
            };
            return Ok(RetrainOutcome {
                changed: false,
                decision: RetrainDecision::Unchanged,
                fallback_reason: status
                    .latest_attempt
                    .as_ref()
                    .and_then(|attempt| attempt.fallback_reason.clone()),
                message,
                model: status.active_model.clone(),
                status,
            });
        }
    }

    let weights = serde_json::to_string(&report.weights)?;
    let (model_log_loss, model_auc, model_brier) = metric_fields(report.model_metrics);
    let (heuristic_log_loss, heuristic_auc, heuristic_brier) =
        metric_fields(report.heuristic_metrics);
    let promoted = report.decision == AttemptDecision::Promoted;
    if promoted {
        conn.execute(
            "UPDATE approval_models SET active = 0 WHERE active <> 0",
            [],
        )?;
    }
    let reason = report.fallback_reason.map(FallbackReason::as_str);
    conn.insert_returning_id(
        "INSERT INTO approval_models (
             version, active, status, decision, fallback_reason, trained_at,
             feature_version, fingerprint, weights,
             labeled_approved, labeled_rejected,
             training_approved, training_rejected,
             validation_approved, validation_rejected,
             model_log_loss, model_auc, model_brier,
             heuristic_log_loss, heuristic_auc, heuristic_brier
         ) VALUES (
             ?1, ?2, ?3, ?4, ?5, ?6,
             ?7, ?8, ?9,
             ?10, ?11,
             ?12, ?13,
             ?14, ?15,
             ?16, ?17, ?18,
             ?19, ?20, ?21
         ) RETURNING id",
        params![
            report.version,
            i64::from(promoted),
            persisted_status(&report),
            report.decision.as_str(),
            reason,
            fmt_ts(now),
            FEATURE_VERSION,
            report.fingerprint,
            weights,
            report.counts.labeled_approved,
            report.counts.labeled_rejected,
            report.counts.training_approved,
            report.counts.training_rejected,
            report.counts.validation_approved,
            report.counts.validation_rejected,
            model_log_loss,
            model_auc,
            model_brier,
            heuristic_log_loss,
            heuristic_auc,
            heuristic_brier,
        ],
    )?;

    let status = model_status(conn)?;
    let decision = match report.decision {
        AttemptDecision::Promoted => RetrainDecision::Promoted,
        AttemptDecision::Rejected => RetrainDecision::Rejected,
        AttemptDecision::InsufficientHistory => RetrainDecision::InsufficientHistory,
    };
    let message = retrain_message(&report, &status);
    Ok(RetrainOutcome {
        changed: decision == RetrainDecision::Promoted,
        decision,
        fallback_reason: report
            .fallback_reason
            .map(|reason| reason.as_str().to_string()),
        message,
        model: status.active_model.clone(),
        status,
    })
}

/// Retrain and validate a candidate model using the current time as its
/// attempt timestamp.
///
/// The call manages its own transaction. It is synchronous and local; the web
/// layer should invoke it inside `Db::call`. Every non-unchanged call appends
/// an attempt row; a promoted candidate replaces the active learned model,
/// while a rejected candidate or fallback preserves any previously promoted
/// model (or heuristic fallback when none exists).
pub fn retrain(conn: &Connection<'_>) -> Result<RetrainOutcome> {
    retrain_at(conn, Utc::now())
}

/// Deterministic-timestamp variant of [`retrain`] for tests.
pub fn retrain_at(conn: &Connection<'_>, now: DateTime<Utc>) -> Result<RetrainOutcome> {
    let tx = conn.transaction()?;
    let outcome = retrain_in_tx(&tx, now)?;
    tx.commit()?;
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    use chrono::{Duration, TimeZone};

    use crate::approval::ApprovalLabel;
    use crate::db::Db;

    fn at(minute: i64) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).single().unwrap() + Duration::minutes(minute)
    }

    fn seed_base(conn: &Connection<'_>) -> Result<()> {
        conn.execute_batch(
            "INSERT INTO authors (id, source, source_id, name, created_at)
                 VALUES (1, 'pixiv', 'author-1', 'Author', '2026-01-01T00:00:00Z');
             INSERT INTO tags (id, name, display) VALUES (1, 'common', NULL);",
        )?;
        Ok(())
    }

    fn add_post(conn: &Connection<'_>, id: i64, media_count: usize) -> Result<()> {
        conn.execute(
            "INSERT INTO posts
                 (id, source, source_id, author_id, title, description, rating, state,
                  imported_at, updated_at)
             VALUES (?1, 'pixiv', ?2, 1, 'title', NULL, 'sfw', 'new',
                     '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
            params![id, format!("post-{id}")],
        )?;
        conn.execute(
            "INSERT INTO post_tags (post_id, tag_id, origin) VALUES (?1, 1, 'source')",
            [id],
        )?;
        for ordinal in 0..media_count {
            let hash = format!("blob-{id}-{ordinal}");
            conn.execute(
                "INSERT INTO blobs (hash, ext, bytes, created_at)
                 VALUES (?1, 'png', 1000, '2026-01-01T00:00:00Z')",
                params![hash],
            )?;
            conn.execute(
                "INSERT INTO media
                     (post_id, ordinal, blob_hash, mime, width, height, is_video)
                 VALUES (?1, ?2, ?3, 'image/png', 2048, 1024, 0)",
                params![id, ordinal as i64, hash],
            )?;
        }
        Ok(())
    }

    fn add_decision(
        conn: &Connection<'_>,
        post_id: i64,
        approved: bool,
        origin: &str,
        created_at: &str,
    ) -> Result<()> {
        conn.execute(
            "INSERT INTO post_review_decisions (post_id, decision, actor, origin, created_at)
             VALUES (?1, ?2, NULL, ?3, ?4)",
            params![
                post_id,
                if approved { "approved" } else { "rejected" },
                origin,
                created_at
            ],
        )?;
        Ok(())
    }

    fn signal_label(index: usize) -> bool {
        (index * 37 + 11) % 101 < 50
    }

    fn signal_media_count(index: usize, approved: bool, inverted_from: Option<usize>) -> usize {
        let inverted = inverted_from.is_some_and(|threshold| index >= threshold);
        match (approved, inverted) {
            (true, false) | (false, true) => 4,
            (false, false) | (true, true) => 1,
        }
    }

    /// Add posts and one latest explicit verdict each, with media count
    /// correlated with approval (or inverted at/after `inverted_from`).
    fn seed_signal_posts(
        conn: &Connection<'_>,
        first_id: i64,
        first_index: usize,
        count: usize,
        inverted_from: Option<usize>,
    ) -> Result<()> {
        for offset in 0..count {
            let index = first_index + offset;
            let id = first_id + offset as i64;
            let approved = signal_label(index);
            let media = signal_media_count(index, approved, inverted_from);
            add_post(conn, id, media)?;
            let origin = if index.is_multiple_of(2) {
                "manual"
            } else {
                "backfill"
            };
            add_decision(conn, id, approved, origin, &fmt_ts(at(index as i64)))?;
        }
        Ok(())
    }

    fn seed_signal_dataset(conn: &Connection<'_>, count: usize) -> Result<()> {
        seed_base(conn)?;
        seed_signal_posts(conn, 1, 0, count, None)
    }

    fn state_snapshot(conn: &Connection<'_>, ids: &[i64]) -> Result<Vec<(i64, String, String)>> {
        let mut rows = Vec::new();
        for id in ids {
            rows.push((
                *id,
                conn.query_row("SELECT state FROM posts WHERE id = ?1", [id], |row| {
                    row.get::<_, String>(0)
                })?,
                conn.query_row("SELECT updated_at FROM posts WHERE id = ?1", [id], |row| {
                    row.get::<_, String>(0)
                })?,
            ));
        }
        Ok(rows)
    }

    fn decision_count(conn: &Connection<'_>) -> Result<i64> {
        conn.query_row("SELECT COUNT(*) FROM post_review_decisions", [], |row| {
            row.get(0)
        })
    }

    fn expected_learned_probability(conn: &Connection<'_>, target_id: i64) -> Result<f64> {
        let examples = load_labeled_posts(conn)?;
        let history =
            approval_model::FeatureHistory::from_labeled_posts(&examples, Some(target_id));
        let model = load_active_model(conn)?.unwrap();
        let post = posts::get(conn, target_id)?;
        let features = history.features(&ApprovalMetadata::from_post(&post));
        Ok(model.model.probability(&features).unwrap())
    }

    #[test]
    fn cold_start_status_and_heuristic_fallback_are_read_only() -> Result<()> {
        let db = Db::open_in_memory().unwrap();
        db.with(|conn| -> Result<()> {
            let status = model_status(conn)?;
            assert_eq!(status.active_source, ApprovalSource::Heuristic);
            assert!(status.active_model.is_none());
            assert!(status.latest_attempt.is_none());
            assert_eq!(status.current_labeled_approved, 0);
            assert_eq!(status.current_labeled_rejected, 0);
            assert_eq!(status.minimum_labeled_posts, 60);
            assert_eq!(status.minimum_class_posts, 10);
            assert_eq!(status.validation_fraction_percent, 20);
            assert!(!status.training_ready);
            assert_eq!(
                status.ready_reason.as_deref(),
                Some("not_enough_labeled_posts")
            );
            assert!(score_posts(conn, &[1, 2])?.is_empty());
            assert!(score_post(conn, 1)?.is_none());
            assert!(score_posts(conn, &[])?.is_empty());

            seed_base(conn)?;
            // Five decision events: still below the heuristic minimum of 10.
            for index in 0..10i64 {
                add_post(conn, index + 1, 1)?;
                if index < 5 {
                    add_decision(
                        conn,
                        index + 1,
                        index % 2 == 0,
                        "manual",
                        &fmt_ts(at(index)),
                    )?;
                }
            }
            let status = model_status(conn)?;
            assert_eq!(status.current_labeled_approved, 3);
            assert_eq!(status.current_labeled_rejected, 2);
            assert!(score_posts(conn, &[1, 10])?.is_empty());

            // Five more events reach the heuristic threshold of 10.
            for index in 5..10i64 {
                add_decision(
                    conn,
                    index + 1,
                    index % 2 == 0,
                    "manual",
                    &fmt_ts(at(index)),
                )?;
            }
            add_post(conn, 100, 2)?; // unreviewed post
            let before = state_snapshot(conn, &[10, 100])?;
            let decisions_before = decision_count(conn)?;
            let estimates = score_posts(conn, &[10, 100, 10, 999])?;
            assert_eq!(estimates.len(), 2);
            assert!(!estimates.contains_key(&999));
            let estimate = &estimates[&10];
            assert_eq!(estimate.source, ApprovalSource::Heuristic);
            assert!(estimate.model_version.is_none());
            assert_eq!(estimate.sample_size, 10);
            assert!(estimate.probability.is_finite());
            assert!((0.0..=1.0).contains(&estimate.probability));
            assert_eq!(estimate.label, ApprovalLabel::from_score(estimate.score));

            let stats = review_decisions::load_stats(conn)?;
            let post = posts::get(conn, 10)?;
            let expected = approval::score(&stats, &PostSignals::from_post(&post)).unwrap();
            assert_eq!(estimate.score, expected.score);
            assert_eq!(estimate.label, expected.label);
            let unreviewed = estimates[&100].clone();
            assert_eq!(unreviewed.source, ApprovalSource::Heuristic);
            assert_eq!(unreviewed.sample_size, 10);
            assert_eq!(score_post(conn, 10)?.as_ref(), Some(estimate));
            assert_eq!(state_snapshot(conn, &[10, 100])?, before);
            assert_eq!(decision_count(conn)?, decisions_before);
            Ok(())
        })
    }

    #[test]
    fn learned_serving_dedupes_history_and_excludes_target_own_verdict() -> Result<()> {
        let db = Db::open_in_memory().unwrap();
        db.with(|conn| -> Result<()> {
            seed_signal_dataset(conn, 100)?;
            add_post(conn, 1000, 4)?;
            add_post(conn, 1001, 1)?;
            let promoted = retrain_at(conn, at(1000))?;
            let active = promoted.model.clone().unwrap();
            assert_eq!(promoted.decision, RetrainDecision::Promoted);

            let initial = score_posts(conn, &[1000, 1001])?;
            let baseline_a = initial[&1000].clone();
            let baseline_b = initial[&1001].clone();
            for estimate in [&baseline_a, &baseline_b] {
                assert_eq!(estimate.source, ApprovalSource::Learned);
                assert_eq!(
                    estimate.model_version.as_deref(),
                    Some(active.version.as_str())
                );
                assert_eq!(estimate.sample_size, 100);
                assert!(estimate.probability.is_finite());
            }
            let expected = expected_learned_probability(conn, 1000)?;
            assert!((baseline_a.probability - expected).abs() < 1e-12);

            // Add superseded duplicate/reversal events to existing labeled
            // posts plus newer non-eligible origins. The deduplicated latest
            // manual/backfill verdicts are unchanged, so learned features and
            // the retrain fingerprint must stay unchanged even though the raw
            // heuristic decision log grew.
            let raw_before = review_decisions::load_stats(conn)?.sample_size();
            let decisions_before = decision_count(conn)?;
            for index in 0..50i64 {
                let id = index + 1;
                for extra in 0..3i64 {
                    let approved = (index + extra) % 2 == 0;
                    let origin = if extra % 2 == 0 { "manual" } else { "backfill" };
                    let earlier = at(-1000 - index * 10 - extra);
                    add_decision(conn, id, approved, origin, &fmt_ts(earlier))?;
                }
                add_decision(
                    conn,
                    id,
                    index % 2 != 0,
                    "import",
                    &fmt_ts(at(5000 + index)),
                )?;
            }
            let raw_after = review_decisions::load_stats(conn)?.sample_size();
            assert_eq!(raw_after, raw_before + 200);
            assert_eq!(decision_count(conn)?, decisions_before + 200);
            assert!(raw_after > 100);

            let noisy = score_posts(conn, &[1000, 1001])?;
            assert_eq!(noisy[&1000], baseline_a);
            assert_eq!(noisy[&1001], baseline_b);

            let unchanged = retrain_at(conn, at(1500))?;
            assert!(!unchanged.changed);
            assert_eq!(unchanged.decision, RetrainDecision::Unchanged);
            assert!(unchanged.message.contains("unchanged"));

            // Batch, single and duplicate-id calls agree.
            let before = state_snapshot(conn, &[1000, 1001])?;
            let decisions_snapshot = decision_count(conn)?;
            let batch = score_posts(conn, &[1000, 1001, 1000, 999_999])?;
            assert_eq!(batch.len(), 2);
            assert!(!batch.contains_key(&999_999));
            for id in [1000, 1001] {
                assert_eq!(score_post(conn, id)?.as_ref(), batch.get(&id));
            }
            assert_eq!(score_posts(conn, &[1001, 1000])?[&1000], baseline_a);
            assert_eq!(state_snapshot(conn, &[1000, 1001])?, before);
            assert_eq!(decision_count(conn)?, decisions_snapshot);

            // The target's own verdict (and later reversal) is excluded from
            // its learned evidence, so its estimate stays identical while the
            // active model and other labels are unchanged.
            add_decision(conn, 1000, true, "manual", &fmt_ts(at(2000)))?;
            let with_own_approved = score_post(conn, 1000)?.unwrap();
            assert_eq!(with_own_approved, baseline_a);
            assert_eq!(
                with_own_approved.probability,
                expected_learned_probability(conn, 1000)?
            );
            let history = approval_model::FeatureHistory::from_labeled_posts(
                &load_labeled_posts(conn)?,
                Some(1000),
            );
            assert_eq!(history.stats().sample_size(), 100);

            add_decision(conn, 1000, false, "manual", &fmt_ts(at(2100)))?;
            let before_own_reversal = state_snapshot(conn, &[1000, 1001])?;
            let decisions_snapshot = decision_count(conn)?;
            let after_own_reversal = score_post(conn, 1000)?.unwrap();
            assert_eq!(after_own_reversal, baseline_a);
            assert_eq!(
                after_own_reversal.probability,
                expected_learned_probability(conn, 1000)?
            );
            let history = approval_model::FeatureHistory::from_labeled_posts(
                &load_labeled_posts(conn)?,
                Some(1000),
            );
            assert_eq!(history.stats().sample_size(), 100);
            assert_eq!(state_snapshot(conn, &[1000, 1001])?, before_own_reversal);
            assert_eq!(decision_count(conn)?, decisions_snapshot);
            let active_rows: i64 = conn.query_row(
                "SELECT COUNT(*) FROM approval_models WHERE active = 1",
                [],
                |row| row.get(0),
            )?;
            assert_eq!(active_rows, 1);
            Ok(())
        })
    }

    #[test]
    fn heuristic_fallback_still_uses_the_raw_decision_log() -> Result<()> {
        let db = Db::open_in_memory().unwrap();
        db.with(|conn| -> Result<()> {
            seed_base(conn)?;
            for index in 0..10i64 {
                add_post(conn, index + 1, 1)?;
                add_decision(
                    conn,
                    index + 1,
                    index % 2 == 0,
                    "manual",
                    &fmt_ts(at(index)),
                )?;
            }
            add_post(conn, 100, 1)?;
            let baseline = score_post(conn, 100)?.unwrap();
            assert_eq!(baseline.source, ApprovalSource::Heuristic);
            assert!(baseline.model_version.is_none());
            assert_eq!(baseline.sample_size, 10);

            // Reversals and duplicate events, including on the scored post,
            // still count in the unchanged raw heuristic fallback.
            add_decision(conn, 100, true, "manual", &fmt_ts(at(20)))?;
            add_decision(conn, 100, false, "manual", &fmt_ts(at(21)))?;
            add_decision(conn, 100, false, "manual", &fmt_ts(at(22)))?;
            add_decision(conn, 1, false, "backfill", &fmt_ts(at(23)))?;
            let after = score_post(conn, 100)?.unwrap();
            assert_eq!(after.source, ApprovalSource::Heuristic);
            assert!(after.model_version.is_none());
            assert_eq!(after.sample_size, 14);
            let stats = review_decisions::load_stats(conn)?;
            let post = posts::get(conn, 100)?;
            let signals = PostSignals::from_post(&post).with_ai_generated(Some(false));
            let expected = approval::score(&stats, &signals).unwrap();
            assert_eq!(after.score, expected.score);
            assert_eq!(after.label, expected.label);
            assert_eq!(
                after.probability,
                approval::heuristic_components(&stats, &signals).probability
            );
            Ok(())
        })
    }

    #[test]
    fn retrain_reports_insufficient_history_and_class_balance() -> Result<()> {
        let db = Db::open_in_memory().unwrap();
        db.with(|conn| -> Result<()> {
            seed_base(conn)?;
            for index in 0..59i64 {
                add_post(conn, index + 1, 1)?;
                let approved = index < 30;
                add_decision(conn, index + 1, approved, "manual", &fmt_ts(at(index)))?;
            }
            let first = retrain_at(conn, at(1000))?;
            assert!(!first.changed);
            assert_eq!(first.decision, RetrainDecision::InsufficientHistory);
            assert_eq!(
                first.fallback_reason.as_deref(),
                Some("not_enough_labeled_posts")
            );
            assert!(first.message.contains("Not enough labeled posts"));
            assert!(first.model.is_none());
            assert_eq!(first.status.active_source, ApprovalSource::Heuristic);
            let attempt = first.status.latest_attempt.clone().unwrap();
            assert_eq!(attempt.status, "insufficient_history");
            assert_eq!(attempt.decision, "insufficient_history");
            assert_eq!(
                attempt.fallback_reason.as_deref(),
                Some("not_enough_labeled_posts")
            );
            assert_eq!(attempt.attempted_at, at(1000));
            assert_eq!(attempt.labeled_approved, 30);
            assert_eq!(attempt.labeled_rejected, 29);
            assert_eq!(attempt.training_approved, 0);
            assert_eq!(attempt.validation_rejected, 0);
            assert!(attempt.model_metrics.is_none());
            assert!(attempt.heuristic_metrics.is_none());

            // Repeating the same insufficient history is unchanged and does
            // not append another attempt row.
            let second = retrain_at(conn, at(1001))?;
            assert!(!second.changed);
            assert_eq!(second.decision, RetrainDecision::Unchanged);
            assert!(second.message.contains("unchanged"));
            assert_eq!(
                second.fallback_reason.as_deref(),
                Some("not_enough_labeled_posts")
            );
            assert_eq!(
                second.status.latest_attempt.as_ref().unwrap().id,
                attempt.id
            );
            assert_eq!(
                second.status.latest_attempt.as_ref().unwrap().attempted_at,
                attempt.attempted_at
            );
            let active_rows: i64 = conn.query_row(
                "SELECT COUNT(*) FROM approval_models WHERE active = 1",
                [],
                |row| row.get(0),
            )?;
            assert_eq!(active_rows, 0);
            let rows: i64 =
                conn.query_row("SELECT COUNT(*) FROM approval_models", [], |row| row.get(0))?;
            assert_eq!(rows, 1);
            Ok(())
        })?;

        // 60 labeled posts with only 5 rejected fails the per-class minimum.
        let db = Db::open_in_memory().unwrap();
        db.with(|conn| -> Result<()> {
            seed_base(conn)?;
            for index in 0..60i64 {
                add_post(conn, index + 1, 1)?;
                add_decision(conn, index + 1, index < 55, "manual", &fmt_ts(at(index)))?;
            }
            let status = model_status(conn)?;
            assert!(!status.training_ready);
            assert_eq!(
                status.ready_reason.as_deref(),
                Some("not_enough_rejected_examples")
            );
            let outcome = retrain_at(conn, at(2000))?;
            assert_eq!(outcome.decision, RetrainDecision::InsufficientHistory);
            assert_eq!(
                outcome.fallback_reason.as_deref(),
                Some("not_enough_rejected_examples")
            );
            assert!(outcome.message.contains("Not enough rejected examples"));
            let again = retrain_at(conn, at(2001))?;
            assert!(!again.changed);
            assert_eq!(again.decision, RetrainDecision::Unchanged);
            assert!(again.message.contains("unchanged"));
            let rows: i64 =
                conn.query_row("SELECT COUNT(*) FROM approval_models", [], |row| row.get(0))?;
            assert_eq!(rows, 1);
            Ok(())
        })?;

        // 60 labeled posts with only 5 approved fails the other class minimum.
        let db = Db::open_in_memory().unwrap();
        db.with(|conn| -> Result<()> {
            seed_base(conn)?;
            for index in 0..60i64 {
                add_post(conn, index + 1, 1)?;
                add_decision(conn, index + 1, index >= 55, "manual", &fmt_ts(at(index)))?;
            }
            let outcome = retrain_at(conn, at(3000))?;
            assert_eq!(outcome.decision, RetrainDecision::InsufficientHistory);
            assert_eq!(
                outcome.fallback_reason.as_deref(),
                Some("not_enough_approved_examples")
            );
            assert!(outcome.message.contains("Not enough approved examples"));
            let active: i64 = conn.query_row(
                "SELECT COUNT(*) FROM approval_models WHERE active = 1",
                [],
                |row| row.get(0),
            )?;
            assert_eq!(active, 0);
            Ok(())
        })
    }

    #[test]
    fn retrain_promotes_scores_and_persists_across_reopen() -> Result<()> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("approval.db");
        let db = Db::open(&path).unwrap();
        let first_outcome = db.with(|conn| -> Result<RetrainOutcome> {
            seed_signal_dataset(conn, 100)?;
            add_post(conn, 1000, 4)?; // unreviewed high-signal post
            add_post(conn, 1001, 1)?; // unreviewed low-signal post
            retrain_at(conn, at(1000))
        })?;
        assert!(first_outcome.changed);
        assert_eq!(first_outcome.decision, RetrainDecision::Promoted);
        assert!(first_outcome.fallback_reason.is_none());
        assert!(first_outcome.message.contains("Promoted approval model"));
        let status = first_outcome.status.clone();
        assert_eq!(status.active_source, ApprovalSource::Learned);
        let active = status.active_model.clone().unwrap();
        assert_eq!(first_outcome.model.as_ref(), Some(&active));
        assert!(active.version.starts_with("lr-v1-"));
        assert_eq!(active.version.len(), "lr-v1-".len() + 12);
        assert_eq!(active.trained_at, at(1000));
        assert_eq!(active.labeled_total(), 100);
        assert_eq!(active.training_approved + active.training_rejected, 80);
        assert_eq!(active.validation_approved + active.validation_rejected, 20);
        assert!(active.model_metrics.is_valid());
        assert!(active.heuristic_metrics.is_valid());
        assert!(active.model_metrics.log_loss < active.heuristic_metrics.log_loss);
        assert!(active.model_metrics.auc >= active.heuristic_metrics.auc);
        let attempt = status.latest_attempt.clone().unwrap();
        assert_eq!(attempt.status, "promoted");
        assert_eq!(attempt.decision, "promoted");
        assert!(attempt.fallback_reason.is_none());
        assert_eq!(attempt.version, active.version);
        assert_eq!(attempt.training_approved, active.training_approved);
        assert_eq!(attempt.validation_rejected, active.validation_rejected);
        assert_eq!(attempt.labeled_approved + attempt.labeled_rejected, 100);
        assert_eq!(attempt.model_metrics, Some(active.model_metrics));
        assert_eq!(attempt.heuristic_metrics, Some(active.heuristic_metrics));

        db.with(|conn| -> Result<()> {
            let (weight_json, active_count): (String, i64) = conn.query_row(
                "SELECT weights, (SELECT COUNT(*) FROM approval_models WHERE active = 1)
                 FROM approval_models ORDER BY id DESC LIMIT 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            let weights: Vec<f64> = serde_json::from_str(&weight_json)?;
            assert_eq!(weights.len(), FEATURE_COUNT);
            assert!(weights.iter().all(|weight| weight.is_finite()));
            assert_eq!(active_count, 1);

            let before = state_snapshot(conn, &[1000, 1001])?;
            let decisions_before = decision_count(conn)?;
            let estimates = score_posts(conn, &[1000, 1001, 999_999])?;
            assert_eq!(estimates.len(), 2);
            assert!(!estimates.contains_key(&999_999));
            let high = estimates[&1000].clone();
            let low = estimates[&1001].clone();
            for estimate in [&high, &low] {
                assert_eq!(estimate.source, ApprovalSource::Learned);
                assert_eq!(
                    estimate.model_version.as_deref(),
                    Some(active.version.as_str())
                );
                assert_eq!(estimate.sample_size, 100);
                assert!(estimate.probability.is_finite());
                assert!((0.0..=1.0).contains(&estimate.probability));
                assert_eq!(estimate.label, ApprovalLabel::from_score(estimate.score));
            }
            assert!(high.probability > low.probability);
            assert!(high.score >= low.score);
            assert_eq!(score_post(conn, 1000)?.as_ref(), Some(&high));
            assert_eq!(state_snapshot(conn, &[1000, 1001])?, before);
            assert_eq!(decision_count(conn)?, decisions_before);

            // Same data: no new attempt, same active model.
            let unchanged = retrain_at(conn, at(1100))?;
            assert!(!unchanged.changed);
            assert_eq!(unchanged.decision, RetrainDecision::Unchanged);
            assert!(unchanged.message.contains("unchanged"));
            assert_eq!(unchanged.model, Some(active.clone()));
            assert_eq!(
                unchanged.status.latest_attempt.as_ref().unwrap().id,
                attempt.id
            );
            let rows: i64 =
                conn.query_row("SELECT COUNT(*) FROM approval_models", [], |row| row.get(0))?;
            assert_eq!(rows, 1);
            Ok(())
        })?;
        drop(db);

        // Reopen the SQLite file: the promoted weights and status survive.
        let db = Db::open(&path).unwrap();
        db.with(|conn| -> Result<()> {
            let reopened = model_status(conn)?;
            assert_eq!(reopened.active_source, ApprovalSource::Learned);
            assert_eq!(reopened.active_model, Some(active.clone()));
            let estimates = score_posts(conn, &[1000, 1001])?;
            assert_eq!(
                estimates[&1000].model_version.as_deref(),
                Some(active.version.as_str())
            );
            assert_eq!(estimates[&1000].sample_size, 100);
            assert_eq!(estimates[&1000].source, ApprovalSource::Learned);

            // Adding newer labeled posts changes the fingerprint and promotes
            // a new version while leaving exactly one active row.
            seed_signal_posts(conn, 101, 100, 20, None)?;
            let promoted_again = retrain_at(conn, at(1200))?;
            assert!(promoted_again.changed);
            assert_eq!(promoted_again.decision, RetrainDecision::Promoted);
            let newer = promoted_again.model.clone().unwrap();
            assert_ne!(newer.version, active.version);
            assert_eq!(newer.labeled_total(), 120);
            let (rows, active_rows): (i64, i64) = conn.query_row(
                "SELECT (SELECT COUNT(*) FROM approval_models),
                        (SELECT COUNT(*) FROM approval_models WHERE active = 1)",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            assert_eq!(rows, 2);
            assert_eq!(active_rows, 1);
            let estimates = score_posts(conn, &[1000])?;
            assert_eq!(
                estimates[&1000].model_version.as_deref(),
                Some(newer.version.as_str())
            );
            assert_eq!(estimates[&1000].sample_size, 120);
            Ok(())
        })
    }

    #[test]
    fn rejected_candidate_falls_back_and_preserves_previous_active_model() -> Result<()> {
        // Never promoted: a rejected drifting candidate leaves heuristic active.
        let db = Db::open_in_memory().unwrap();
        db.with(|conn| -> Result<()> {
            seed_base(conn)?;
            add_post(conn, 1000, 4)?;
            seed_signal_posts(conn, 1, 0, 100, Some(80))?;
            let outcome = retrain_at(conn, at(500))?;
            assert!(!outcome.changed);
            assert_eq!(outcome.decision, RetrainDecision::Rejected);
            let reason = outcome.fallback_reason.clone().unwrap();
            assert!(reason.starts_with("worse_"), "unexpected reason {reason}");
            assert!(outcome.message.contains("rejected"));
            assert!(outcome.model.is_none());
            assert_eq!(outcome.status.active_source, ApprovalSource::Heuristic);
            let attempt = outcome.status.latest_attempt.clone().unwrap();
            assert_eq!(attempt.status, "fallback");
            assert_eq!(attempt.decision, "rejected");
            assert_eq!(attempt.fallback_reason.as_deref(), Some(reason.as_str()));
            let model_metrics = attempt.model_metrics.unwrap();
            let heuristic_metrics = attempt.heuristic_metrics.unwrap();
            assert!(model_metrics.is_valid() && heuristic_metrics.is_valid());
            assert!(model_metrics.log_loss >= heuristic_metrics.log_loss);
            let weights: String = conn.query_row(
                "SELECT weights FROM approval_models ORDER BY id DESC LIMIT 1",
                [],
                |row| row.get(0),
            )?;
            let weights: Vec<f64> = serde_json::from_str(&weights)?;
            assert_eq!(weights.len(), FEATURE_COUNT);

            let estimate = score_post(conn, 1000)?.unwrap();
            assert_eq!(estimate.source, ApprovalSource::Heuristic);
            assert!(estimate.model_version.is_none());
            assert_eq!(estimate.sample_size, 100);
            Ok(())
        })?;

        // Previously promoted: a later rejected candidate keeps the old model.
        let db = Db::open_in_memory().unwrap();
        db.with(|conn| -> Result<()> {
            seed_signal_dataset(conn, 100)?;
            let promoted = retrain_at(conn, at(500))?;
            assert_eq!(promoted.decision, RetrainDecision::Promoted);
            let old = promoted.model.unwrap();
            // Reverse the verdicts of the latest 20 posts, inverting their
            // relationship with media_count and forcing candidate rejection.
            for index in 80..100 {
                let id = index as i64 + 1;
                let approved = !signal_label(index);
                add_decision(
                    conn,
                    id,
                    approved,
                    "manual",
                    &fmt_ts(at(1000 + index as i64)),
                )?;
            }
            let rejected = retrain_at(conn, at(2000))?;
            assert!(!rejected.changed);
            assert_eq!(rejected.decision, RetrainDecision::Rejected);
            assert_eq!(rejected.status.active_source, ApprovalSource::Learned);
            assert_eq!(rejected.model, Some(old.clone()));
            assert_eq!(rejected.status.active_model, Some(old.clone()));
            let attempt = rejected.status.latest_attempt.unwrap();
            assert_eq!(attempt.decision, "rejected");
            assert_eq!(attempt.status, "fallback");
            assert_ne!(attempt.version, old.version);

            let estimate = score_post(conn, 80)?.unwrap();
            assert_eq!(estimate.source, ApprovalSource::Learned);
            assert_eq!(
                estimate.model_version.as_deref(),
                Some(old.version.as_str())
            );
            assert_eq!(estimate.sample_size, 100);
            let (rows, active_rows, active_version): (i64, i64, String) = conn.query_row(
                "SELECT (SELECT COUNT(*) FROM approval_models),
                        (SELECT COUNT(*) FROM approval_models WHERE active = 1),
                        (SELECT version FROM approval_models WHERE active = 1)",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?;
            assert_eq!(rows, 2);
            assert_eq!(active_rows, 1);
            assert_eq!(active_version, old.version);
            assert!(rejected.message.contains("keeping active model"));
            Ok(())
        })
    }

    #[test]
    fn latest_explicit_verdict_uses_manual_and_backfill_only() -> Result<()> {
        let db = Db::open_in_memory().unwrap();
        db.with(|conn| -> Result<()> {
            seed_base(conn)?;
            for index in 0..60i64 {
                let id = index + 1;
                add_post(conn, id, 1)?;
                add_decision(conn, id, false, "backfill", &fmt_ts(at(0)))?;
                // First 50 reverse to approved; final 10 confirm rejected.
                let approved = index < 50;
                add_decision(conn, id, approved, "manual", &fmt_ts(at(100 + index)))?;
                // A newer non-eligible origin must not win.
                add_decision(conn, id, !approved, "import", &fmt_ts(at(500 + index)))?;
            }
            let status = model_status(conn)?;
            assert_eq!(status.current_labeled_approved, 50);
            assert_eq!(status.current_labeled_rejected, 10);
            assert!(status.training_ready);
            assert!(status.ready_reason.is_none());

            let outcome = retrain_at(conn, at(2000))?;
            assert_eq!(outcome.decision, RetrainDecision::InsufficientHistory);
            assert_eq!(
                outcome.fallback_reason.as_deref(),
                Some("training_missing_rejected")
            );
            let attempt = outcome.status.latest_attempt.clone().unwrap();
            assert_eq!(attempt.status, "fallback");
            assert_eq!(attempt.decision, "insufficient_history");
            assert_eq!(attempt.labeled_approved, 50);
            assert_eq!(attempt.labeled_rejected, 10);
            assert_eq!(attempt.training_approved, 48);
            assert_eq!(attempt.training_rejected, 0);
            assert_eq!(attempt.validation_approved, 2);
            assert_eq!(attempt.validation_rejected, 10);
            assert!(outcome.message.contains("training_missing_rejected"));
            let again = retrain_at(conn, at(2001))?;
            assert!(!again.changed);
            assert_eq!(again.decision, RetrainDecision::Unchanged);
            assert!(again.message.contains("unchanged"));
            assert_eq!(
                again.fallback_reason.as_deref(),
                Some("training_missing_rejected")
            );
            let latest = again.status.latest_attempt.unwrap();
            assert_eq!(latest.id, attempt.id);
            let rows: i64 =
                conn.query_row("SELECT COUNT(*) FROM approval_models", [], |row| row.get(0))?;
            assert_eq!(rows, 1);
            Ok(())
        })
    }

    #[test]
    fn invalid_active_model_data_falls_back_to_heuristic() -> Result<()> {
        let db = Db::open_in_memory().unwrap();
        db.with(|conn| -> Result<()> {
            seed_signal_dataset(conn, 100)?;
            let promoted = retrain_at(conn, at(100))?;
            let version = promoted.model.unwrap().version;

            conn.execute(
                "UPDATE approval_models SET weights = '[1.0]' WHERE active = 1",
                [],
            )?;
            let status = model_status(conn)?;
            assert_eq!(status.active_source, ApprovalSource::Heuristic);
            assert!(status.active_model.is_none());
            let estimate = score_post(conn, 1)?.unwrap();
            assert_eq!(estimate.source, ApprovalSource::Heuristic);
            assert!(estimate.model_version.is_none());
            assert_eq!(estimate.sample_size, 100);

            // Retraining the same data repairs a missing/corrupt active model
            // instead of reporting "unchanged".
            let repaired = retrain_at(conn, at(200))?;
            assert!(repaired.changed);
            assert_eq!(repaired.decision, RetrainDecision::Promoted);
            let status = model_status(conn)?;
            assert_eq!(status.active_source, ApprovalSource::Learned);
            assert_eq!(status.active_model.unwrap().version, version);
            assert_eq!(
                score_post(conn, 1)?.unwrap().model_version.as_deref(),
                Some(version.as_str())
            );

            conn.execute(
                "UPDATE approval_models SET feature_version = 'v0' WHERE active = 1",
                [],
            )?;
            let status = model_status(conn)?;
            assert_eq!(status.active_source, ApprovalSource::Heuristic);
            assert!(score_post(conn, 1)?.unwrap().model_version.is_none());

            let repaired = retrain_at(conn, at(300))?;
            assert!(repaired.changed);
            let status = model_status(conn)?;
            assert_eq!(status.active_source, ApprovalSource::Learned);
            assert_eq!(status.active_model.unwrap().version, version);
            assert_eq!(
                score_post(conn, 1)?.unwrap().model_version.as_deref(),
                Some(version.as_str())
            );
            let (rows, active_rows): (i64, i64) = conn.query_row(
                "SELECT (SELECT COUNT(*) FROM approval_models),
                        (SELECT COUNT(*) FROM approval_models WHERE active = 1)",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            assert_eq!((rows, active_rows), (3, 1));
            Ok(())
        })
    }
}
