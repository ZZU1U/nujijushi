//! Pure metadata-only learned approval model.
//!
//! The model is a deterministic L2-regularized logistic regression trained on
//! the latest explicit review verdicts. Features come only from post metadata
//! and training-history approval evidence: training rows are built walk-forward
//! (only strictly earlier training verdicts), and every validation row is
//! computed from the history frozen at the end of the training prefix, so no
//! holdout label ever enters any validation feature or heuristic baseline. The
//! latest 20% of verdicts (at least 10) form a chronological holdout; training
//! weights are fit on the earlier split only. Promotion requires a lower
//! holdout log loss than the heuristic baseline with no worse holdout AUC.
//!
//! This module contains no database or network access; `db::approval_models`
//! loads examples, persists attempts, and wires the promoted model into
//! scoring.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::approval::{self, ApprovalStats, DecisionCounts, PostSignals};
use crate::model::{Post, Rating};

/// Minimum number of deduplicated labeled posts needed to train and validate.
pub const MIN_TRAINING_POSTS: u64 = 60;
/// Minimum number of approved and rejected posts needed at each class.
pub const MIN_CLASS_POSTS: u64 = 10;
/// Percentage of chronologically latest examples reserved for validation.
pub const VALIDATION_FRACTION_PERCENT: u64 = 20;
/// At least this many validation examples are required.
pub const MIN_VALIDATION_POSTS: usize = 10;
/// L2 penalty strength on non-intercept weights (mean log loss objective).
pub const L2_REGULARIZATION: f64 = 1.0;
/// Maximum Newton-Raphson iterations for the deterministic solver.
pub const MAX_TRAINING_ITERATIONS: usize = 100;
/// Convergence threshold on the largest Newton step component.
pub const TRAINING_TOLERANCE: f64 = 1e-8;
/// Feature-schema version persisted with every attempt and model.
pub const FEATURE_VERSION: &str = "v1";

/// Fixed feature order; index 0 is the always-one intercept and its weight is
/// not regularized.
pub const FEATURE_NAMES: [&str; 16] = [
    "bias",
    "archive_approval",
    "author_approval",
    "source_approval",
    "tag_approval",
    "heuristic_probability",
    "rating_questionable",
    "rating_explicit",
    "ai_generated",
    "media_count",
    "has_video",
    "total_bytes",
    "image_dimensions",
    "aspect_ratio",
    "has_title",
    "has_description",
];

/// Number of features and model weights (the bias is included).
pub const FEATURE_COUNT: usize = FEATURE_NAMES.len();

/// One feature vector in [`FEATURE_NAMES`] order.
pub type FeatureVector = [f64; FEATURE_COUNT];

/// Holdout and validation metrics for one prediction series.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ModelMetrics {
    pub log_loss: f64,
    pub auc: f64,
    pub brier: f64,
}

impl ModelMetrics {
    /// Whether every metric is finite and inside its natural range.
    pub fn is_valid(&self) -> bool {
        self.log_loss.is_finite()
            && self.log_loss >= 0.0
            && self.auc.is_finite()
            && (0.0..=1.0).contains(&self.auc)
            && self.brier.is_finite()
            && (0.0..=1.0).contains(&self.brier)
    }
}

/// Why an attempt could not promote a learned model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FallbackReason {
    NotEnoughLabeledPosts,
    NotEnoughApprovedExamples,
    NotEnoughRejectedExamples,
    HoldoutTooSmall,
    TrainingMissingApproved,
    TrainingMissingRejected,
    HoldoutMissingApproved,
    HoldoutMissingRejected,
    WorseLogLoss,
    WorseAuc,
    WorseLogLossAndAuc,
    TrainingFailed,
}

impl FallbackReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotEnoughLabeledPosts => "not_enough_labeled_posts",
            Self::NotEnoughApprovedExamples => "not_enough_approved_examples",
            Self::NotEnoughRejectedExamples => "not_enough_rejected_examples",
            Self::HoldoutTooSmall => "holdout_too_small",
            Self::TrainingMissingApproved => "training_missing_approved",
            Self::TrainingMissingRejected => "training_missing_rejected",
            Self::HoldoutMissingApproved => "holdout_missing_approved",
            Self::HoldoutMissingRejected => "holdout_missing_rejected",
            Self::WorseLogLoss => "worse_log_loss",
            Self::WorseAuc => "worse_auc",
            Self::WorseLogLossAndAuc => "worse_log_loss_and_auc",
            Self::TrainingFailed => "training_failed",
        }
    }

    /// Reasons caused by the minimum labeled-post/class thresholds.
    pub const fn is_minimum_history(self) -> bool {
        matches!(
            self,
            Self::NotEnoughLabeledPosts
                | Self::NotEnoughApprovedExamples
                | Self::NotEnoughRejectedExamples
        )
    }
}

impl std::fmt::Display for FallbackReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Outcome of one pure training attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttemptDecision {
    Promoted,
    Rejected,
    InsufficientHistory,
}

impl AttemptDecision {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Promoted => "promoted",
            Self::Rejected => "rejected",
            Self::InsufficientHistory => "insufficient_history",
        }
    }
}

/// Metadata-only description of one post used for features and fingerprints.
#[derive(Debug, Clone, PartialEq)]
pub struct ApprovalMetadata {
    pub author_id: Option<i64>,
    pub source: String,
    /// Effective tags, sorted and deduplicated.
    pub tags: Vec<String>,
    pub rating: Rating,
    pub ai_generated: bool,
    pub media_count: usize,
    pub has_video: bool,
    pub total_bytes: u64,
    /// Scaled mean log image dimension feature (0 when there are no still images).
    pub image_dimensions: f64,
    /// Scaled mean log aspect-ratio feature (0 when there are no still images).
    pub aspect_ratio: f64,
    pub has_title: bool,
    pub has_description: bool,
}

impl ApprovalMetadata {
    /// Extract the metadata-only features from a full post.
    pub fn from_post(post: &Post) -> Self {
        let mut tags: Vec<String> = post
            .tags
            .iter()
            .filter(|tag| !tag.is_empty())
            .cloned()
            .collect();
        tags.sort_unstable();
        tags.dedup();
        let ai_generated = tags.iter().any(|tag| tag == "ai_generated");

        let mut total_bytes = 0u64;
        let mut has_video = false;
        let mut image_count = 0usize;
        let mut dimension_sum = 0.0f64;
        let mut aspect_sum = 0.0f64;
        for media in &post.media {
            total_bytes = total_bytes.saturating_add(media.bytes.max(0) as u64);
            has_video |= media.is_video;
            if !media.is_video
                && let (Some(width), Some(height)) = (media.width, media.height)
                && width > 0
                && height > 0
            {
                let max_side = width.max(height) as f64;
                let ratio = width as f64 / height as f64;
                dimension_sum += max_side.ln() / 8192.0f64.ln();
                aspect_sum += ratio.ln() / 4.0f64.ln();
                image_count += 1;
            }
        }
        let image_dimensions = if image_count == 0 {
            0.0
        } else {
            (dimension_sum / image_count as f64).clamp(0.0, 2.0)
        };
        let aspect_ratio = if image_count == 0 {
            0.0
        } else {
            (aspect_sum / image_count as f64).clamp(-1.0, 1.0)
        };
        Self {
            author_id: post.author.as_ref().map(|author| author.id),
            source: post.source.clone(),
            tags,
            rating: post.rating,
            ai_generated,
            media_count: post.media.len(),
            has_video,
            total_bytes,
            image_dimensions,
            aspect_ratio,
            has_title: post
                .title
                .as_deref()
                .is_some_and(|title| !title.trim().is_empty()),
            has_description: post
                .description
                .as_deref()
                .is_some_and(|description| !description.trim().is_empty()),
        }
    }

