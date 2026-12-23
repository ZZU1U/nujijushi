//! Pure approval-likelihood scoring from recorded review decisions.
//!
//! This module turns aggregate approve/reject history and post signals into a
//! deterministic 0–100 estimate with a sample size. It never changes post state.
//!
//! The estimate blends four approval-rate views:
//!
//! * the archive-wide base rate, smoothed with a Beta(1, 1) prior,
//! * the author's approval rate, shrunk toward that base rate,
//! * the source's approval rate, shrunk toward that base rate,
//! * the averaged deviation of the post's effective tags from that base rate.
//!
//! Every rate is pulled toward the base when its sample is small, and a tag's
//! evidence counts less the more decisions touch it: a ubiquitous tag such as
//! `1girl` carries little discriminating information, so it cannot drown out a
//! rarer tag's signal. Optional rating and AI-generated flags apply small fixed
//! nudges. Fewer than [`MIN_SAMPLE_SIZE`] recorded decisions yield no estimate.

use std::collections::HashMap;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::model::{Post, PostCard, Rating};

/// Fewer recorded decisions than this are too noisy to show an estimate.
pub const MIN_SAMPLE_SIZE: u64 = 10;

/// Pseudo-count strength for the archive-wide Beta(1, 1) prior.
const GLOBAL_PRIOR_STRENGTH: f64 = 2.0;
/// Pseudo-count strength for shrinking an author's rate toward the base rate.
const AUTHOR_PRIOR_STRENGTH: f64 = 5.0;
/// Pseudo-count strength for shrinking a source's rate toward the base rate.
const SOURCE_PRIOR_STRENGTH: f64 = 4.0;
/// Pseudo-count strength for shrinking a tag's rate toward the base rate.
const TAG_PRIOR_STRENGTH: f64 = 8.0;
/// Tag support at which a tag's evidence keeps half of its weight.
const TAG_COMMON_SUPPORT: f64 = 20.0;
/// Neutral damping weight for the averaged tag evidence (one pseudo-tag).
const TAG_NEUTRAL_WEIGHT: f64 = 1.0;

/// Blend weights for the four rate components (they sum to 1).
const WEIGHT_GLOBAL: f64 = 0.25;
const WEIGHT_AUTHOR: f64 = 0.35;
const WEIGHT_SOURCE: f64 = 0.20;
const WEIGHT_TAGS: f64 = 0.20;

/// Small fixed prior adjustments for optional post signals (fractions of 1).
const QUESTIONABLE_NUDGE: f64 = -0.015;
const EXPLICIT_NUDGE: f64 = -0.04;
const AI_GENERATED_NUDGE: f64 = -0.03;

/// Approved/rejected tallies for one slice of review history.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct DecisionCounts {
    pub approved: u64,
    pub rejected: u64,
}

impl DecisionCounts {
    pub const fn new(approved: u64, rejected: u64) -> Self {
        Self { approved, rejected }
    }

    pub const fn total(self) -> u64 {
        self.approved.saturating_add(self.rejected)
    }
}

/// Aggregate review history loaded once from the decision log.
///
/// Per-author entries are keyed by `posts.author_id`, per-source entries by
/// `posts.source`, and per-tag entries by the effective tag name (active tags
/// resolved through the artist/source/manual views). Posts without an author
/// do not contribute to any author bucket.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApprovalStats {
    pub overall: DecisionCounts,
    pub by_author: HashMap<i64, DecisionCounts>,
    pub by_source: HashMap<String, DecisionCounts>,
    pub by_tag: HashMap<String, DecisionCounts>,
}

impl ApprovalStats {
    /// Number of recorded decisions behind the estimate.
    pub fn sample_size(&self) -> u64 {
        self.overall.total()
    }

    /// Whether there are enough recorded decisions to score a post.
    pub fn has_enough_history(&self) -> bool {
        self.sample_size() >= MIN_SAMPLE_SIZE
    }

    pub fn author_counts(&self, author_id: i64) -> DecisionCounts {
        self.by_author.get(&author_id).copied().unwrap_or_default()
    }

