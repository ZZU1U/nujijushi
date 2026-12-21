//! Archive-wide similar-artist proposals and persistent "not similar" decisions.

use std::collections::{HashMap, HashSet};

use super::super::sql::{Connection, params};
use super::{
    MergeCandidate, MergeOutcome, accounts, get, locked_mutation, merge_summaries, name_token,
};
use crate::error::{Error, Result};

const MAX_ACCOUNTS: i64 = super::MAX_ACCOUNTS as i64;

pub(crate) struct MergeReviewGroup {
    pub keeper: MergeCandidate,
    pub candidates: Vec<MergeCandidate>,
    /// Sum of accounts across the keeper and every proposed candidate.
    pub accounts: i64,
    pub hidden_by_limit: bool,
}

pub(crate) struct MergeDismissal {
    pub artist_id: i64,
    pub other_id: i64,
    pub artist_name: String,
    pub other_name: String,
}

#[derive(Default)]
struct ArtistInfo {
    tokens: HashSet<String>,
}

#[derive(Clone, Copy, Default)]
struct Edge {
    same_name: bool,
    artwork: i64,
}

fn ordered(a: i64, b: i64) -> (i64, i64) {
    if a < b { (a, b) } else { (b, a) }
}

/// Current representative pairs the operator marked as not similar. Stored
/// account pairs are resolved through `artist_identities`, so merging or
/// unlinking an account never resurrects a dismissed suggestion.
pub(crate) fn dismissed_artist_pairs(conn: &Connection) -> Result<HashSet<(i64, i64)>> {
    let mut stmt = conn.prepare(
        "SELECT DISTINCT CASE WHEN li.artist_id < ri.artist_id
                              THEN li.artist_id ELSE ri.artist_id END,
                             CASE WHEN li.artist_id < ri.artist_id
                              THEN ri.artist_id ELSE li.artist_id END
         FROM artist_merge_dismissals d
         JOIN artist_identities li ON li.author_id = d.left_account_id
         JOIN artist_identities ri ON ri.author_id = d.right_account_id
         WHERE li.artist_id <> ri.artist_id",
    )?;
    stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<HashSet<_>>>()
}

pub(super) fn pair_is_dismissed(dismissed: &HashSet<(i64, i64)>, a: i64, b: i64) -> bool {
    dismissed.contains(&ordered(a, b))
}

fn add_name_tokens(tokens: &mut HashSet<String>, name: Option<&str>, handle: Option<&str>) {
    if let Some(token) = name.and_then(name_token) {
        tokens.insert(token);
    }
    if let Some(token) = handle
        .map(|handle| handle.trim().trim_start_matches('@'))
        .and_then(name_token)
    {
        tokens.insert(token);
    }
}

fn load_artist_info(conn: &Connection) -> Result<HashMap<i64, ArtistInfo>> {
    let mut stmt = conn.prepare(
        "SELECT i.artist_id, i.author_id, a.source, a.source_id, a.name, a.handle,
                ap.name AS profile_name
         FROM artist_identities i
         JOIN authors a ON a.id = i.author_id
         LEFT JOIN artist_profiles ap ON ap.author_id = i.artist_id
         ORDER BY i.artist_id, i.author_id",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, Option<String>>(4)?,
            row.get::<_, Option<String>>(5)?,
            row.get::<_, Option<String>>(6)?,
        ))
    })?;
    let mut artists: HashMap<i64, ArtistInfo> = HashMap::new();
    for row in rows {
        let (artist_id, account_id, source, source_id, name, handle, profile_name) = row?;
        if !super::is_identified(&source, &source_id) {
            continue;
        }
        let info = artists.entry(artist_id).or_default();
        if account_id == artist_id {
            if let Some(token) = profile_name.as_deref().and_then(name_token) {
                info.tokens.insert(token);
            }
            if name.is_some() || handle.is_some() {
                let display = crate::model::display_author(name.as_deref(), handle.as_deref());
                if let Some(token) = name_token(&display) {
                    info.tokens.insert(token);
                }
            }
        }
        add_name_tokens(&mut info.tokens, name.as_deref(), handle.as_deref());
    }
    Ok(artists)
}