    /// Heuristic-compatible signals for this post.
    pub fn signals(&self) -> PostSignals<'_> {
        PostSignals::new(self.author_id, &self.source)
            .with_tags(&self.tags)
            .with_rating(Some(self.rating))
            .with_ai_generated(Some(self.ai_generated))
    }
}

/// One latest explicit verdict with the post metadata it was judged on.
#[derive(Debug, Clone, PartialEq)]
pub struct LabeledPost {
    pub post_id: i64,
    pub decision_id: i64,
    pub decided_at: DateTime<Utc>,
    /// `true` for approved, `false` for rejected.
    pub approved: bool,
    pub metadata: ApprovalMetadata,
}

/// Counts before and after the chronological split.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DatasetCounts {
    pub labeled_approved: u64,
    pub labeled_rejected: u64,
    pub training_approved: u64,
    pub training_rejected: u64,
    pub validation_approved: u64,
    pub validation_rejected: u64,
}

impl DatasetCounts {
    /// Total deduplicated labeled examples used for training + validation.
    pub const fn labeled_total(self) -> u64 {
        self.labeled_approved.saturating_add(self.labeled_rejected)
    }
}

/// One example with its walk-forward feature vector and heuristic baseline.
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedExample {
    pub post_id: i64,
    pub approved: bool,
    pub features: FeatureVector,
    /// Heuristic probability computed from the same strictly earlier history.
    pub heuristic_probability: f64,
}

/// Chronologically split, walk-forward prepared examples.
#[derive(Debug, Clone, PartialEq)]
pub struct ChronologicalSplit {
    pub fingerprint: String,
    pub version: String,
    pub counts: DatasetCounts,
    pub train: Vec<PreparedExample>,
    pub validation: Vec<PreparedExample>,
}

/// A split that cannot produce a leakage-free holdout.
#[derive(Debug, Clone, PartialEq)]
pub struct SplitError {
    pub reason: FallbackReason,
    pub counts: DatasetCounts,
}

/// Everything one training attempt produced, including rejected candidates.
#[derive(Debug, Clone, PartialEq)]
pub struct AttemptReport {
    pub fingerprint: String,
    pub version: String,
    pub decision: AttemptDecision,
    pub fallback_reason: Option<FallbackReason>,
    pub weights: Vec<f64>,
    pub counts: DatasetCounts,
    pub model_metrics: Option<ModelMetrics>,
    pub heuristic_metrics: Option<ModelMetrics>,
}

impl AttemptReport {
    /// The candidate model when weights were fit for this attempt.
    pub fn model(&self) -> Option<ApprovalModel> {
        if self.weights.len() == FEATURE_COUNT && self.weights.iter().all(|value| value.is_finite())
        {
            Some(ApprovalModel::new(
                self.version.clone(),
                self.weights.clone(),
            ))
        } else {
            None
        }
    }
}

/// A trained or persisted logistic-regression model.
#[derive(Debug, Clone, PartialEq)]
pub struct ApprovalModel {
    pub version: String,
    pub weights: Vec<f64>,
}

impl ApprovalModel {
    pub fn new(version: String, weights: Vec<f64>) -> Self {
        Self { version, weights }
    }

    /// Whether the weight vector has the expected feature-schema length and
    /// contains only finite values.
    pub fn is_valid(&self) -> bool {
        self.weights.len() == FEATURE_COUNT && self.weights.iter().all(|value| value.is_finite())
    }

    /// Predicted approval probability in `0..=1`, or `None` for an invalid
    /// model or non-finite feature vector.
    pub fn probability(&self, features: &FeatureVector) -> Option<f64> {
        if !self.is_valid() || features.iter().any(|value| !value.is_finite()) {
            return None;
        }
        let mut z = 0.0;
        for (weight, feature) in self.weights.iter().zip(features) {
            z += weight * feature;
        }
        let probability = sigmoid(z);
        probability
            .is_finite()
            .then_some(probability.clamp(0.0, 1.0))
    }

    /// Rounded display score in `0..=100`.
    pub fn score(&self, features: &FeatureVector) -> Option<u8> {
        self.probability(features)
            .map(approval::score_from_probability)
    }
}

/// Accumulates approval statistics strictly as verdicts are visited in
/// chronological order. Calling [`FeatureHistory::features`] before
/// [`FeatureHistory::record`] guarantees an example never sees its own label
/// or any later label.
#[derive(Debug, Clone, Default)]
pub struct FeatureHistory {
    stats: ApprovalStats,
}

impl FeatureHistory {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn stats(&self) -> &ApprovalStats {
        &self.stats
    }

    /// Build the evidence history from the latest explicit verdict per post,
    /// optionally excluding one target post's own verdict.
    ///
    /// Serving uses this to keep learned features on the same deduplicated,
    /// self-excluding semantics as training: superseded/reversed decision-log
    /// rows are dropped and the scored post never counts its own label. Input
    /// order does not matter; ordering is derived chronologically.
    pub fn from_labeled_posts(examples: &[LabeledPost], exclude_post_id: Option<i64>) -> Self {
        let mut history = Self::new();
        for example in latest_chronological(examples) {
            if Some(example.post_id) == exclude_post_id {
                continue;
            }
            history.record(&example.metadata, example.approved);
        }
        history
    }

    /// Features for `metadata` using only the verdicts recorded so far.
    pub fn features(&self, metadata: &ApprovalMetadata) -> FeatureVector {
        features_with_stats(&self.stats, metadata)
    }

    /// Record one verdict after its features have been extracted.
    pub fn record(&mut self, metadata: &ApprovalMetadata, approved: bool) {
        increment(&mut self.stats.overall, approved);
        if let Some(author_id) = metadata.author_id {
            increment(self.stats.by_author.entry(author_id).or_default(), approved);
        }
        increment(
            self.stats
                .by_source
                .entry(metadata.source.clone())
                .or_default(),
            approved,
        );
        let mut tags: Vec<&str> = metadata.tags.iter().map(String::as_str).collect();
        tags.sort_unstable();
        tags.dedup();
        for tag in tags {
            if tag.is_empty() {
                continue;
            }
            increment(
                self.stats.by_tag.entry(tag.to_string()).or_default(),
                approved,
            );
        }
    }
}

fn increment(counts: &mut DecisionCounts, approved: bool) {
    if approved {
        counts.approved = counts.approved.saturating_add(1);
    } else {
        counts.rejected = counts.rejected.saturating_add(1);
    }
}

/// Extract the fixed-order feature vector from approval history and metadata.
///
/// The first five features are smoothed approval evidence from `stats`
/// (archive, author, source, weighted effective-tag aggregate, and the complete
/// heuristic probability), each centered on 0.5. The remaining features are
/// metadata indicators/scaled summaries listed in [`FEATURE_NAMES`]. Every
/// numeric feature is bounded so extreme metadata cannot overflow training.
pub fn features_with_stats(stats: &ApprovalStats, metadata: &ApprovalMetadata) -> FeatureVector {
    let signals = metadata.signals();
    let components = approval::heuristic_components(stats, &signals);
    let mut features = [0.0; FEATURE_COUNT];
    features[0] = 1.0;
    features[1] = components.base - 0.5;
    features[2] = components.author - 0.5;
    features[3] = components.source - 0.5;
    features[4] = components.tags - 0.5;
    features[5] = components.probability - 0.5;
    features[6] = f64::from(metadata.rating == Rating::Questionable);
    features[7] = f64::from(metadata.rating == Rating::Explicit);
    features[8] = f64::from(metadata.ai_generated);
    features[9] = metadata.media_count.min(20) as f64 / 20.0;
    features[10] = f64::from(metadata.has_video);
    features[11] = byte_feature(metadata.total_bytes);
    features[12] = metadata.image_dimensions.clamp(0.0, 2.0);
    features[13] = metadata.aspect_ratio.clamp(-1.0, 1.0);
    features[14] = f64::from(metadata.has_title);
    features[15] = f64::from(metadata.has_description);
    features
}

