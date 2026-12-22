//! Which queued post goes out next: pinned/priority first, then weighted random
//! with an artist cooldown, artist interleaving when shuffle is enabled, or the
//! balanced policy (avoid the last artist, favor age, priority and fresh tags).

use std::collections::{BTreeSet, HashMap, VecDeque};

use crate::model::QueueItem;
use chrono::{DateTime, Utc};
use rand::Rng;
use rand::SeedableRng;
use rand::rngs::StdRng;

type ArtistKey = Option<i64>;

/// Interleave artists without randomizing pins or the order within each artist.
/// The caller supplies the last artist that actually sent; unavailable items
/// don't change it. Queue positions are in the usual priority/age order.
#[derive(Default)]
pub(crate) struct ArtistMix {
    pinned: VecDeque<(QueueItem, ArtistKey)>,
    heads: BTreeSet<(usize, ArtistKey)>,
    by_artist: HashMap<ArtistKey, VecDeque<(usize, QueueItem)>>,
}

impl ArtistMix {
    pub(crate) fn new(items: Vec<(QueueItem, ArtistKey)>) -> Self {
        let mut mix = Self::default();
        for (index, (item, artist)) in items.into_iter().enumerate() {
            if item.pinned {
                mix.pinned.push_back((item, artist));
            } else {
                let queue = mix.by_artist.entry(artist).or_default();
                if queue.is_empty() {
                    mix.heads.insert((index, artist));
                }
                queue.push_back((index, item));
            }
        }
        mix
    }