struct Components {
    parent: HashMap<i64, i64>,
    members: HashMap<i64, Vec<i64>>,
}

impl Components {
    fn new(ids: &[i64]) -> Self {
        Self {
            parent: ids.iter().map(|id| (*id, *id)).collect(),
            members: ids.iter().map(|id| (*id, vec![*id])).collect(),
        }
    }

    fn root(&self, mut id: i64) -> i64 {
        while let Some(parent) = self.parent.get(&id)
            && *parent != id
        {
            id = *parent;
        }
        id
    }

    fn union(&mut self, a: i64, b: i64, dismissed: &HashSet<(i64, i64)>) -> bool {
        let a = self.root(a);
        let b = self.root(b);
        if a == b {
            return true;
        }
        let Some(left) = self.members.get(&a).cloned() else {
            return false;
        };
        let Some(right) = self.members.get(&b).cloned() else {
            return false;
        };
        if left
            .iter()
            .any(|x| right.iter().any(|y| pair_is_dismissed(dismissed, *x, *y)))
        {
            return false;
        }
        // Keep the lower id as the root so runs are deterministic.
        let (root, child, extra) = if a < b { (a, b, right) } else { (b, a, left) };
        self.parent.insert(child, root);
        if let Some(members) = self.members.get_mut(&root) {
            members.extend(extra);
            members.sort_unstable();
        }
        self.members.remove(&child);
        true
    }
}