fn byte_feature(bytes: u64) -> f64 {
    const CAP: f64 = 100.0 * 1024.0 * 1024.0;
    ((1.0 + bytes as f64).ln() / (1.0 + CAP).ln()).clamp(0.0, 2.0)
}

fn sigmoid(z: f64) -> f64 {
    if z >= 0.0 {
        1.0 / (1.0 + (-z).exp())
    } else {
        let exp = z.exp();
        exp / (1.0 + exp)
    }
}

fn chronological_key(example: &LabeledPost) -> (DateTime<Utc>, i64, i64) {
    (example.decided_at, example.decision_id, example.post_id)
}

/// Latest verdict per post (defensive dedupe) in ascending chronological order.
fn latest_chronological(examples: &[LabeledPost]) -> Vec<&LabeledPost> {
    let mut latest: BTreeMap<i64, &LabeledPost> = BTreeMap::new();
    for example in examples {
        match latest.get_mut(&example.post_id) {
            Some(current) => {
                let newer = (example.decided_at, example.decision_id)
                    > (current.decided_at, current.decision_id);
                if newer {
                    *current = example;
                }
            }
            None => {
                latest.insert(example.post_id, example);
            }
        }
    }
    let mut ordered: Vec<&LabeledPost> = latest.into_values().collect();
    ordered.sort_by_key(|example| chronological_key(example));
    ordered
}

fn hash_str(hasher: &mut blake3::Hasher, value: &str) {
    hasher.update(&(value.len() as u64).to_le_bytes());
    hasher.update(value.as_bytes());
}

fn hash_metadata(hasher: &mut blake3::Hasher, metadata: &ApprovalMetadata) {
    hasher.update(&[u8::from(metadata.author_id.is_some())]);
    if let Some(author_id) = metadata.author_id {
        hasher.update(&author_id.to_le_bytes());
    }
    hash_str(hasher, &metadata.source);
    let mut tags: Vec<&str> = metadata.tags.iter().map(String::as_str).collect();
    tags.sort_unstable();
    tags.dedup();
    hasher.update(&(tags.len() as u64).to_le_bytes());
    for tag in tags {
        hash_str(hasher, tag);
    }
    hash_str(hasher, metadata.rating.as_str());
    hasher.update(&[
        u8::from(metadata.ai_generated),
        u8::from(metadata.has_video),
        u8::from(metadata.has_title),
        u8::from(metadata.has_description),
    ]);
    hasher.update(&(metadata.media_count as u64).to_le_bytes());
    hasher.update(&metadata.total_bytes.to_le_bytes());
    hasher.update(&metadata.image_dimensions.to_bits().to_le_bytes());
    hasher.update(&metadata.aspect_ratio.to_bits().to_le_bytes());
}

fn fingerprint_ordered(ordered: &[&LabeledPost]) -> String {
    let mut hasher = blake3::Hasher::new();
    hash_str(&mut hasher, "nujijushi-approval-model-v1");
    hash_str(&mut hasher, FEATURE_VERSION);
    for example in ordered {
        hasher.update(&example.post_id.to_le_bytes());
        hasher.update(&example.decision_id.to_le_bytes());
        hash_str(&mut hasher, &example.decided_at.to_rfc3339());
        hasher.update(&[u8::from(example.approved)]);
        hash_metadata(&mut hasher, &example.metadata);
    }
    hasher.finalize().to_hex().to_string()
}

/// Stable content fingerprint of the deduplicated, chronologically ordered
/// labeled examples (including their metadata features and row identity).
pub fn data_fingerprint(examples: &[LabeledPost]) -> String {
    let ordered = latest_chronological(examples);
    fingerprint_ordered(&ordered)
}

/// Model version derived from a data fingerprint.
pub fn version_for_fingerprint(fingerprint: &str) -> String {
    let prefix = &fingerprint[..fingerprint.len().min(12)];
    format!("lr-{FEATURE_VERSION}-{prefix}")
}

fn count_classes<'a>(examples: impl Iterator<Item = &'a LabeledPost>) -> (u64, u64) {
    let mut approved = 0u64;
    let mut rejected = 0u64;
    for example in examples {
        if example.approved {
            approved += 1;
        } else {
            rejected += 1;
        }
    }
    (approved, rejected)
}

fn split_ordered(
    ordered: &[&LabeledPost],
) -> std::result::Result<(DatasetCounts, Vec<PreparedExample>, usize), SplitError> {
    let (labeled_approved, labeled_rejected) = count_classes(ordered.iter().copied());
    let mut counts = DatasetCounts {
        labeled_approved,
        labeled_rejected,
        ..Default::default()
    };
    let labeled = labeled_approved + labeled_rejected;
    let failure = |reason: FallbackReason, counts: DatasetCounts| SplitError { reason, counts };

    if labeled < MIN_TRAINING_POSTS {
        return Err(failure(FallbackReason::NotEnoughLabeledPosts, counts));
    }
    if labeled_approved < MIN_CLASS_POSTS {
        return Err(failure(FallbackReason::NotEnoughApprovedExamples, counts));
    }
    if labeled_rejected < MIN_CLASS_POSTS {
        return Err(failure(FallbackReason::NotEnoughRejectedExamples, counts));
    }

    let n = ordered.len();
    let validation_size = n.div_ceil(5).max(MIN_VALIDATION_POSTS);
    if validation_size == 0 || validation_size >= n {
        return Err(failure(FallbackReason::HoldoutTooSmall, counts));
    }
    let train_len = n - validation_size;
    let (training_approved, training_rejected) =
        count_classes(ordered[..train_len].iter().copied());
    let (validation_approved, validation_rejected) =
        count_classes(ordered[train_len..].iter().copied());
    counts.training_approved = training_approved;
    counts.training_rejected = training_rejected;
    counts.validation_approved = validation_approved;
    counts.validation_rejected = validation_rejected;

    if training_approved == 0 {
        return Err(failure(FallbackReason::TrainingMissingApproved, counts));
    }
    if training_rejected == 0 {
        return Err(failure(FallbackReason::TrainingMissingRejected, counts));
    }
    if validation_approved == 0 {
        return Err(failure(FallbackReason::HoldoutMissingApproved, counts));
    }
    if validation_rejected == 0 {
        return Err(failure(FallbackReason::HoldoutMissingRejected, counts));
    }

    let mut history = FeatureHistory::new();
    let mut prepared = Vec::with_capacity(n);
    // Training rows walk forward through earlier training verdicts only.
    for example in &ordered[..train_len] {
        let features = history.features(&example.metadata);
        let heuristic_probability =
            approval::heuristic_components(history.stats(), &example.metadata.signals())
                .probability;
        prepared.push(PreparedExample {
            post_id: example.post_id,
            approved: example.approved,
            features,
            heuristic_probability,
        });
        history.record(&example.metadata, example.approved);
    }
    // Freeze the holdout evidence at the end of the training prefix: no
    // validation verdict may change any validation feature or baseline row.
    let frozen_history = history;
    for example in &ordered[train_len..] {
        let features = frozen_history.features(&example.metadata);
        let heuristic_probability =
            approval::heuristic_components(frozen_history.stats(), &example.metadata.signals())
                .probability;
        prepared.push(PreparedExample {
            post_id: example.post_id,
            approved: example.approved,
            features,
            heuristic_probability,
        });
    }
    Ok((counts, prepared, train_len))
}