    pub(crate) fn next(&mut self, last: ArtistKey) -> Option<(QueueItem, ArtistKey)> {
        if let Some(item) = self.pinned.pop_front() {
            return Some(item);
        }
        let mut heads = self.heads.iter().copied().peekable();
        let first = *heads.peek()?;
        let head = if last.is_some() {
            // At most the previous artist and the anonymous bucket are excluded.
            heads
                .find(|&(_, artist)| artist.is_some() && artist != last)
                .unwrap_or(first)
        } else {
            first
        };
        self.heads.remove(&head);
        let artist = head.1;
        let queue = self.by_artist.get_mut(&artist)?;
        let (_, item) = queue.pop_front()?;
        if let Some(&(index, _)) = queue.front() {
            self.heads.insert((index, artist));
        }
        Some((item, artist))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub queue_id: i64,
    pub post_id: i64,
    pub author_id: Option<i64>,
    pub tags: Vec<String>,
    pub priority: i64,
    pub pinned: bool,
    pub added_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct Selection {
    /// How many recent sends must not repeat the same artist.
    pub artist_cooldown: usize,
    /// Tag overlap with recent sends multiplies the weight by this factor.
    pub tag_penalty: f64,
    /// Authors of recent sends, most recent first.
    pub recent_authors: Vec<i64>,
    /// Tags of recent sends.
    pub recent_tags: Vec<String>,
    /// Use the balanced policy instead of the cooldown/weighted one.
    pub balanced: bool,
}

impl Default for Selection {
    fn default() -> Self {
        Self {
            artist_cooldown: 3,
            tag_penalty: 0.5,
            recent_authors: Vec::new(),
            recent_tags: Vec::new(),
            balanced: false,
        }
    }
}

impl Selection {
    pub fn with_history(mut self, authors: Vec<i64>, tags: Vec<String>) -> Self {
        self.recent_authors = authors;
        self.recent_tags = tags;
        self
    }

    pub fn with_cooldown(mut self, cooldown: usize) -> Self {
        self.artist_cooldown = cooldown;
        self
    }

    pub fn with_balanced(mut self, balanced: bool) -> Self {
        self.balanced = balanced;
        self
    }

    /// Index into `candidates`, or None when the queue is empty.
    pub fn choose(&self, candidates: &[Candidate], rng: &mut impl Rng) -> Option<usize> {
        if candidates.is_empty() {
            return None;
        }

        // 1. pinned items always win, highest priority first, then oldest
        let pinned: Vec<usize> = candidates
            .iter()
            .enumerate()
            .filter(|(_, c)| c.pinned)
            .map(|(i, _)| i)
            .collect();
        if !pinned.is_empty() {
            return pinned.into_iter().max_by(|a, b| {
                let (ca, cb) = (&candidates[*a], &candidates[*b]);
                ca.priority
                    .cmp(&cb.priority)
                    .then(cb.added_at.cmp(&ca.added_at))
            });
        }

        if self.balanced {
            return self.choose_balanced(candidates, rng);
        }

        // 2. artist cooldown, relaxed when it would starve the queue
        let cooled: Vec<usize> = (0..candidates.len())
            .filter(|index| !self.in_cooldown(candidates[*index].author_id))
            .collect();
        let pool = if cooled.is_empty() {
            (0..candidates.len()).collect()
        } else {
            cooled
        };

        // 3. weighted random
        let weights: Vec<f64> = pool
            .iter()
            .map(|index| self.weight(&candidates[*index]))
            .collect();
        Some(self.draw(&pool, &weights, rng))
    }

    fn choose_balanced(&self, candidates: &[Candidate], rng: &mut impl Rng) -> Option<usize> {
        if candidates.is_empty() {
            return None;
        }
        // Avoid the last artist while any other artist is eligible; if every
        // remaining post is from that artist, fall back instead of starving.
        let last_artist = self.recent_authors.first().copied();
        let pool: Vec<usize> = match last_artist {
            Some(last) => {
                let others: Vec<usize> = (0..candidates.len())
                    .filter(|&index| candidates[index].author_id != Some(last))
                    .collect();
                if others.is_empty() {
                    (0..candidates.len()).collect()
                } else {
                    others
                }
            }
            None => (0..candidates.len()).collect(),
        };
        if pool.is_empty() {
            return None;
        }
        let pool_candidates: Vec<Candidate> = pool.iter().map(|&i| candidates[i].clone()).collect();
        let weights: Vec<f64> = pool
            .iter()
            .map(|&index| self.balanced_weight(&candidates[index], &pool_candidates))
            .collect();
        Some(self.draw(&pool, &weights, rng))
    }

    fn draw(&self, pool: &[usize], weights: &[f64], rng: &mut impl Rng) -> usize {
        let total: f64 = weights.iter().sum();
        if total <= f64::EPSILON {
            return pool[rng.random_range(0..pool.len())];
        }
        let mut ticket = rng.random_range(0.0..total);
        for (slot, weight) in pool.iter().zip(weights.iter()) {
            ticket -= weight;
            if ticket <= 0.0 {
                return *slot;
            }
        }
        pool.last().copied().unwrap_or(pool[0])
    }

    fn in_cooldown(&self, author_id: Option<i64>) -> bool {
        let Some(author_id) = author_id else {
            return false;
        };
        if self.artist_cooldown == 0 {
            return false;
        }
        self.recent_authors
            .iter()
            .take(self.artist_cooldown)
            .any(|recent| *recent == author_id)
    }

    pub fn weight(&self, candidate: &Candidate) -> f64 {
        let mut weight = 1.0 + (candidate.priority.max(0) as f64) * 0.1;
        let overlap = candidate
            .tags
            .iter()
            .filter(|tag| self.recent_tags.iter().any(|recent| recent == *tag))
            .count();
        if overlap > 0 {
            weight *= self.tag_penalty.powi(overlap.min(3) as i32);
        }
        weight.max(0.01)
    }

    /// Weight used by the balanced policy. Priority and queue age raise it;
    /// repeating a recent tag lowers it by how distinctive that tag is in the
    /// waiting pool. A tag shared by every candidate (`original`, say) has
    /// almost no effect, while a tag unique to one candidate applies the full
    /// `tag_penalty`. The floor keeps every eligible post selectable.
    pub fn balanced_weight(&self, candidate: &Candidate, pool: &[Candidate]) -> f64 {
        let priority = 1.0 + (candidate.priority.max(0) as f64) * 0.1;
        let newest = pool
            .iter()
            .map(|item| item.added_at)
            .max()
            .unwrap_or(candidate.added_at);
        let age_hours = (newest - candidate.added_at).num_seconds().max(0) as f64 / 3600.0;
        let age = 1.0 + (1.0 + age_hours.min(24.0 * 30.0)).ln() * 0.25;

        let base_penalty = self.tag_penalty.clamp(0.01, 1.0);
        let mut repeated = 0.0;
        for (index, tag) in candidate.tags.iter().enumerate() {
            if candidate.tags[..index]
                .iter()
                .any(|earlier| same_tag(earlier, tag))
            {
                continue;
            }
            if !self.recent_tags.iter().any(|recent| same_tag(recent, tag)) {
                continue;
            }
            let shared = pool
                .iter()
                .filter(|item| item.tags.iter().any(|other| same_tag(other, tag)))
                .count()
                .max(1) as f64;
            repeated += 1.0 / shared;
        }
        let novelty = if repeated > 0.0 {
            base_penalty.powf(repeated)
        } else {
            1.0
        };
        (priority * age * novelty).max(0.01)
    }

    /// Deterministic simulation used by `nujijushi preview` (seeded per channel).
    pub fn simulate(&self, candidates: &[Candidate], seed: u64, count: usize) -> Vec<i64> {
        let mut rng = StdRng::seed_from_u64(seed);
        let mut remaining: Vec<Candidate> = candidates.to_vec();
        let mut history = self.clone();
        let mut out = Vec::new();

        for _ in 0..count {
            let Some(index) = history.choose(&remaining, &mut rng) else {
                break;
            };
            let picked = remaining.remove(index);
            out.push(picked.queue_id);
            if let Some(author) = picked.author_id {
                history.recent_authors.insert(0, author);
                history
                    .recent_authors
                    .truncate(history.artist_cooldown.max(1));
            }
            history.recent_tags.extend(picked.tags.iter().cloned());
            let keep = history.recent_tags.len().saturating_sub(12);
            history.recent_tags.drain(0..keep);
        }
        out
    }
}

fn same_tag(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::SeedableRng;
    use rand::rngs::StdRng;

    fn candidate(queue_id: i64, author: Option<i64>, tags: &[&str]) -> Candidate {
        Candidate {
            queue_id,
            post_id: queue_id * 10,
            author_id: author,
            tags: tags.iter().map(|t| t.to_string()).collect(),
            priority: 0,
            pinned: false,
            added_at: Utc::now(),
        }
    }

    fn rng(seed: u64) -> StdRng {
        StdRng::seed_from_u64(seed)
    }

    #[test]
    fn empty_queue_selects_nothing() {
        let selection = Selection::default();
        assert_eq!(selection.choose(&[], &mut rng(1)), None);
    }

    #[test]
    fn pinned_beats_everything() {
        let candidates = vec![
            candidate(1, Some(1), &[]),
            Candidate {
                pinned: true,
                priority: 0,
                ..candidate(2, Some(2), &[])
            },
            Candidate {
                priority: 99,
                ..candidate(3, Some(3), &[])
            },
        ];
        let selection = Selection::default();
        for seed in 0..10 {
            assert_eq!(selection.choose(&candidates, &mut rng(seed)), Some(1));
        }
    }

    #[test]
    fn artist_cooldown_avoids_recent_authors() {
        let candidates = vec![
            candidate(1, Some(1), &[]),
            candidate(2, Some(2), &[]),
            candidate(3, Some(3), &[]),
        ];
        let selection = Selection::default().with_history(vec![1, 1], vec![]);
        for seed in 0..25 {
            let picked = selection.choose(&candidates, &mut rng(seed)).unwrap();
            assert_ne!(picked, 0, "author 1 is in cooldown");
        }
    }

    #[test]
    fn cooldown_relaxes_when_everything_is_cooling() {
        let candidates = vec![candidate(1, Some(1), &[]), candidate(2, Some(2), &[])];
        let selection = Selection::default().with_history(vec![1, 2], vec![]);
        let picked = selection.choose(&candidates, &mut rng(7));
        assert!(picked.is_some(), "queue must never starve");
    }

    #[test]
    fn priority_increases_weight() {
        let high = Candidate {
            priority: 20,
            ..candidate(1, Some(1), &[])
        };
        let low = candidate(2, Some(2), &[]);
        let selection = Selection::default().with_cooldown(0);
        assert!(selection.weight(&high) > selection.weight(&low));
    }

    #[test]
    fn recent_tags_are_penalised() {
        let fresh = candidate(1, Some(1), &["landscape"]);
        let stale = candidate(2, Some(2), &["portrait"]);
        let selection = Selection::default().with_history(vec![], vec!["portrait".into()]);
        assert!(selection.weight(&fresh) > selection.weight(&stale));
    }

    #[test]
    fn simulation_is_deterministic_and_covers_the_queue() {
        let candidates: Vec<Candidate> = (1..=5).map(|i| candidate(i, Some(i), &[])).collect();
        let selection = Selection::default();
        let first = selection.simulate(&candidates, 42, 5);
        let second = selection.simulate(&candidates, 42, 5);
        assert_eq!(first, second);
        assert_eq!(first.len(), 5);
        let mut sorted = first.clone();
        sorted.sort_unstable();
        assert_eq!(
            sorted,
            vec![1, 2, 3, 4, 5],
            "each item appears exactly once"
        );
    }

    #[test]
    fn simulation_spreads_authors() {
        let candidates = vec![
            Candidate {
                priority: 50,
                ..candidate(1, Some(1), &[])
            },
            Candidate {
                priority: 50,
                ..candidate(2, Some(1), &[])
            },
            candidate(3, Some(2), &[]),
        ];
        let order = Selection::default().simulate(&candidates, 3, 3);
        // the two posts by author 1 must not be adjacent
        let first_author_one = order.iter().position(|q| *q == 1 || *q == 2).unwrap();
        assert_ne!(order.get(first_author_one + 1), Some(&1));
    }

    #[test]
    fn balanced_policy_keeps_pinned_first() {
        let candidates = vec![
            Candidate {
                priority: 99,
                ..candidate(1, Some(1), &[])
            },
            Candidate {
                pinned: true,
                ..candidate(2, Some(2), &[])
            },
        ];
        let selection = Selection::default()
            .with_balanced(true)
            .with_history(vec![2], vec![]);
        for seed in 0..15 {
            assert_eq!(selection.choose(&candidates, &mut rng(seed)), Some(1));
        }
    }

    #[test]
    fn balanced_policy_alternates_artists() {
        let candidates = vec![
            Candidate {
                priority: 30,
                ..candidate(1, Some(1), &[])
            },
            Candidate {
                priority: 20,
                ..candidate(2, Some(1), &[])
            },
            candidate(3, Some(2), &[]),
            candidate(4, Some(2), &[]),
        ];
        let selection = Selection::default().with_balanced(true);
        let order = selection.simulate(&candidates, 9, 4);
        assert_eq!(order.len(), 4);
        let author_of = |queue_id: i64| match queue_id {
            1 | 2 => 1,
            3 | 4 => 2,
            _ => 0,
        };
        for pair in order.windows(2) {
            assert_ne!(
                author_of(pair[0]),
                author_of(pair[1]),
                "order {order:?} must alternate artists"
            );
        }
    }

    #[test]
    fn balanced_policy_avoids_only_the_last_sent_artist() {
        let candidates = vec![
            Candidate {
                priority: 50,
                ..candidate(1, Some(1), &[])
            },
            candidate(2, Some(2), &[]),
        ];
        // Author 1 is the most recent send; author 2 is older history and
        // must still be eligible despite a legacy cooldown window.
        let selection = Selection::default()
            .with_balanced(true)
            .with_cooldown(3)
            .with_history(vec![1, 2], vec![]);
        for seed in 0..50 {
            assert_eq!(
                selection.choose(&candidates, &mut rng(seed)),
                Some(1),
                "only author 2 is eligible"
            );
        }
    }

    #[test]
    fn balanced_policy_starve_fallback_when_only_last_artist_waits() {
        let candidates = vec![
            candidate(1, Some(1), &[]),
            candidate(2, Some(1), &[]),
            candidate(3, Some(1), &[]),
        ];
        let selection = Selection::default()
            .with_balanced(true)
            .with_history(vec![1], vec![]);
        for seed in 0..20 {
            assert!(
                selection.choose(&candidates, &mut rng(seed)).is_some(),
                "the last artist must still send when nobody else waits"
            );
        }
        let order = selection.simulate(&candidates, 7, 3);
        let mut sorted = order.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, vec![1, 2, 3]);
    }

    #[test]
    fn balanced_policy_never_starves_a_penalized_candidate() {
        let at = Utc::now();
        let fresh = Candidate {
            added_at: at,
            ..candidate(1, Some(1), &["forest"])
        };
        let stale = Candidate {
            added_at: at,
            ..candidate(2, Some(2), &["sunset"])
        };
        let pool = vec![fresh, stale];
        let selection = Selection::default()
            .with_balanced(true)
            .with_history(vec![], vec!["sunset".into()]);
        assert!(
            selection.balanced_weight(&pool[1], &pool) < selection.balanced_weight(&pool[0], &pool)
        );
        assert!(selection.balanced_weight(&pool[1], &pool) >= 0.01);
        let chosen: BTreeSet<usize> = (0..200)
            .map(|seed| selection.choose(&pool, &mut rng(seed)).unwrap())
            .collect();
        assert_eq!(chosen.len(), 2, "both eligible posts can be selected");
    }

    #[test]
    fn balanced_weight_prefers_priority_and_older_queue_items() {
        let newest = Utc::now();
        let older = newest - chrono::Duration::hours(48);
        let old = Candidate {
            added_at: older,
            ..candidate(1, Some(1), &[])
        };
        let new = Candidate {
            added_at: newest,
            ..candidate(2, Some(2), &[])
        };
        let high = Candidate {
            priority: 20,
            added_at: newest,
            ..candidate(3, Some(3), &[])
        };
        let pool = vec![old.clone(), new.clone(), high.clone()];
        let selection = Selection::default().with_balanced(true);
        assert!(
            selection.balanced_weight(&old, &pool) > selection.balanced_weight(&new, &pool),
            "older queued posts get an age boost"
        );
        assert!(
            selection.balanced_weight(&high, &pool) > selection.balanced_weight(&new, &pool),
            "priority raises the weight"
        );
    }

    #[test]
    fn balanced_weight_penalizes_distinctive_repeats_but_barely_original() {
        let at = Utc::now();
        let distinctive = Candidate {
            added_at: at,
            ..candidate(1, Some(1), &["sunset"])
        };
        let distinctive_fresh = Candidate {
            added_at: at,
            ..candidate(2, Some(2), &["forest"])
        };
        let distinctive_pool = vec![distinctive.clone(), distinctive_fresh.clone()];

        let ubiquitous = Candidate {
            added_at: at,
            ..candidate(3, Some(3), &["original"])
        };
        let ubiquitous_fresh = Candidate {
            added_at: at,
            ..candidate(4, Some(4), &["forest"])
        };
        let mut ubiquitous_pool = vec![ubiquitous.clone(), ubiquitous_fresh.clone()];
        for queue_id in 5..14 {
            ubiquitous_pool.push(Candidate {
                added_at: at,
                ..candidate(queue_id, Some(queue_id), &["original"])
            });
        }
        let selection = Selection::default()
            .with_balanced(true)
            .with_history(vec![], vec!["sunset".into(), "original".into()]);
        let w_distinctive = selection.balanced_weight(&distinctive, &distinctive_pool);
        let w_distinctive_fresh = selection.balanced_weight(&distinctive_fresh, &distinctive_pool);
        let w_ubiquitous = selection.balanced_weight(&ubiquitous, &ubiquitous_pool);
        let w_ubiquitous_fresh = selection.balanced_weight(&ubiquitous_fresh, &ubiquitous_pool);
        assert!(
            w_distinctive < w_ubiquitous,
            "distinctive repeat {w_distinctive} penalized more than ubiquitous repeat {w_ubiquitous}"
        );
        assert!(w_distinctive < w_distinctive_fresh);
        assert!(w_ubiquitous < w_ubiquitous_fresh);
        let ratio = w_ubiquitous / w_ubiquitous_fresh;
        assert!(
            ratio > 0.9 && ratio < 1.0,
            "original barely counts: {ratio}"
        );
    }

    #[test]
    fn balanced_policy_is_deterministic_for_a_seed() {
        let candidates = vec![
            Candidate {
                priority: 2,
                ..candidate(1, Some(1), &["sunset"])
            },
            candidate(2, Some(2), &["forest"]),
            candidate(3, Some(3), &["ocean"]),
            Candidate {
                priority: 1,
                ..candidate(4, Some(1), &["original"])
            },
        ];
        let selection = Selection::default()
            .with_balanced(true)
            .with_history(vec![3], vec!["forest".into()]);
        let first = selection.simulate(&candidates, 42, 4);
        let second = selection.simulate(&candidates, 42, 4);
        assert_eq!(first, second);
        assert_eq!(first.len(), 4);
        for queue_id in 1..=4 {
            assert!(first.contains(&queue_id));
        }
        let mut left = rng(7);
        let mut right = rng(7);
        assert_eq!(
            selection.choose(&candidates, &mut left),
            selection.choose(&candidates, &mut right)
        );
    }
}