/// Find every cluster of artists connected by a shared profile/account
/// name/handle or live matching artwork. Edges that would merge a dismissed
/// pair are ignored, including transitively. `merge_artists` never runs here;
/// the caller receives reviewable keeper/candidate rows only.
pub(crate) fn merge_suggestions(conn: &Connection) -> Result<Vec<MergeReviewGroup>> {
    let infos = load_artist_info(conn)?;
    let mut ids: Vec<i64> = infos.keys().copied().collect();
    ids.sort_unstable();
    let summaries = merge_summaries(conn, &ids)?;
    ids.retain(|id| summaries.contains_key(id));
    let dismissed = dismissed_artist_pairs(conn)?;

    let mut edges: HashMap<(i64, i64), Edge> = HashMap::new();
    let mut by_token: HashMap<String, Vec<i64>> = HashMap::new();
    for id in &ids {
        for token in &infos[id].tokens {
            by_token.entry(token.clone()).or_default().push(*id);
        }
    }
    for mut sharing in by_token.into_values() {
        sharing.sort_unstable();
        sharing.dedup();
        for (index, left) in sharing.iter().enumerate() {
            for right in &sharing[index + 1..] {
                let key = ordered(*left, *right);
                if pair_is_dismissed(&dismissed, key.0, key.1) {
                    continue;
                }
                edges.entry(key).or_default().same_name = true;
            }
        }
    }
    for (left, right, artwork) in super::super::duplicates::artist_match_pairs(conn)? {
        if infos.contains_key(&left) && infos.contains_key(&right) && left != right {
            let key = ordered(left, right);
            if !pair_is_dismissed(&dismissed, key.0, key.1) {
                edges.entry(key).or_default().artwork += artwork;
            }
        }
    }
    let mut ranked_edges: Vec<((i64, i64), Edge)> =
        edges.iter().map(|(key, edge)| (*key, *edge)).collect();
    ranked_edges.sort_by(|(left_key, left), (right_key, right)| {
        right
            .artwork
            .cmp(&left.artwork)
            .then_with(|| right.same_name.cmp(&left.same_name))
            .then_with(|| left_key.cmp(right_key))
    });
    let mut components = Components::new(&ids);
    for ((left, right), _) in &ranked_edges {
        components.union(*left, *right, &dismissed);
    }

    let mut groups = Vec::new();
    for mut members in components.members.into_values() {
        if members.len() < 2 {
            continue;
        }
        let summary = |id: i64| summaries.get(&id).expect("summary loaded for every artist");
        members.sort_by(|left, right| {
            summary(*right)
                .saved
                .cmp(&summary(*left).saved)
                .then_with(|| summary(*right).accounts.cmp(&summary(*left).accounts))
                .then_with(|| left.cmp(right))
        });
        let keeper_id = members[0];
        let cluster_tokens: HashMap<i64, &HashSet<String>> = members
            .iter()
            .filter_map(|id| infos.get(id).map(|info| (*id, &info.tokens)))
            .collect();
        let mut artwork_total = 0;
        let mut any_same_name = false;
        let mut candidates = Vec::new();
        for candidate_id in members.iter().skip(1).copied() {
            let mut other_tokens = HashSet::new();
            for member in &members {
                if *member != candidate_id
                    && let Some(tokens) = cluster_tokens.get(member)
                {
                    other_tokens.extend(tokens.iter().cloned());
                }
            }
            let same_name = cluster_tokens
                .get(&candidate_id)
                .is_some_and(|tokens| tokens.iter().any(|token| other_tokens.contains(token)));
            let matching_artwork = members
                .iter()
                .filter(|member| **member != candidate_id)
                .map(|member| {
                    edges
                        .get(&ordered(candidate_id, *member))
                        .map_or(0, |edge| edge.artwork)
                })
                .sum::<i64>();
            any_same_name |= same_name;
            let item = summary(candidate_id);
            candidates.push(MergeCandidate {
                id: candidate_id,
                name: item.name.clone(),
                sources: item.sources.clone(),
                accounts: item.accounts,
                saved: item.saved,
                matching_artwork,
                same_name,
            });
        }
        candidates.sort_by(|left, right| {
            right
                .matching_artwork
                .cmp(&left.matching_artwork)
                .then_with(|| right.same_name.cmp(&left.same_name))
                .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
                .then_with(|| left.id.cmp(&right.id))
        });
        for (index, left) in members.iter().enumerate() {
            for right in &members[index + 1..] {
                artwork_total += edges
                    .get(&ordered(*left, *right))
                    .map_or(0, |edge| edge.artwork);
            }
        }
        let keeper_summary = summary(keeper_id);
        let total_accounts: i64 = members.iter().map(|id| summary(*id).accounts).sum();
        groups.push((
            artwork_total,
            any_same_name,
            MergeReviewGroup {
                accounts: total_accounts,
                hidden_by_limit: total_accounts > MAX_ACCOUNTS,
                keeper: MergeCandidate {
                    id: keeper_id,
                    name: keeper_summary.name.clone(),
                    sources: keeper_summary.sources.clone(),
                    accounts: keeper_summary.accounts,
                    saved: keeper_summary.saved,
                    matching_artwork: 0,
                    same_name: false,
                },
                candidates,
            },
        ));
    }
    groups.sort_by(
        |(left_art, left_name, left), (right_art, right_name, right)| {
            right_art
                .cmp(left_art)
                .then_with(|| right_name.cmp(left_name))
                .then_with(|| {
                    left.keeper
                        .name
                        .to_lowercase()
                        .cmp(&right.keeper.name.to_lowercase())
                })
                .then_with(|| left.keeper.id.cmp(&right.keeper.id))
        },
    );
    Ok(groups.into_iter().map(|(_, _, group)| group).collect())
}

fn group_account_ids(conn: &Connection, artist_id: i64) -> Result<(i64, Vec<i64>)> {
    get(conn, artist_id)?;
    let owner_id = super::profile::load(conn, artist_id)?.artist_id;
    let owner = get(conn, owner_id)?;
    let ids = accounts(conn, &owner)?
        .into_iter()
        .map(|account| account.id)
        .collect();
    Ok((owner_id, ids))
}

/// Mark two artist groups as not similar, stored by their current account
/// identities so the decision survives later group changes.
pub(crate) fn dismiss(
    conn: &mut Connection,
    artist_id: i64,
    other_artist_id: i64,
) -> Result<String> {
    locked_mutation(conn, |conn| {
        let (artist, artist_accounts) = group_account_ids(conn, artist_id)?;
        let (other, other_accounts) = group_account_ids(conn, other_artist_id)?;
        if artist == other {
            return Err(Error::invalid(
                "These artists are already in the same group",
            ));
        }
        let now = super::super::fmt_ts(chrono::Utc::now());
        for left in &artist_accounts {
            for right in &other_accounts {
                let (left, right) = ordered(*left, *right);
                conn.execute(
                    "INSERT OR IGNORE INTO artist_merge_dismissals
                        (left_account_id, right_account_id, created_at)
                     VALUES (?1, ?2, ?3)",
                    params![left, right, now],
                )?;
            }
        }
        Ok("Marked artists as not similar".into())
    })
}