/// Build the chronological walk-forward split without fitting a model.
///
/// The latest verdict per `post_id` wins; examples are sorted by
/// `(decided_at, decision_id, post_id)`. The last `max(10, ceil(20%))` examples
/// are validation. Training rows use only strictly earlier training verdicts;
/// every validation row uses the history frozen at the end of the training
/// prefix, so validation labels never alter any validation feature or
/// heuristic baseline. Fails with the same fallback reasons as training when
/// the minimum counts or split classes are missing.
pub fn chronological_split(
    examples: &[LabeledPost],
) -> std::result::Result<ChronologicalSplit, SplitError> {
    let ordered = latest_chronological(examples);
    let fingerprint = fingerprint_ordered(&ordered);
    let version = version_for_fingerprint(&fingerprint);
    let (counts, prepared, train_len) = split_ordered(&ordered)?;
    let validation = prepared[train_len..].to_vec();
    let train = prepared[..train_len].to_vec();
    Ok(ChronologicalSplit {
        fingerprint,
        version,
        counts,
        train,
        validation,
    })
}

/// Fit the L2-regularized logistic regression weights with deterministic
/// Newton-Raphson iterations on the training rows only.
fn fit_logistic(rows: &[PreparedExample]) -> Option<Vec<f64>> {
    if rows.is_empty() {
        return None;
    }
    let n = rows.len() as f64;
    let mut weights = [0.0f64; FEATURE_COUNT];

    for _ in 0..MAX_TRAINING_ITERATIONS {
        let mut gradient = [0.0f64; FEATURE_COUNT];
        let mut hessian = [[0.0f64; FEATURE_COUNT]; FEATURE_COUNT];
        for row in rows {
            let mut z = 0.0;
            for (weight, feature) in weights.iter().zip(&row.features) {
                z += weight * feature;
            }
            let probability = sigmoid(z);
            let error = probability - f64::from(row.approved);
            let curvature = probability * (1.0 - probability);
            for ((gradient_j, hessian_row), &feature_j) in gradient
                .iter_mut()
                .zip(hessian.iter_mut())
                .zip(row.features.iter())
            {
                *gradient_j += error * feature_j;
                for (slot, &feature_k) in hessian_row.iter_mut().zip(row.features.iter()) {
                    *slot += curvature * feature_j * feature_k;
                }
            }
        }
        for (j, (gradient_j, hessian_row)) in
            gradient.iter_mut().zip(hessian.iter_mut()).enumerate()
        {
            *gradient_j /= n;
            for value in hessian_row.iter_mut() {
                *value /= n;
            }
            let penalty = if j == 0 { 0.0 } else { L2_REGULARIZATION };
            hessian_row[j] += penalty + 1e-9;
        }
        let step = solve_linear(hessian, gradient)?;
        let mut max_step = 0.0f64;
        for (weight, &component) in weights.iter_mut().zip(step.iter()) {
            *weight -= component;
            if !weight.is_finite() {
                return None;
            }
            max_step = max_step.max(component.abs());
        }
        if max_step < TRAINING_TOLERANCE {
            break;
        }
    }
    Some(weights.to_vec())
}

/// Solve a small dense linear system with partial pivoting.
fn solve_linear(
    mut matrix: [[f64; FEATURE_COUNT]; FEATURE_COUNT],
    mut rhs: [f64; FEATURE_COUNT],
) -> Option<[f64; FEATURE_COUNT]> {
    for col in 0..FEATURE_COUNT {
        let mut pivot = col;
        let mut best = matrix[col][col].abs();
        for (row, candidate) in matrix.iter().enumerate().skip(col + 1) {
            let value = candidate[col].abs();
            if value > best {
                best = value;
                pivot = row;
            }
        }
        if !best.is_finite() || best < 1e-12 {
            return None;
        }
        if pivot != col {
            matrix.swap(col, pivot);
            rhs.swap(col, pivot);
        }
        let diagonal = matrix[col][col];
        let (head, tail) = matrix.split_at_mut(col + 1);
        let pivot_row = &head[col];
        let pivot_rhs = rhs[col];
        let (_, rhs_tail) = rhs.split_at_mut(col + 1);
        for (row, rhs_row) in tail.iter_mut().zip(rhs_tail.iter_mut()) {
            let factor = row[col] / diagonal;
            if factor == 0.0 {
                continue;
            }
            row[col] = 0.0;
            for (value, &pivot_value) in row.iter_mut().zip(pivot_row.iter()).skip(col + 1) {
                *value -= factor * pivot_value;
            }
            *rhs_row -= factor * pivot_rhs;
        }
    }
    let mut solution = [0.0f64; FEATURE_COUNT];
    for row in (0..FEATURE_COUNT).rev() {
        let mut sum = rhs[row];
        for (value, &known) in matrix[row].iter().zip(solution.iter()).skip(row + 1) {
            sum -= value * known;
        }
        let diagonal = matrix[row][row];
        if diagonal.abs() < 1e-12 {
            return None;
        }
        solution[row] = sum / diagonal;
    }
    if solution.iter().all(|value| value.is_finite()) {
        Some(solution)
    } else {
        None
    }
}

/// Evaluate log loss, rank AUC (average ranks for ties) and Brier score.
///
/// Probabilities are clamped to `1e-6..=1-1e-6` for log loss. Returns `None`
/// when the slice is empty, lengths differ, any probability is non-finite, or
/// only one class is present (AUC undefined).
pub fn evaluation_metrics(labels: &[bool], probabilities: &[f64]) -> Option<ModelMetrics> {
    if labels.is_empty() || labels.len() != probabilities.len() {
        return None;
    }
    if probabilities.iter().any(|value| !value.is_finite()) {
        return None;
    }
    let n = labels.len() as f64;
    let positives = labels.iter().filter(|&&label| label).count();
    let negatives = labels.len() - positives;
    if positives == 0 || negatives == 0 {
        return None;
    }
    let mut log_loss = 0.0;
    let mut brier = 0.0;
    for (&label, &raw) in labels.iter().zip(probabilities) {
        let p = raw.clamp(1e-6, 1.0 - 1e-6);
        let y = f64::from(label);
        log_loss -= y * p.ln() + (1.0 - y) * (1.0 - p).ln();
        brier += (p - y) * (p - y);
    }
    log_loss /= n;
    brier /= n;

    let mut ranked: Vec<(f64, usize)> = probabilities
        .iter()
        .enumerate()
        .map(|(index, &probability)| (probability, index))
        .collect();
    ranked.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let mut positive_rank_sum = 0.0;
    let mut start = 0usize;
    while start < ranked.len() {
        let mut end = start + 1;
        while end < ranked.len() && ranked[end].0.total_cmp(&ranked[start].0).is_eq() {
            end += 1;
        }
        let average_rank = (start + 1 + end) as f64 / 2.0;
        for entry in &ranked[start..end] {
            if labels[entry.1] {
                positive_rank_sum += average_rank;
            }
        }
        start = end;
    }
    let pos = positives as f64;
    let neg = negatives as f64;
    let auc = ((positive_rank_sum - pos * (pos + 1.0) / 2.0) / (pos * neg)).clamp(0.0, 1.0);

    let metrics = ModelMetrics {
        log_loss,
        auc,
        brier,
    };
    if metrics.log_loss.is_finite() && metrics.auc.is_finite() && metrics.brier.is_finite() {
        Some(metrics)
    } else {
        None
    }
}