    pub fn source_counts(&self, source: &str) -> DecisionCounts {
        self.by_source.get(source).copied().unwrap_or_default()
    }

    pub fn tag_counts(&self, tag: &str) -> DecisionCounts {
        self.by_tag.get(tag).copied().unwrap_or_default()
    }
}

/// The post-specific attributes used to pick the relevant history slices.
///
/// `author_id`, `rating`, and `ai_generated` are optional: a missing author or
/// flag simply contributes no extra evidence. `tags` are the post's effective
/// active tags (the same names stored in `tags.name`).
#[derive(Debug, Clone, Copy)]
pub struct PostSignals<'a> {
    pub author_id: Option<i64>,
    pub source: &'a str,
    pub tags: &'a [String],
    pub rating: Option<Rating>,
    pub ai_generated: Option<bool>,
}

impl<'a> PostSignals<'a> {
    /// Signals for a post known only by author and source (e.g. a grid card).
    pub fn new(author_id: Option<i64>, source: &'a str) -> Self {
        Self {
            author_id,
            source,
            tags: &[],
            rating: None,
            ai_generated: None,
        }
    }

    pub fn with_tags(mut self, tags: &'a [String]) -> Self {
        self.tags = tags;
        self
    }

    pub fn with_rating(mut self, rating: Option<Rating>) -> Self {
        self.rating = rating;
        self
    }

    pub fn with_ai_generated(mut self, flag: Option<bool>) -> Self {
        self.ai_generated = flag;
        self
    }

    /// Signals from a full post (effective tags and rating included).
    pub fn from_post(post: &'a Post) -> Self {
        Self {
            author_id: post.author.as_ref().map(|author| author.id),
            source: &post.source,
            tags: &post.tags,
            rating: Some(post.rating),
            ai_generated: None,
        }
    }

    /// Signals from a grid card, which carries author and source only.
    pub fn from_card(card: &'a PostCard) -> Self {
        Self::new(card.author_id, &card.source)
    }
}

/// Coarse human-readable band derived from the numeric score.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalLabel {
    Unlikely,
    LeaningUnlikely,
    Uncertain,
    LeaningLikely,
    Likely,
}

impl ApprovalLabel {
    pub const fn from_score(score: u8) -> Self {
        match score {
            0..=24 => Self::Unlikely,
            25..=40 => Self::LeaningUnlikely,
            41..=59 => Self::Uncertain,
            60..=74 => Self::LeaningLikely,
            _ => Self::Likely,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unlikely => "unlikely",
            Self::LeaningUnlikely => "leaning_unlikely",
            Self::Uncertain => "uncertain",
            Self::LeaningLikely => "leaning_likely",
            Self::Likely => "likely",
        }
    }

    /// Sentence-case text suitable for a UI label.
    pub const fn describe(self) -> &'static str {
        match self {
            Self::Unlikely => "Unlikely",
            Self::LeaningUnlikely => "Leaning unlikely",
            Self::Uncertain => "Uncertain",
            Self::LeaningLikely => "Leaning likely",
            Self::Likely => "Likely",
        }
    }
}

impl fmt::Display for ApprovalLabel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A deterministic approval-likelihood estimate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ApprovalLikelihood {
    /// Rounded likelihood in `0..=100`.
    pub score: u8,
    /// Total recorded review decisions behind the estimate.
    pub sample_size: u64,
    /// Coarse band derived from `score`; clients may show or ignore it.
    pub label: ApprovalLabel,
}

/// Where an approval estimate came from: the cold-start heuristic or a
/// promoted, chronologically validated learned model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ApprovalSource {
    Heuristic,
    Learned,
}

impl ApprovalSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Heuristic => "heuristic",
            Self::Learned => "learned",
        }
    }
}

impl fmt::Display for ApprovalSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The score payload used by API and UI consumers.
///
/// `probability` is the unrounded ranking value in `0..=1` (the learned
/// sigmoid probability, or the raw heuristic rate). `score` is the rounded
/// `0..=100` display value and `label` is derived from it. Learned estimates
/// carry the promoted model version and use the model's persisted
/// training-plus-validation example count as `sample_size`; heuristic estimates
/// keep the existing decision-log sample size and have no model version.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApprovalEstimate {
    pub score: u8,
    pub probability: f64,
    pub sample_size: u64,
    pub label: ApprovalLabel,
    pub source: ApprovalSource,
    pub model_version: Option<String>,
}