/// Undo a previous not-similar decision for two current artist groups.
pub(crate) fn restore(
    conn: &mut Connection,
    artist_id: i64,
    other_artist_id: i64,
) -> Result<String> {
    locked_mutation(conn, |conn| {
        let (_, artist_accounts) = group_account_ids(conn, artist_id)?;
        let (_, other_accounts) = group_account_ids(conn, other_artist_id)?;
        let mut removed = 0;
        for left in &artist_accounts {
            for right in &other_accounts {
                let (left, right) = ordered(*left, *right);
                removed += conn.execute(
                    "DELETE FROM artist_merge_dismissals
                     WHERE left_account_id = ?1 AND right_account_id = ?2",
                    [left, right],
                )?;
            }
        }
        Ok(if removed == 0 {
            "No dismissed suggestion for these artists".into()
        } else {
            "Suggestion restored".into()
        })
    })
}

/// Current not-similar pairs for the review's collapsed history.
pub(crate) fn dismissed(conn: &Connection) -> Result<Vec<MergeDismissal>> {
    let mut stmt = conn.prepare(
        "SELECT DISTINCT CASE WHEN li.artist_id < ri.artist_id
                              THEN li.artist_id ELSE ri.artist_id END AS artist_a,
                             CASE WHEN li.artist_id < ri.artist_id
                              THEN ri.artist_id ELSE li.artist_id END AS artist_b
         FROM artist_merge_dismissals d
         JOIN artist_identities li ON li.author_id = d.left_account_id
         JOIN artist_identities ri ON ri.author_id = d.right_account_id
         WHERE li.artist_id <> ri.artist_id
         ORDER BY artist_a, artist_b",
    )?;
    let pairs: Vec<(i64, i64)> = stmt
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<Vec<_>>>()?;
    let ids: Vec<i64> = pairs
        .iter()
        .flat_map(|(a, b)| [*a, *b])
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let summaries = merge_summaries(conn, &ids)?;
    let name = |id: i64| {
        summaries
            .get(&id)
            .map_or_else(|| "unknown artist".into(), |summary| summary.name.clone())
    };
    let mut rows: Vec<MergeDismissal> = pairs
        .into_iter()
        .map(|(a, b)| MergeDismissal {
            artist_id: a,
            other_id: b,
            artist_name: name(a),
            other_name: name(b),
        })
        .collect();
    rows.sort_by(|left, right| {
        left.artist_name
            .to_lowercase()
            .cmp(&right.artist_name.to_lowercase())
            .then_with(|| {
                left.other_name
                    .to_lowercase()
                    .cmp(&right.other_name.to_lowercase())
            })
            .then_with(|| left.artist_id.cmp(&right.artist_id))
            .then_with(|| left.other_id.cmp(&right.other_id))
    });
    Ok(rows)
}