fn metrics_for_model(model: &ApprovalModel, examples: &[PreparedExample]) -> Option<ModelMetrics> {
    let labels: Vec<bool> = examples.iter().map(|example| example.approved).collect();
    let mut probabilities = Vec::with_capacity(examples.len());
    for example in examples {
        probabilities.push(model.probability(&example.features)?);
    }
    evaluation_metrics(&labels, &probabilities)
}

fn metrics_for_heuristic(examples: &[PreparedExample]) -> Option<ModelMetrics> {
    let labels: Vec<bool> = examples.iter().map(|example| example.approved).collect();
    let probabilities: Vec<f64> = examples
        .iter()
        .map(|example| example.heuristic_probability)
        .collect();
    evaluation_metrics(&labels, &probabilities)
}

fn promotion_decision(
    model_metrics: &ModelMetrics,
    heuristic_metrics: &ModelMetrics,
) -> (AttemptDecision, Option<FallbackReason>) {
    let better_log_loss = model_metrics.log_loss < heuristic_metrics.log_loss;
    let no_worse_auc = model_metrics.auc >= heuristic_metrics.auc;
    if better_log_loss && no_worse_auc {
        (AttemptDecision::Promoted, None)
    } else {
        let reason = match (better_log_loss, no_worse_auc) {
            (false, false) => FallbackReason::WorseLogLossAndAuc,
            (false, true) => FallbackReason::WorseLogLoss,
            (true, false) => FallbackReason::WorseAuc,
            (true, true) => unreachable!("promotion handled above"),
        };
        (AttemptDecision::Rejected, Some(reason))
    }
}