impl ApprovalEstimate {
    /// Build a heuristic estimate from the existing likelihood calculation.
    pub fn heuristic(likelihood: ApprovalLikelihood, probability: f64) -> Self {
        Self {
            score: likelihood.score,
            probability: clamp_probability(probability),
            sample_size: likelihood.sample_size,
            label: likelihood.label,
            source: ApprovalSource::Heuristic,
            model_version: None,
        }
    }

    /// Build a learned estimate from a validated model prediction.
    pub fn learned(probability: f64, sample_size: u64, model_version: String) -> Self {
        let probability = clamp_probability(probability);
        let score = score_from_probability(probability);
        Self {
            score,
            probability,
            sample_size,
            label: ApprovalLabel::from_score(score),
            source: ApprovalSource::Learned,
            model_version: Some(model_version),
        }
    }
}

fn clamp_probability(probability: f64) -> f64 {
    if probability.is_finite() {
        probability.clamp(0.0, 1.0)
    } else {
        0.5
    }
}

/// Round a probability in `0..=1` to the display score in `0..=100`.
pub fn score_from_probability(probability: f64) -> u8 {
    let probability = clamp_probability(probability);
    (probability * 100.0).round().clamp(0.0, 100.0) as u8
}

/// The individual smoothed rates behind one heuristic calculation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HeuristicComponents {
    pub base: f64,
    pub author: f64,
    pub source: f64,
    pub tags: f64,
    pub probability: f64,
}

/// Score a post from aggregate review history and its own signals.
///
/// Returns `None` when the log has fewer than [`MIN_SAMPLE_SIZE`] decisions.
/// The function is pure and deterministic: equal inputs always produce the same
/// estimate, tag order does not matter, and no state is read or changed.
pub fn score(stats: &ApprovalStats, signals: &PostSignals<'_>) -> Option<ApprovalLikelihood> {
    let sample_size = stats.sample_size();
    if sample_size < MIN_SAMPLE_SIZE {
        return None;
    }
    let probability = heuristic_components(stats, signals).probability;
    let score = score_from_probability(probability);
    Some(ApprovalLikelihood {
        score,
        sample_size,
        label: ApprovalLabel::from_score(score),
    })
}

/// Compute the four smoothed evidence rates and final heuristic probability.
///
/// This is the same arithmetic as [`score`] without the minimum-history guard,
/// exposed so the learned model can use the prior-only components as features
/// and evaluate the heuristic baseline on the same examples. `probability`
/// includes the optional rating/AI nudges and is clamped to `0..=1`.
pub fn heuristic_components(
    stats: &ApprovalStats,
    signals: &PostSignals<'_>,
) -> HeuristicComponents {
    let base = smoothed_rate(stats.overall, 0.5, GLOBAL_PRIOR_STRENGTH);

    let author_rate = signals
        .author_id
        .map(|id| stats.author_counts(id))
        .filter(|counts| counts.total() > 0)
        .map(|counts| smoothed_rate(counts, base, AUTHOR_PRIOR_STRENGTH))
        .unwrap_or(base);

    let source_rate = {
        let counts = stats.source_counts(signals.source);
        if counts.total() == 0 {
            base
        } else {
            smoothed_rate(counts, base, SOURCE_PRIOR_STRENGTH)
        }
    };

    let tags_rate = tag_component(stats, signals.tags, base);

    let mut rate = WEIGHT_GLOBAL * base
        + WEIGHT_AUTHOR * author_rate
        + WEIGHT_SOURCE * source_rate
        + WEIGHT_TAGS * tags_rate;

    if let Some(rating) = signals.rating {
        rate += match rating {
            Rating::Sfw => 0.0,
            Rating::Questionable => QUESTIONABLE_NUDGE,
            Rating::Explicit => EXPLICIT_NUDGE,
        };
    }
    // An explicit AI flag adds a small nudge unless the effective tags already
    // include the canonical tag whose history is in the tag component.
    if signals.ai_generated == Some(true) && !signals.tags.iter().any(|tag| tag == "ai_generated") {
        rate += AI_GENERATED_NUDGE;
    }

    HeuristicComponents {
        base,
        author: author_rate,
        source: source_rate,
        tags: tags_rate,
        probability: rate.clamp(0.0, 1.0),
    }
}