/// Atomically merge one or more artists into a keeper. Used by the global
/// review's "merge selected" action.
pub(crate) fn merge_selection(
    conn: &mut Connection,
    keeper_id: i64,
    candidate_ids: &[i64],
) -> Result<MergeOutcome> {
    super::merge_artists(conn, keeper_id, candidate_ids)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::posts::{self, NewMedia};
    use crate::source::{NormalizedPost, PostAuthor};

    fn add_post_with_blob(
        conn: &mut Connection,
        post_id: &str,
        account_id: &str,
        name: &str,
        blob: &str,
    ) -> Result<i64> {
        let mut post = NormalizedPost::new("pixiv", post_id);
        post.author = Some(PostAuthor {
            source_id: account_id.into(),
            name: Some(name.into()),
            handle: None,
            url: None,
        });
        let media = NewMedia {
            blob_hash: blob.into(),
            ext: "png".into(),
            mime: Some("image/png".into()),
            width: Some(16),
            height: Some(16),
            bytes: 100,
            is_video: false,
            poster_hash: None,
            sensitive: false,
            meta_json: None,
        };
        let (id, _) = posts::upsert(conn, &post, &[media])?;
        Ok(posts::get(conn, id)?.author.expect("artist").id)
    }

    #[test]
    fn review_clusters_artists_by_name_and_artwork_without_merging() -> Result<()> {
        let db = crate::db::Db::open_in_memory()?;
        db.with(|conn| {
            let a = add_post_with_blob(conn, "p1", "account-a", "Twin Artist", "shared-blob")?;
            let b = add_post_with_blob(conn, "p2", "account-b", "Twin Artist", "only-b")?;
            let c = add_post_with_blob(conn, "p3", "account-c", "Other Name", "shared-blob")?;
            let d = add_post_with_blob(conn, "p4", "account-d", "Unrelated", "only-d")?;
            let groups = merge_suggestions(conn)?;
            assert_eq!(groups.len(), 1, "only one similar cluster");
            let group = &groups[0];
            assert_eq!(group.keeper.id, a);
            assert_eq!(group.keeper.name, "Twin Artist");
            assert_eq!(group.accounts, 3);
            assert!(!group.hidden_by_limit);
            assert_eq!(group.candidates.len(), 2);
            let c_row = group
                .candidates
                .iter()
                .find(|row| row.id == c)
                .expect("artwork match");
            assert_eq!(c_row.matching_artwork, 1);
            assert!(!c_row.same_name);
            let b_row = group
                .candidates
                .iter()
                .find(|row| row.id == b)
                .expect("name match");
            assert_eq!(b_row.matching_artwork, 0);
            assert!(b_row.same_name);
            assert_eq!(group.candidates[0].id, c, "artwork evidence ranks first");
            assert!(!group.candidates.iter().any(|row| row.id == d));
            // Detection is read-only: every group is still separate.
            for artist in [a, b, c] {
                assert_eq!(super::super::profile::load(conn, artist)?.artist_id, artist);
            }
            Ok(())
        })
    }

    #[test]
    fn unnamed_artists_are_not_similar_just_because_the_placeholder_name_matches() -> Result<()> {
        let db = crate::db::Db::open_in_memory()?;
        db.with(|conn| {
            for (post_id, account) in [("anon-p1", "anon-a"), ("anon-p2", "anon-b")] {
                let mut post = NormalizedPost::new("pixiv", post_id);
                post.author = Some(PostAuthor {
                    source_id: account.into(),
                    name: None,
                    handle: None,
                    url: None,
                });
                let media = NewMedia {
                    blob_hash: format!("blob-{account}"),
                    ext: "png".into(),
                    mime: None,
                    width: Some(16),
                    height: Some(16),
                    bytes: 100,
                    is_video: false,
                    poster_hash: None,
                    sensitive: false,
                    meta_json: None,
                };
                posts::upsert(conn, &post, &[media])?;
            }
            assert!(merge_suggestions(conn)?.is_empty());
            Ok(())
        })
    }

    #[test]
    fn dismissals_split_alias_clusters_and_restore_them() -> Result<()> {
        let db = crate::db::Db::open_in_memory()?;
        db.with(|conn| {
            let a = super::super::create_manual(conn, "Shared Name")?;
            let b = super::super::create_manual(conn, "Shared Name")?;
            let c = super::super::create_manual(conn, "Shared Name")?;
            assert_eq!(merge_suggestions(conn)?[0].candidates.len(), 2);

            assert_eq!(dismiss(conn, a, c)?, "Marked artists as not similar");
            // A-B and B-C still match, but the explicit A-C dismissal must not
            // be undone by transitive merging.
            let groups = merge_suggestions(conn)?;
            assert_eq!(groups.len(), 1);
            assert_eq!(groups[0].keeper.id, a);
            assert_eq!(
                groups[0]
                    .candidates
                    .iter()
                    .map(|row| row.id)
                    .collect::<Vec<_>>(),
                [b]
            );
            // The per-artist suggestion panel honours the same decision.
            let found = super::super::merge_candidates(conn, a, "", 20)?;
            assert_eq!(found.iter().map(|row| row.id).collect::<Vec<_>>(), [b]);
            let dismissed_rows = dismissed(conn)?;
            assert_eq!(dismissed_rows.len(), 1);
            assert_eq!(dismissed_rows[0].artist_id, a);
            assert_eq!(dismissed_rows[0].other_id, c);
            assert_eq!(dismissed_rows[0].artist_name, "Shared Name");

            // A later merge of B into A resolves the stored account pair
            // through the new group identity and still keeps C separate.
            super::super::merge_artist(conn, a, b)?;
            assert!(merge_suggestions(conn)?.is_empty());
            assert_eq!(restore(conn, a, c)?, "Suggestion restored");
            let groups = merge_suggestions(conn)?;
            assert_eq!(groups.len(), 1);
            assert_eq!(groups[0].keeper.id, a);
            assert_eq!(groups[0].candidates[0].id, c);
            Ok(())
        })
    }

    #[test]
    fn batch_merge_rolls_back_every_target_when_a_limit_would_be_exceeded() -> Result<()> {
        let db = crate::db::Db::open_in_memory()?;
        db.with(|conn| {
            let target = super::super::create_manual(conn, "Keeper")?;
            for number in 0..13 {
                let member = super::super::create_manual(conn, &format!("Member {number}"))?;
                super::super::link_account(conn, target, member)?;
            }
            assert_eq!(super::super::accounts(conn, &get(conn, target)?)?.len(), 14);
            let good = super::super::create_manual(conn, "Good")?;
            let large = super::super::create_manual(conn, "Large")?;
            let extra = super::super::create_manual(conn, "Extra")?;
            super::super::link_account(conn, large, extra)?;

            let error = super::super::merge_artists(conn, target, &[good, large]).unwrap_err();
            assert!(error.to_string().contains("16-account limit"), "{error}");
            assert_eq!(super::super::accounts(conn, &get(conn, target)?)?.len(), 14);
            assert_eq!(super::super::profile::load(conn, good)?.artist_id, good);
            assert_eq!(super::super::profile::load(conn, large)?.artist_id, large);
            assert_eq!(super::super::accounts(conn, &get(conn, large)?)?.len(), 2);

            // An empty or repeated selection cannot change the archive either.
            assert!(super::super::merge_artists(conn, target, &[]).is_err());
            assert!(super::super::merge_artists(conn, target, &[good, good]).is_err());
            assert_eq!(super::super::profile::load(conn, good)?.artist_id, good);
            Ok(())
        })
    }

    #[test]
    fn batch_merge_keeps_the_keeper_profile_and_prefers_saved_artists_as_keepers() -> Result<()> {
        let db = crate::db::Db::open_in_memory()?;
        db.with(|conn| {
            let first = super::super::create_manual(conn, "Shared")?;
            let second = super::super::create_manual(conn, "Shared")?;
            super::super::profile::save(
                conn,
                first,
                "Curated Keeper",
                "Private note",
                super::super::profile::MainSource::Default,
            )?;
            super::super::profile::save(
                conn,
                second,
                "Dormant Profile",
                "Keep me",
                super::super::profile::MainSource::Default,
            )?;
            let outcome = merge_selection(conn, first, &[second])?;
            assert_eq!(outcome.artist_id, first);
            assert_eq!(outcome.accounts, 1);
            assert_eq!(outcome.name, "Curated Keeper");
            assert_eq!(
                super::super::profile::load(conn, first)?.name.as_deref(),
                Some("Curated Keeper")
            );
            assert_eq!(
                super::super::profile::load(conn, second)?.name.as_deref(),
                Some("Curated Keeper")
            );
            super::super::unlink_account(conn, first, second)?;
            assert_eq!(
                super::super::profile::load(conn, second)?.name.as_deref(),
                Some("Dormant Profile")
            );
            Ok(())
        })
    }
}