/// Train a candidate model on the chronological training split and validate it
/// against the heuristic on the holdout.
///
/// This pure entry point always returns a report: insufficient history and
/// invalid splits produce `InsufficientHistory` with a fallback reason and
/// empty weights/metrics; a trained candidate that fails the promotion rule
/// produces `Rejected` with its fit weights and both metric sets; a passing
/// candidate produces `Promoted`. Input order does not matter; latest verdict
/// per post and chronological order are derived deterministically.
pub fn train_and_evaluate(examples: &[LabeledPost]) -> AttemptReport {
    let ordered = latest_chronological(examples);
    let fingerprint = fingerprint_ordered(&ordered);
    let version = version_for_fingerprint(&fingerprint);
    let (counts, prepared, train_len) = match split_ordered(&ordered) {
        Ok(split) => split,
        Err(error) => {
            return AttemptReport {
                fingerprint,
                version,
                decision: AttemptDecision::InsufficientHistory,
                fallback_reason: Some(error.reason),
                weights: Vec::new(),
                counts: error.counts,
                model_metrics: None,
                heuristic_metrics: None,
            };
        }
    };
    let train = &prepared[..train_len];
    let validation = &prepared[train_len..];

    let Some(weights) = fit_logistic(train) else {
        return AttemptReport {
            fingerprint,
            version,
            decision: AttemptDecision::Rejected,
            fallback_reason: Some(FallbackReason::TrainingFailed),
            weights: Vec::new(),
            counts,
            model_metrics: None,
            heuristic_metrics: None,
        };
    };
    let model = ApprovalModel::new(version.clone(), weights.clone());
    let Some(model_metrics) = metrics_for_model(&model, validation) else {
        return AttemptReport {
            fingerprint,
            version,
            decision: AttemptDecision::Rejected,
            fallback_reason: Some(FallbackReason::TrainingFailed),
            weights,
            counts,
            model_metrics: None,
            heuristic_metrics: None,
        };
    };
    let Some(heuristic_metrics) = metrics_for_heuristic(validation) else {
        return AttemptReport {
            fingerprint,
            version,
            decision: AttemptDecision::Rejected,
            fallback_reason: Some(FallbackReason::TrainingFailed),
            weights,
            counts,
            model_metrics: Some(model_metrics),
            heuristic_metrics: None,
        };
    };
    if !model_metrics.is_valid() || !heuristic_metrics.is_valid() {
        return AttemptReport {
            fingerprint,
            version,
            decision: AttemptDecision::Rejected,
            fallback_reason: Some(FallbackReason::TrainingFailed),
            weights,
            counts,
            model_metrics: Some(model_metrics),
            heuristic_metrics: Some(heuristic_metrics),
        };
    }
    let (decision, fallback_reason) = promotion_decision(&model_metrics, &heuristic_metrics);
    AttemptReport {
        fingerprint,
        version,
        decision,
        fallback_reason,
        weights,
        counts,
        model_metrics: Some(model_metrics),
        heuristic_metrics: Some(heuristic_metrics),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use chrono::{Duration, TimeZone};

    use crate::model::{Author, MediaItem};

    fn at(minute: i64) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).single().unwrap() + Duration::minutes(minute)
    }

    fn metadata(media_count: usize) -> ApprovalMetadata {
        ApprovalMetadata {
            author_id: Some(1),
            source: "pixiv".to_string(),
            tags: vec!["common".to_string()],
            rating: Rating::Sfw,
            ai_generated: false,
            media_count,
            has_video: media_count >= 4,
            total_bytes: media_count as u64 * 1000,
            image_dimensions: 0.8,
            aspect_ratio: 0.0,
            has_title: true,
            has_description: false,
        }
    }

    fn example(index: usize, approved: bool, metadata: ApprovalMetadata) -> LabeledPost {
        LabeledPost {
            post_id: index as i64 + 1,
            decision_id: index as i64 + 1,
            decided_at: at(index as i64),
            approved,
            metadata,
        }
    }

    /// Alternating labels with media_count perfectly correlated with approval.
    /// Tags, author and source are constant so the heuristic has ~0.5 AUC.
    fn learnable_dataset(n: usize) -> Vec<LabeledPost> {
        (0..n)
            .map(|index| {
                let approved = index % 2 == 0;
                let metadata = metadata(if approved { 4 } else { 1 });
                example(index, approved, metadata)
            })
            .collect()
    }

    /// The first 80 examples associate high media_count with approval; the
    /// final 20 reverse that association, so the holdout must reject the
    /// candidate trained on the prefix.
    fn drifting_dataset(n: usize) -> Vec<LabeledPost> {
        (0..n)
            .map(|index| {
                // Deterministic pseudo-random labels avoid any alternating or
                // block momentum that earlier history could exploit.
                let approved = (index * 37 + 11) % 101 < 50;
                let media_count = if index < 80 {
                    if approved { 4 } else { 1 }
                } else if approved {
                    1
                } else {
                    4
                };
                example(index, approved, metadata(media_count))
            })
            .collect()
    }

    fn alternating_labels(n: usize) -> Vec<LabeledPost> {
        (0..n)
            .map(|index| example(index, index % 2 == 0, metadata(1)))
            .collect()
    }

    #[test]
    fn feature_names_and_vectors_are_bounded() {
        assert_eq!(FEATURE_COUNT, 16);
        assert_eq!(FEATURE_NAMES[0], "bias");
        assert_eq!(FEATURE_NAMES[15], "has_description");
        let metadata = ApprovalMetadata {
            author_id: Some(7),
            source: "pixiv".to_string(),
            tags: vec!["ai_generated".to_string(), "portrait".to_string()],
            rating: Rating::Explicit,
            ai_generated: true,
            media_count: 100,
            has_video: true,
            total_bytes: u64::MAX,
            image_dimensions: 99.0,
            aspect_ratio: -99.0,
            has_title: true,
            has_description: false,
        };
        let features = features_with_stats(&ApprovalStats::default(), &metadata);
        assert_eq!(features[0], 1.0);
        assert!(features.iter().all(|value| value.is_finite()));
        assert_eq!(features[6], 0.0);
        assert_eq!(features[7], 1.0);
        assert_eq!(features[8], 1.0);
        assert_eq!(features[9], 1.0);
        assert_eq!(features[10], 1.0);
        assert_eq!(features[11], 2.0);
        assert_eq!(features[12], 2.0);
        assert_eq!(features[13], -1.0);
        assert_eq!(features[14], 1.0);
        assert_eq!(features[15], 0.0);
    }

    #[test]
    fn evidence_features_follow_prior_history_only() {
        let history = FeatureHistory::default();
        let empty = history.features(&metadata(1));
        assert_eq!(&empty[1..6], &[0.0, 0.0, 0.0, 0.0, 0.0]);

        let mut history = FeatureHistory::default();
        let meta = metadata(1);
        history.record(&meta, true);
        history.record(&meta, true);
        history.record(&meta, false);
        let features = history.features(&meta);
        // Archive: (2 + 2*0.5) / (3 + 2) = 0.6.
        assert!((features[1] - 0.1).abs() < 1e-12);
        // Author and source shrink the same counts with strength 5 and 4.
        assert!((features[2] - ((2.0 + 5.0 * 0.6) / 8.0 - 0.5)).abs() < 1e-12);
        assert!((features[3] - ((2.0 + 4.0 * 0.6) / 7.0 - 0.5)).abs() < 1e-12);
        assert!(features.iter().all(|value| value.is_finite()));

        // A different unknown author/source/tag starts from the prior base.
        let other = ApprovalMetadata {
            author_id: Some(99),
            source: "twitter".to_string(),
            tags: vec!["unseen".to_string()],
            ..metadata(1)
        };
        let other_features = history.features(&other);
        assert!((other_features[1] - features[1]).abs() < 1e-12);
        assert!((other_features[2] - features[1]).abs() < 1e-12);
        assert!((other_features[3] - features[1]).abs() < 1e-12);
        assert!((other_features[4] - features[1]).abs() < 1e-12);
    }

    #[test]
    fn metadata_from_post_uses_only_metadata_fields() {
        let post = Post {
            id: 5,
            source: "pixiv".to_string(),
            source_id: "p5".to_string(),
            url: None,
            caption_url: None,
            author: Some(Author {
                id: 7,
                source: "pixiv".to_string(),
                source_id: "a7".to_string(),
                name: Some("Artist".to_string()),
                handle: None,
                url: None,
                blocked: false,
                credit: None,
            }),
            title: Some("  title ".to_string()),
            description: Some("   ".to_string()),
            rating: Rating::Questionable,
            posted_at: None,
            imported_at: at(0),
            nsfw_override: None,
            state: crate::model::PostState::New,
            notes: None,
            tags: vec![
                "portrait".to_string(),
                "ai_generated".to_string(),
                "portrait".to_string(),
                String::new(),
            ],
            media: vec![
                MediaItem {
                    id: 1,
                    post_id: 5,
                    ordinal: 0,
                    blob_hash: "a".to_string(),
                    ext: "png".to_string(),
                    mime: Some("image/png".to_string()),
                    width: Some(4096),
                    height: Some(2048),
                    bytes: 300,
                    is_video: false,
                    poster_hash: None,
                    sensitive: false,
                    meta_json: None,
                },
                MediaItem {
                    id: 2,
                    post_id: 5,
                    ordinal: 1,
                    blob_hash: "b".to_string(),
                    ext: "mp4".to_string(),
                    mime: Some("video/mp4".to_string()),
                    width: Some(1),
                    height: Some(1),
                    bytes: 500,
                    is_video: true,
                    poster_hash: None,
                    sensitive: false,
                    meta_json: None,
                },
            ],
        };
        let metadata = ApprovalMetadata::from_post(&post);
        assert_eq!(metadata.author_id, Some(7));
        assert_eq!(metadata.tags, ["ai_generated", "portrait"]);
        assert!(metadata.ai_generated);
        assert_eq!(metadata.media_count, 2);
        assert!(metadata.has_video);
        assert_eq!(metadata.total_bytes, 800);
        assert!(metadata.has_title);
        assert!(!metadata.has_description);
        assert!((metadata.aspect_ratio - 0.5).abs() < 1e-12);
        assert!(metadata.image_dimensions > 0.0 && metadata.image_dimensions <= 2.0);
        let features = features_with_stats(&ApprovalStats::default(), &metadata);
        assert_eq!(features[6], 1.0);
        assert_eq!(features[7], 0.0);
        assert_eq!(features[8], 1.0);
        assert_eq!(features[9], 0.1);
        assert_eq!(features[10], 1.0);
        assert_eq!(features[13], 0.5);
        assert_eq!(features[14], 1.0);
        assert_eq!(features[15], 0.0);
    }

    #[test]
    fn chronological_split_places_latest_twenty_percent_in_validation() {
        for (n, expected_validation) in [(60usize, 12usize), (61, 13), (100, 20)] {
            let split = chronological_split(&alternating_labels(n)).unwrap();
            assert_eq!(split.validation.len(), expected_validation);
            assert_eq!(split.train.len(), n - expected_validation);
            assert!(
                split.train.iter().map(|row| row.post_id).max().unwrap()
                    < split
                        .validation
                        .iter()
                        .map(|row| row.post_id)
                        .min()
                        .unwrap()
            );
            let counts = split.counts;
            assert_eq!(
                counts.training_approved
                    + counts.training_rejected
                    + counts.validation_approved
                    + counts.validation_rejected,
                n as u64
            );
            assert_eq!(counts.labeled_total(), n as u64);
            assert!(split.validation.len() >= MIN_VALIDATION_POSTS);
        }
    }

    #[test]
    fn minimum_history_and_class_balance_gate_training() {
        let insufficient = train_and_evaluate(&alternating_labels(59));
        assert_eq!(insufficient.decision, AttemptDecision::InsufficientHistory);
        assert_eq!(
            insufficient.fallback_reason,
            Some(FallbackReason::NotEnoughLabeledPosts)
        );
        assert!(insufficient.weights.is_empty());
        assert!(insufficient.model_metrics.is_none());

        let few_approved: Vec<LabeledPost> = (0..60)
            .map(|index| example(index, index < 5, metadata(1)))
            .collect();
        let report = train_and_evaluate(&few_approved);
        assert_eq!(report.decision, AttemptDecision::InsufficientHistory);
        assert_eq!(
            report.fallback_reason,
            Some(FallbackReason::NotEnoughApprovedExamples)
        );
        assert_eq!(report.counts.labeled_approved, 5);
        assert_eq!(report.counts.labeled_rejected, 55);

        let few_rejected: Vec<LabeledPost> = (0..60)
            .map(|index| example(index, index >= 5, metadata(1)))
            .collect();
        let report = train_and_evaluate(&few_rejected);
        assert_eq!(report.decision, AttemptDecision::InsufficientHistory);
        assert_eq!(
            report.fallback_reason,
            Some(FallbackReason::NotEnoughRejectedExamples)
        );
    }

    #[test]
    fn both_chronological_splits_need_both_classes() {
        // 60 examples -> 48 train, 12 validation.
        let train_missing_approved: Vec<LabeledPost> = (0..60)
            .map(|index| example(index, index >= 48, metadata(1)))
            .collect();
        let report = train_and_evaluate(&train_missing_approved);
        assert_eq!(report.decision, AttemptDecision::InsufficientHistory);
        assert_eq!(
            report.fallback_reason,
            Some(FallbackReason::TrainingMissingApproved)
        );
        assert_eq!(report.counts.training_approved, 0);
        assert_eq!(report.counts.validation_approved, 12);
        assert_eq!(report.counts.labeled_approved, 12);
        assert_eq!(report.counts.labeled_rejected, 48);

        let train_missing_rejected: Vec<LabeledPost> = (0..60)
            .map(|index| example(index, index < 48, metadata(1)))
            .collect();
        let report = train_and_evaluate(&train_missing_rejected);
        assert_eq!(
            report.fallback_reason,
            Some(FallbackReason::TrainingMissingRejected)
        );
        assert_eq!(report.counts.validation_rejected, 12);

        let holdout_missing_approved: Vec<LabeledPost> = (0..60)
            .map(|index| example(index, index < 40, metadata(1)))
            .collect();
        let report = train_and_evaluate(&holdout_missing_approved);
        assert_eq!(
            report.fallback_reason,
            Some(FallbackReason::HoldoutMissingApproved)
        );
        assert_eq!(report.counts.training_approved, 40);
        assert_eq!(report.counts.validation_approved, 0);
        assert_eq!(report.counts.validation_rejected, 12);

        let holdout_missing_rejected: Vec<LabeledPost> = (0..60)
            .map(|index| example(index, !(10..48).contains(&index), metadata(1)))
            .collect();
        let report = train_and_evaluate(&holdout_missing_rejected);
        assert_eq!(
            report.fallback_reason,
            Some(FallbackReason::HoldoutMissingRejected)
        );
        assert_eq!(report.counts.training_approved, 10);
        assert_eq!(report.counts.validation_rejected, 0);
    }

    #[test]
    fn own_and_future_labels_never_change_an_examples_features() {
        let baseline = alternating_labels(60);
        let split = chronological_split(&baseline).unwrap();

        let mut own_changed = baseline.clone();
        own_changed[5].approved = !own_changed[5].approved;
        let changed_split = chronological_split(&own_changed).unwrap();
        assert_eq!(split.train[5].features, changed_split.train[5].features);
        assert_eq!(
            split.train[5].heuristic_probability,
            changed_split.train[5].heuristic_probability
        );
        // A later example may legitimately use the corrected earlier verdict.
        assert_ne!(split.train[10].features, changed_split.train[10].features);

        // A validation example's own label does not enter its own features,
        // and flipping a later verdict leaves the earlier validation row alone.
        let mut validation_changed = baseline.clone();
        let last = validation_changed.len() - 1;
        validation_changed[last].approved = !validation_changed[last].approved;
        let changed_split = chronological_split(&validation_changed).unwrap();
        let validation_index = last - split.train.len();
        assert_eq!(
            split.validation[validation_index].features,
            changed_split.validation[validation_index].features
        );
        assert_eq!(
            split.validation[0].features,
            changed_split.validation[0].features
        );
        assert_eq!(
            split.validation[0].heuristic_probability,
            changed_split.validation[0].heuristic_probability
        );
    }

    #[test]
    fn validation_features_are_frozen_at_the_training_prefix() {
        let baseline = alternating_labels(60);
        let split = chronological_split(&baseline).unwrap();
        assert_eq!(split.train.len(), 48);
        assert_eq!(split.validation.len(), 12);
        let validation_start = split.train.len();

        // Flipping an earlier validation verdict must not alter any validation
        // row, including later rows and heuristic probabilities.
        let mut earlier_flipped = baseline.clone();
        earlier_flipped[validation_start].approved = !earlier_flipped[validation_start].approved;
        let changed = chronological_split(&earlier_flipped).unwrap();
        for (before, after) in split.validation.iter().zip(&changed.validation) {
            assert_eq!(before.post_id, after.post_id);
            assert_eq!(before.features, after.features);
            assert_eq!(before.heuristic_probability, after.heuristic_probability);
        }

        // Flipping every validation label changes the holdout targets but no
        // feature vector or heuristic baseline.
        let mut all_validation_flipped = baseline.clone();
        for example in &mut all_validation_flipped[validation_start..] {
            example.approved = !example.approved;
        }
        let changed_all = chronological_split(&all_validation_flipped).unwrap();
        for (before, after) in split.validation.iter().zip(&changed_all.validation) {
            assert_eq!(before.features, after.features);
            assert_eq!(before.heuristic_probability, after.heuristic_probability);
            assert_eq!(after.approved, !before.approved);
        }

        // Flipping a training label still legitimately changes the frozen
        // evidence used by validation rows.
        let mut training_flipped = baseline.clone();
        training_flipped[5].approved = !training_flipped[5].approved;
        let changed_training = chronological_split(&training_flipped).unwrap();
        assert_ne!(
            split.validation[0].features,
            changed_training.validation[0].features
        );
        assert_ne!(
            split.validation[0].heuristic_probability,
            changed_training.validation[0].heuristic_probability
        );
    }

    #[test]
    fn validation_labels_never_influence_trained_weights() {
        let baseline = learnable_dataset(100);
        let mut flipped = baseline.clone();
        for example in &mut flipped[80..] {
            example.approved = !example.approved;
        }
        let one = train_and_evaluate(&baseline);
        let two = train_and_evaluate(&flipped);
        assert_eq!(one.weights, two.weights);
        assert_ne!(one.fingerprint, two.fingerprint);
        assert_ne!(one.model_metrics, two.model_metrics);
        assert_eq!(one.decision, AttemptDecision::Promoted);
        assert_eq!(two.decision, AttemptDecision::Rejected);
    }

    #[test]
    fn flat_dataset_meets_chronological_holdout() {
        let mut examples = vec![
            example(0, true, metadata(4)),
            example(1, false, metadata(1)),
        ];
        examples.extend(learnable_dataset(100).into_iter().skip(2));
        assert_eq!(examples.len(), 100);
        let split = chronological_split(&examples).unwrap();
        assert_eq!(split.train.len(), 80);
        assert_eq!(split.validation.len(), 20);
    }

    #[test]
    fn training_is_deterministic_and_order_independent() {
        let dataset = learnable_dataset(100);
        let first = train_and_evaluate(&dataset);
        let second = train_and_evaluate(&dataset);
        assert_eq!(first, second);
        assert_eq!(first.decision, AttemptDecision::Promoted);
        assert!(first.fallback_reason.is_none());
        assert_eq!(first.weights.len(), FEATURE_COUNT);
        assert!(first.weights.iter().all(|weight| weight.is_finite()));
        let model_metrics = first.model_metrics.unwrap();
        let heuristic_metrics = first.heuristic_metrics.unwrap();
        assert!(model_metrics.is_valid() && heuristic_metrics.is_valid());
        assert!(model_metrics.log_loss < heuristic_metrics.log_loss);
        assert!(model_metrics.auc >= heuristic_metrics.auc);
        assert_eq!(first.counts.labeled_total(), 100);
        assert_eq!(
            first.counts.training_approved + first.counts.training_rejected,
            80
        );
        assert_eq!(
            first.counts.validation_approved + first.counts.validation_rejected,
            20
        );
        assert!(first.version.starts_with("lr-v1-"));
        assert_eq!(first.fingerprint.len(), 64);

        let mut reversed = dataset.clone();
        reversed.reverse();
        let third = train_and_evaluate(&reversed);
        assert_eq!(first, third);
        assert_eq!(data_fingerprint(&dataset), data_fingerprint(&reversed));

        let model = first.model().unwrap();
        let features = features_with_stats(&ApprovalStats::default(), &metadata(4));
        let high = model.probability(&features).unwrap();
        let low = model
            .probability(&features_with_stats(
                &ApprovalStats::default(),
                &metadata(1),
            ))
            .unwrap();
        assert!(high > low);
        assert!((0.0..=1.0).contains(&high));
        assert!((0.0..=1.0).contains(&low));
        assert!(model.score(&features).unwrap() <= 100);
    }

    #[test]
    fn drifting_candidate_is_rejected_with_worse_metrics() {
        let report = train_and_evaluate(&drifting_dataset(100));
        assert_eq!(report.decision, AttemptDecision::Rejected);
        assert_eq!(
            report.fallback_reason,
            Some(FallbackReason::WorseLogLossAndAuc)
        );
        assert_eq!(report.weights.len(), FEATURE_COUNT);
        let model_metrics = report.model_metrics.unwrap();
        let heuristic_metrics = report.heuristic_metrics.unwrap();
        assert!(model_metrics.log_loss >= heuristic_metrics.log_loss);
        assert!(model_metrics.auc < heuristic_metrics.auc);
        assert!(report.counts.validation_approved > 0);
        assert!(report.counts.validation_rejected > 0);
    }

    #[test]
    fn promotion_requires_lower_log_loss_and_no_worse_auc() {
        let metrics = |log_loss: f64, auc: f64| ModelMetrics {
            log_loss,
            auc,
            brier: 0.2,
        };
        assert_eq!(
            promotion_decision(&metrics(0.5, 0.8), &metrics(0.6, 0.8)),
            (AttemptDecision::Promoted, None)
        );
        assert_eq!(
            promotion_decision(&metrics(0.6, 0.9), &metrics(0.6, 0.8)),
            (
                AttemptDecision::Rejected,
                Some(FallbackReason::WorseLogLoss)
            )
        );
        assert_eq!(
            promotion_decision(&metrics(0.5, 0.79), &metrics(0.6, 0.8)),
            (AttemptDecision::Rejected, Some(FallbackReason::WorseAuc))
        );
        assert_eq!(
            promotion_decision(&metrics(0.7, 0.7), &metrics(0.6, 0.8)),
            (
                AttemptDecision::Rejected,
                Some(FallbackReason::WorseLogLossAndAuc)
            )
        );
    }

    #[test]
    fn metrics_handle_ties_and_reject_degenerate_inputs() {
        let perfect =
            evaluation_metrics(&[true, false, true, false], &[0.9, 0.1, 0.8, 0.2]).unwrap();
        assert_eq!(perfect.auc, 1.0);
        assert!(perfect.brier < 0.05);
        assert!(perfect.log_loss < 0.3);

        let inverted =
            evaluation_metrics(&[true, false, true, false], &[0.1, 0.9, 0.2, 0.8]).unwrap();
        assert_eq!(inverted.auc, 0.0);

        let tied = evaluation_metrics(&[true, false, true, false], &[0.5, 0.5, 0.5, 0.5]).unwrap();
        assert_eq!(tied.auc, 0.5);
        assert!((tied.log_loss - 2.0f64.ln()).abs() < 1e-12);
        assert!((tied.brier - 0.25).abs() < 1e-12);

        let with_tie =
            evaluation_metrics(&[true, false, true, false], &[1.0, 0.5, 0.5, 0.0]).unwrap();
        // Positive ranks: 4 and (2+3)/2=2.5; AUC = (6.5 - 3) / 4 = 0.875.
        assert!((with_tie.auc - 0.875).abs() < 1e-12);

        assert!(evaluation_metrics(&[true], &[0.5]).is_none());
        assert!(evaluation_metrics(&[], &[]).is_none());
        assert!(evaluation_metrics(&[true, false], &[0.5]).is_none());
        assert!(evaluation_metrics(&[true, false], &[f64::NAN, 0.5]).is_none());
    }

    #[test]
    fn extreme_metadata_and_invalid_models_stay_bounded() {
        let mut dataset = learnable_dataset(80);
        for (index, example) in dataset.iter_mut().enumerate() {
            if index % 3 == 0 {
                example.metadata.total_bytes = u64::MAX;
                example.metadata.image_dimensions = 99.0;
                example.metadata.aspect_ratio = -99.0;
                example.metadata.media_count = usize::MAX;
            }
        }
        let report = train_and_evaluate(&dataset);
        assert_ne!(report.decision, AttemptDecision::Rejected);
        assert!(report.weights.iter().all(|weight| weight.is_finite()));
        if let Some(model) = report.model() {
            let features = features_with_stats(&ApprovalStats::default(), &metadata(100));
            let probability = model.probability(&features).unwrap();
            assert!(probability.is_finite());
            assert!((0.0..=1.0).contains(&probability));
            let score = model.score(&features).unwrap();
            assert!(score <= 100);
        }
        let mut metrics = report.model_metrics.unwrap();
        assert!(metrics.is_valid());
        metrics.auc = f64::NAN;
        assert!(!metrics.is_valid());

        assert!(
            ApprovalModel::new("bad".to_string(), vec![0.0; FEATURE_COUNT - 1])
                .probability(&[0.0; FEATURE_COUNT])
                .is_none()
        );
        let mut weights = vec![1.0; FEATURE_COUNT];
        weights[3] = f64::NAN;
        assert!(
            ApprovalModel::new("bad".to_string(), weights)
                .probability(&[0.0; FEATURE_COUNT])
                .is_none()
        );
        let huge = vec![f64::MAX; FEATURE_COUNT];
        let extreme = ApprovalModel::new("huge".to_string(), huge)
            .probability(&[1.0; FEATURE_COUNT])
            .unwrap();
        assert!((0.0..=1.0).contains(&extreme));
    }

    #[test]
    fn superseded_and_non_latest_rows_are_deduplicated() {
        let dataset = alternating_labels(60);
        let base_fingerprint = data_fingerprint(&dataset);
        let base_report = train_and_evaluate(&dataset);

        // An older, opposite verdict for post 1 (decision id 0, earlier time)
        // must neither count nor affect ordering/fingerprint.
        let mut with_old = dataset.clone();
        with_old.push(LabeledPost {
            post_id: 1,
            decision_id: 0,
            decided_at: at(-10),
            approved: !dataset[0].approved,
            metadata: dataset[0].metadata.clone(),
        });
        // A duplicate with the same timestamp but lower id is also superseded.
        with_old.push(LabeledPost {
            post_id: 2,
            decision_id: 1,
            decided_at: dataset[1].decided_at,
            approved: !dataset[1].approved,
            metadata: dataset[1].metadata.clone(),
        });
        assert_eq!(data_fingerprint(&with_old), base_fingerprint);
        assert_eq!(train_and_evaluate(&with_old), base_report);

        // Metadata changes alter the fingerprint.
        let mut changed = dataset.clone();
        changed[0].metadata.has_title = false;
        assert_ne!(data_fingerprint(&changed), base_fingerprint);
        assert_ne!(
            version_for_fingerprint(&data_fingerprint(&changed)),
            base_report.version
        );
    }

    #[test]
    fn fallback_reason_codes_are_stable() {
        assert_eq!(
            FallbackReason::NotEnoughLabeledPosts.as_str(),
            "not_enough_labeled_posts"
        );
        assert_eq!(
            FallbackReason::WorseLogLossAndAuc.as_str(),
            "worse_log_loss_and_auc"
        );
        assert_eq!(
            FallbackReason::HoldoutMissingRejected.as_str(),
            "holdout_missing_rejected"
        );
        assert!(FallbackReason::NotEnoughApprovedExamples.is_minimum_history());
        assert!(!FallbackReason::WorseAuc.is_minimum_history());
        assert_eq!(AttemptDecision::Promoted.as_str(), "promoted");
        assert_eq!(
            AttemptDecision::InsufficientHistory.as_str(),
            "insufficient_history"
        );
    }
}