/// Shrink `counts` toward `target` with `strength` pseudo-observations.
fn smoothed_rate(counts: DecisionCounts, target: f64, strength: f64) -> f64 {
    let total = counts.total() as f64;
    let approved = counts.approved as f64;
    ((approved + strength * target) / (total + strength)).clamp(0.0, 1.0)
}

/// Average per-tag evidence above/below the base rate.
///
/// Each tag's rate is shrunk toward `base` (neutral evidence = zero deviation)
/// and weighted by `1 / (1 + support / TAG_COMMON_SUPPORT)`, so tags with large
/// support influence the average less. The weighted evidence is divided by the
/// tag weights plus one neutral pseudo-tag weight, damping even a lone tag's
/// deviation toward neutral. Tags without history are ignored rather than
/// diluting real evidence, and the tag list is sorted and deduplicated so the
/// result does not depend on input order.
fn tag_component(stats: &ApprovalStats, tags: &[String], base: f64) -> f64 {
    let mut names: Vec<&str> = tags
        .iter()
        .map(String::as_str)
        .filter(|name| !name.is_empty())
        .collect();
    names.sort_unstable();
    names.dedup();

    let mut weighted_evidence = 0.0;
    let mut total_weight = 0.0;
    for name in names {
        let counts = stats.tag_counts(name);
        let support = counts.total();
        if support == 0 {
            continue;
        }
        let rate = smoothed_rate(counts, base, TAG_PRIOR_STRENGTH);
        let weight = 1.0 / (1.0 + support as f64 / TAG_COMMON_SUPPORT);
        weighted_evidence += weight * (rate - base);
        total_weight += weight;
    }
    if total_weight == 0.0 {
        base
    } else {
        (base + weighted_evidence / (total_weight + TAG_NEUTRAL_WEIGHT)).clamp(0.0, 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stats(approved: u64, rejected: u64) -> ApprovalStats {
        ApprovalStats {
            overall: DecisionCounts::new(approved, rejected),
            ..Default::default()
        }
    }

    fn score_with(stats: &ApprovalStats, signals: &PostSignals<'_>) -> ApprovalLikelihood {
        score(stats, signals).expect("enough history to score")
    }

    #[test]
    fn empty_and_sparse_history_returns_none() {
        assert_eq!(
            score(&ApprovalStats::default(), &PostSignals::new(None, "pixiv")),
            None
        );
        let nine = stats(9, 0);
        assert_eq!(score(&nine, &PostSignals::new(Some(1), "pixiv")), None);
        let ten = stats(10, 0);
        assert!(score(&ten, &PostSignals::new(Some(1), "pixiv")).is_some());
    }

    #[test]
    fn sample_size_is_total_logged_decisions() {
        let estimate = score_with(&stats(8, 4), &PostSignals::new(None, "pixiv"));
        assert_eq!(estimate.sample_size, 12);
        assert_eq!(estimate.label, ApprovalLabel::from_score(estimate.score));
    }

    #[test]
    fn global_rate_is_smoothed_not_extreme() {
        let approved = score_with(&stats(10, 0), &PostSignals::new(None, "pixiv"));
        let rejected = score_with(&stats(0, 10), &PostSignals::new(None, "pixiv"));
        // Beta(1, 1): 11/12 and 1/12, rounded to whole points.
        assert_eq!(approved.score, 92);
        assert_eq!(rejected.score, 8);
        assert!(approved.score < 100);
        assert!(rejected.score > 0);
    }

    #[test]
    fn unknown_author_source_and_tags_fall_back_to_base() {
        let history = stats(6, 4);
        let plain = score_with(&history, &PostSignals::new(None, "pixiv"));
        let tags = vec!["never-seen".to_string()];
        let unknown = score_with(
            &history,
            &PostSignals::new(Some(999), "mastodon").with_tags(&tags),
        );
        assert_eq!(plain.score, 58);
        assert_eq!(plain, unknown);
    }

    #[test]
    fn small_author_sample_is_shrunk_toward_base() {
        let mut history = stats(10, 2);
        history.by_author.insert(1, DecisionCounts::new(0, 1));
        let baseline = score_with(&stats(10, 2), &PostSignals::new(None, "pixiv"));
        let one_reject = score_with(&history, &PostSignals::new(Some(1), "pixiv"));
        assert!(one_reject.score < baseline.score);
        // An unsmoothed author rate of 0 would drag the score far lower.
        assert!(baseline.score - one_reject.score <= 10);

        history.by_author.insert(2, DecisionCounts::new(0, 0));
        let empty_author = score_with(&history, &PostSignals::new(Some(2), "pixiv"));
        assert_eq!(empty_author, baseline);
    }

    #[test]
    fn large_author_sample_moves_the_score_more() {
        let mut history = stats(10, 2);
        let baseline = score_with(&history, &PostSignals::new(None, "pixiv"));
        history.by_author.insert(1, DecisionCounts::new(100, 0));
        history.by_author.insert(2, DecisionCounts::new(0, 100));
        let loved = score_with(&history, &PostSignals::new(Some(1), "pixiv"));
        let disliked = score_with(&history, &PostSignals::new(Some(2), "pixiv"));
        assert!(loved.score > baseline.score + 5);
        assert!(disliked.score + 5 < baseline.score);
    }

    #[test]
    fn source_history_moves_the_score_in_the_same_direction() {
        let mut history = stats(10, 10);
        let baseline = score_with(&history, &PostSignals::new(None, "pixiv"));
        history
            .by_source
            .insert("pixiv".to_string(), DecisionCounts::new(20, 0));
        history
            .by_source
            .insert("twitter".to_string(), DecisionCounts::new(0, 20));
        let good_source = score_with(&history, &PostSignals::new(None, "pixiv"));
        let bad_source = score_with(&history, &PostSignals::new(None, "twitter"));
        assert!(good_source.score > baseline.score);
        assert!(bad_source.score < baseline.score);
    }

    #[test]
    fn adding_approvals_increases_and_rejections_decreases_the_score() {
        let mut history = stats(10, 5);
        history.by_author.insert(1, DecisionCounts::new(3, 2));
        history
            .by_source
            .insert("pixiv".to_string(), DecisionCounts::new(4, 2));
        history
            .by_tag
            .insert("rare".to_string(), DecisionCounts::new(2, 1));
        let tags = vec!["rare".to_string()];
        let signals = PostSignals::new(Some(1), "pixiv")
            .with_tags(&tags)
            .with_rating(Some(Rating::Sfw));
        let base = score_with(&history, &signals);

        let mut more_approved = history.clone();
        more_approved.overall.approved += 5;
        more_approved.by_author.get_mut(&1).unwrap().approved += 5;
        more_approved.by_source.get_mut("pixiv").unwrap().approved += 5;
        more_approved.by_tag.get_mut("rare").unwrap().approved += 5;
        let up = score_with(&more_approved, &signals);
        assert!(up.score > base.score);
        assert_eq!(up.sample_size, base.sample_size + 5);

        let mut more_rejected = history.clone();
        more_rejected.overall.rejected += 5;
        more_rejected.by_author.get_mut(&1).unwrap().rejected += 5;
        more_rejected.by_source.get_mut("pixiv").unwrap().rejected += 5;
        more_rejected.by_tag.get_mut("rare").unwrap().rejected += 5;
        let down = score_with(&more_rejected, &signals);
        assert!(down.score < base.score);
    }

    #[test]
    fn scores_stay_inside_zero_to_one_hundred_for_extremes() {
        let huge = u64::MAX / 2;
        let mut all_approved = stats(huge, 0);
        all_approved
            .by_author
            .insert(1, DecisionCounts::new(huge, 0));
        all_approved
            .by_source
            .insert("pixiv".to_string(), DecisionCounts::new(huge, 0));
        all_approved
            .by_tag
            .insert("rare".to_string(), DecisionCounts::new(huge, 0));
        let tags = vec!["rare".to_string()];
        let high = score_with(
            &all_approved,
            &PostSignals::new(Some(1), "pixiv")
                .with_tags(&tags)
                .with_rating(Some(Rating::Sfw)),
        );
        assert_eq!(high.score, 100);

        let mut all_rejected = stats(0, huge);
        all_rejected
            .by_author
            .insert(1, DecisionCounts::new(0, huge));
        all_rejected
            .by_source
            .insert("pixiv".to_string(), DecisionCounts::new(0, huge));
        all_rejected
            .by_tag
            .insert("rare".to_string(), DecisionCounts::new(0, huge));
        let low = score_with(
            &all_rejected,
            &PostSignals::new(Some(1), "pixiv")
                .with_tags(&tags)
                .with_rating(Some(Rating::Explicit))
                .with_ai_generated(Some(true)),
        );
        assert_eq!(low.score, 0);

        // Opposite signals for author, source and tag still stay clamped.
        let mut mixed = stats(huge, huge);
        mixed.by_author.insert(1, DecisionCounts::new(huge, 0));
        mixed
            .by_source
            .insert("pixiv".to_string(), DecisionCounts::new(0, huge));
        mixed
            .by_tag
            .insert("rare".to_string(), DecisionCounts::new(0, huge));
        for score in [
            score_with(
                &mixed,
                &PostSignals::new(Some(1), "pixiv")
                    .with_tags(&tags)
                    .with_rating(Some(Rating::Explicit)),
            ),
            score_with(
                &mixed,
                &PostSignals::new(Some(1), "pixiv")
                    .with_tags(&tags)
                    .with_ai_generated(Some(true)),
            ),
        ] {
            assert!(score.score <= 100);
        }
    }

    #[test]
    fn common_tags_are_neutral_when_their_rate_matches_base() {
        let mut history = stats(10, 10);
        history
            .by_tag
            .insert("common".to_string(), DecisionCounts::new(10, 10));
        let tags = vec!["common".to_string()];
        let baseline = score_with(&history, &PostSignals::new(None, "pixiv"));
        let with_common = score_with(&history, &PostSignals::new(None, "pixiv").with_tags(&tags));
        assert_eq!(with_common, baseline);
        assert_eq!(baseline.score, 50);
    }

    #[test]
    fn common_tags_are_weighted_less_than_rare_tags() {
        let mut history = stats(100, 100);
        history
            .by_tag
            .insert("common".to_string(), DecisionCounts::new(72, 8));
        history
            .by_tag
            .insert("rare".to_string(), DecisionCounts::new(9, 1));
        let baseline = score_with(&history, &PostSignals::new(None, "pixiv"));
        let common_tags = vec!["common".to_string()];
        let rare_tags = vec!["rare".to_string()];
        let common = score_with(
            &history,
            &PostSignals::new(None, "pixiv").with_tags(&common_tags),
        );
        let rare = score_with(
            &history,
            &PostSignals::new(None, "pixiv").with_tags(&rare_tags),
        );
        assert!(common.score >= baseline.score);
        assert!(rare.score > common.score);
    }

    #[test]
    fn tag_order_and_duplicates_do_not_change_the_score() {
        let mut history = stats(20, 20);
        history
            .by_tag
            .insert("straight".to_string(), DecisionCounts::new(8, 2));
        history
            .by_tag
            .insert("flipped".to_string(), DecisionCounts::new(1, 5));
        let one = vec!["straight".to_string(), "flipped".to_string()];
        let two = vec!["flipped".to_string(), "straight".to_string()];
        let dupes = vec![
            "straight".to_string(),
            "flipped".to_string(),
            "straight".to_string(),
            "flipped".to_string(),
        ];
        let a = score_with(&history, &PostSignals::new(None, "pixiv").with_tags(&one));
        let b = score_with(&history, &PostSignals::new(None, "pixiv").with_tags(&two));
        let c = score_with(&history, &PostSignals::new(None, "pixiv").with_tags(&dupes));
        assert_eq!(a, b);
        assert_eq!(a, c);
        assert_eq!(
            a.score,
            score(&history, &PostSignals::new(None, "pixiv").with_tags(&one))
                .unwrap()
                .score
        );
    }

    #[test]
    fn many_tags_stay_bounded_and_averaged() {
        let history = stats(10, 10);
        let many: Vec<String> = (0..40).map(|i| format!("tag-{i}")).collect();
        let baseline = score_with(&history, &PostSignals::new(None, "pixiv"));
        let with_many = score_with(&history, &PostSignals::new(None, "pixiv").with_tags(&many));
        assert_eq!(with_many, baseline);
        assert!(with_many.score <= 100);
    }

    #[test]
    fn rating_and_ai_flags_are_optional_conservative_nudges() {
        let history = stats(10, 2);
        let plain = score_with(&history, &PostSignals::new(None, "pixiv"));
        let sfw = score_with(
            &history,
            &PostSignals::new(None, "pixiv").with_rating(Some(Rating::Sfw)),
        );
        let questionable = score_with(
            &history,
            &PostSignals::new(None, "pixiv").with_rating(Some(Rating::Questionable)),
        );
        let explicit = score_with(
            &history,
            &PostSignals::new(None, "pixiv").with_rating(Some(Rating::Explicit)),
        );
        assert_eq!(plain, sfw);
        assert!(questionable.score < plain.score);
        assert!(explicit.score < questionable.score);
        assert!(plain.score - explicit.score <= 5);

        let flagged = score_with(
            &history,
            &PostSignals::new(None, "pixiv").with_ai_generated(Some(true)),
        );
        let unflagged = score_with(
            &history,
            &PostSignals::new(None, "pixiv").with_ai_generated(Some(false)),
        );
        assert!(flagged.score < plain.score);
        assert_eq!(unflagged, plain);

        let tags = vec!["ai_generated".to_string()];
        let via_tag = score_with(
            &history,
            &PostSignals::new(None, "pixiv")
                .with_tags(&tags)
                .with_ai_generated(Some(true)),
        );
        let tag_only = score_with(&history, &PostSignals::new(None, "pixiv").with_tags(&tags));
        assert_eq!(via_tag, tag_only);
    }

    #[test]
    fn labels_follow_score_bands() {
        assert_eq!(ApprovalLabel::from_score(0), ApprovalLabel::Unlikely);
        assert_eq!(ApprovalLabel::from_score(24), ApprovalLabel::Unlikely);
        assert_eq!(
            ApprovalLabel::from_score(25),
            ApprovalLabel::LeaningUnlikely
        );
        assert_eq!(
            ApprovalLabel::from_score(40),
            ApprovalLabel::LeaningUnlikely
        );
        assert_eq!(ApprovalLabel::from_score(41), ApprovalLabel::Uncertain);
        assert_eq!(ApprovalLabel::from_score(59), ApprovalLabel::Uncertain);
        assert_eq!(ApprovalLabel::from_score(60), ApprovalLabel::LeaningLikely);
        assert_eq!(ApprovalLabel::from_score(74), ApprovalLabel::LeaningLikely);
        assert_eq!(ApprovalLabel::from_score(75), ApprovalLabel::Likely);
        assert_eq!(ApprovalLabel::from_score(100), ApprovalLabel::Likely);
        assert_eq!(ApprovalLabel::Likely.as_str(), "likely");
        assert_eq!(ApprovalLabel::LeaningLikely.describe(), "Leaning likely");
        assert_eq!(format!("{}", ApprovalLabel::Uncertain), "uncertain");
    }

    #[test]
    fn scoring_is_repeatable() {
        let history = stats(12, 8);
        let signals = PostSignals::new(Some(4), "twitter");
        let first = score(&history, &signals);
        let second = score(&history, &signals);
        assert_eq!(first, second);
        assert!(first.is_some());
    }
}
