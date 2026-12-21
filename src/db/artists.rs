//! Artist archive lookups and manually linked source accounts.

pub(crate) mod merge_review;
pub(crate) mod profile;
pub(crate) mod sources;

use std::collections::{HashMap, HashSet};

use crate::error::{Error, Result};
use crate::model::{Author, PostCard};
use crate::source::PostAuthor;

use super::sql::{
    Connection, Dialect, OptionalExtension, Row, TransactionBehavior, Value, in_list, params,
    params_from_iter,
};

pub(crate) const MAX_ACCOUNTS: usize = 16;
/// Source namespace for artists created by hand in the WebUI. Imports never
/// write it, so a manual artist cannot collide with an imported account.
pub(crate) const MANUAL_SOURCE: &str = "manual";
/// Longest manual name; the create form uses the same bound.
const MAX_MANUAL_NAME: usize = 100;
const AUTHOR: &str = "a.id, a.source, a.source_id, a.name, a.handle, a.url, a.blocked";

/// Create an archive-only artist from a display name. The generated source ID
/// is stable for the life of the row; watched feeds attach to it like any
/// imported account, and imported accounts can be linked later through the
/// existing group workflow.
pub(crate) fn create_manual(conn: &Connection, name: &str) -> Result<i64> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_MANUAL_NAME {
        return Err(Error::invalid(format!(
            "Enter an artist name of 1–{MAX_MANUAL_NAME} characters"
        )));
    }
    conn.insert_returning_id(
        "INSERT INTO authors (source, source_id, name, created_at)
         VALUES (?1, ?2, ?3, ?4) RETURNING id",
        params![
            MANUAL_SOURCE,
            format!("artist-{}", uuid::Uuid::new_v4().simple()),
            name,
            super::fmt_ts(chrono::Utc::now())
        ],
    )
}

pub(crate) fn is_identified(source: &str, source_id: &str) -> bool {
    !source_id.is_empty()
        && source_id != "unknown"
        && !(matches!(source, "telegram" | "telegram_forward") && source_id.starts_with("hidden:"))
}

/// Keep this predicate in sync with `is_identified`. The default MySQL archive
/// collation also equates a few values that are not anonymous sentinels.
pub(super) fn identified_sql(dialect: Dialect, source: &str, source_id: &str) -> String {
    let platform = exact_text(dialect, source);
    let account = exact_text(dialect, source_id);
    let prefix = exact_text(dialect, &format!("SUBSTR({source_id}, 1, 7)"));
    format!(
        "{account} NOT IN ('', 'unknown') AND NOT (
             {platform} IN ('telegram', 'telegram_forward') AND {prefix} = 'hidden:'
         )"
    )
}

fn exact_text(dialect: Dialect, expr: &str) -> String {
    match dialect {
        Dialect::MySql => format!("CAST({expr} AS BINARY)"),
        _ => expr.to_owned(),
    }
}

fn author_from_row(row: &Row) -> Result<Author> {
    Ok(Author {
        id: row.get("id")?,
        source: row.get("source")?,
        source_id: row.get("source_id")?,
        name: row.get("name")?,
        handle: row.get("handle")?,
        url: row.get("url")?,
        blocked: super::get_bool(row, "blocked")?,
        credit: None,
    })
}

pub(crate) fn get(conn: &Connection, id: i64) -> Result<Author> {
    conn.query_row(
        &format!("SELECT {AUTHOR} FROM authors a WHERE a.id = ?1"),
        [id],
        author_from_row,
    )
    .optional()?
    .filter(|artist| is_identified(&artist.source, &artist.source_id))
    .ok_or_else(|| Error::NotFound(format!("artist {id}")))
}

/// Register an archive-only author's account without overwriting metadata from
/// an earlier import. In particular, do not apply saved-post curation rules.
pub(super) fn ensure_source_author(
    conn: &Connection,
    source: &str,
    author: &PostAuthor,
    description: Option<&str>,
    now: &str,
) -> Result<Option<i64>> {
    if !is_identified(source, &author.source_id) {
        return Ok(None);
    }
    let conflict = match conn.dialect() {
        Dialect::MySql => "ON DUPLICATE KEY UPDATE id = authors.id",
        _ => "ON CONFLICT (source, source_id) DO NOTHING",
    };
    conn.execute(
        &format!(
            "INSERT INTO authors (source, source_id, name, handle, url, description, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) {conflict}"
        ),
        params![
            source,
            author.source_id,
            author.name,
            author.handle,
            author.url,
            description,
            now
        ],
    )?;
    Ok(Some(conn.query_row(
        "SELECT id FROM authors WHERE source = ?1 AND source_id = ?2",
        params![source, author.source_id],
        |row| row.get(0),
    )?))
}

pub(crate) fn accounts(conn: &Connection, artist: &Author) -> Result<Vec<Author>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {AUTHOR} FROM authors a WHERE a.id = ?1 OR a.id IN (
             SELECT member.author_id FROM artist_group_members anchor
             JOIN artist_group_members member ON member.group_id = anchor.group_id
             WHERE anchor.author_id = ?1
         ) ORDER BY a.id"
    ))?;
    stmt.query_map([artist.id], author_from_row)?.collect()
}

pub(crate) fn search_accounts(
    conn: &Connection,
    artist: &Author,
    query: &str,
) -> Result<Vec<Author>> {
    let query = query.trim();
    if query.is_empty() {
        return Ok(Vec::new());
    }
    let dialect = conn.dialect();
    let like = dialect.like();
    let escape = dialect.like_escape();
    let identified = identified_sql(dialect, "a.source", "a.source_id");
    let pattern = format!("%{}%", super::posts::escape_like(query));
    let mut stmt = conn.prepare(&format!(
        "SELECT a.id, a.source, a.source_id, COALESCE(ap.name, a.name) AS name, a.handle, a.url, a.blocked
         FROM authors a LEFT JOIN artist_profiles ap ON ap.author_id = a.id
         WHERE a.id <> ?1 AND {identified} AND NOT EXISTS (
             SELECT 1 FROM artist_group_members member WHERE member.author_id = a.id
         ) AND (a.name {like} ?2 {escape} OR a.handle {like} ?2 {escape}
             OR a.source {like} ?2 {escape} OR a.source_id {like} ?2 {escape}
              OR a.url {like} ?2 {escape} OR ap.name {like} ?2 {escape})
         ORDER BY LOWER(COALESCE(ap.name, a.name, a.handle, a.source_id)), a.id LIMIT 24"
    ))?;
    stmt.query_map(params![artist.id, pattern], author_from_row)?
        .collect()
}

fn group_id(conn: &Connection, account_id: i64) -> Result<Option<i64>> {
    conn.query_row(
        "SELECT group_id FROM artist_group_members WHERE author_id = ?1",
        [account_id],
        |row| row.get(0),
    )
    .optional()
}

fn member_count(conn: &Connection, group_id: i64) -> Result<i64> {
    conn.query_row(
        "SELECT COUNT(*) FROM artist_group_members WHERE group_id = ?1",
        [group_id],
        |row| row.get(0),
    )
}

pub(super) fn locked_mutation<T>(
    conn: &Connection,
    f: impl FnOnce(&Connection) -> Result<T>,
) -> Result<T> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // BEGIN IMMEDIATE is SQLite's cross-process writer lock. Server mutations
    // serialize on one row before inspecting any membership. Writing a new
    // value also detects a stale snapshot on PostgreSQL at repeatable read.
    if !tx.dialect().is_sqlite()
        && tx.execute(
            "UPDATE artist_group_lock SET revision = 1 - revision WHERE id = 1",
            [],
        )? != 1
    {
        return Err(Error::other("artist group mutation lock is missing"));
    }
    let result = f(&tx)?;
    tx.commit()?;
    Ok(result)
}

pub(crate) fn link_account(conn: &mut Connection, artist_id: i64, account_id: i64) -> Result<()> {
    if artist_id == account_id {
        return Err(Error::invalid("Cannot link an artist account to itself"));
    }
    locked_mutation(conn, |conn| {
        get(conn, artist_id)?;
        get(conn, account_id)?;
        let anchor = group_id(conn, artist_id)?;
        if let Some(other) = group_id(conn, account_id)? {
            return if anchor == Some(other) {
                Ok(())
            } else {
                Err(Error::invalid(
                    "This artist account already belongs to another group",
                ))
            };
        }
        let group_id = match anchor {
            Some(group) => {
                if member_count(conn, group)? >= MAX_ACCOUNTS as i64 {
                    return Err(Error::invalid(format!(
                        "An artist group can contain at most {MAX_ACCOUNTS} accounts"
                    )));
                }
                group
            }
            None => {
                // An explicit NULL field (which is also the default for the
                // SQLite row id) isn't accepted by a PostgreSQL identity.
                let create = match conn.dialect() {
                    Dialect::MySql => "INSERT INTO artist_groups () VALUES () RETURNING id",
                    _ => "INSERT INTO artist_groups DEFAULT VALUES RETURNING id",
                };
                let group = conn.insert_returning_id(create, [])?;
                insert_member(conn, artist_id, group)?;
                // The profile from which the operator linked the account wins,
                // even if the new account is older. Keep other edits dormant.
                conn.execute(
                    "INSERT INTO artist_group_owners (group_id, author_id) VALUES (?1, ?2)",
                    [group, artist_id],
                )?;
                group
            }
        };
        insert_member(conn, account_id, group_id)
    })
}

fn insert_member(conn: &Connection, account_id: i64, group_id: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO artist_group_members (author_id, group_id) VALUES (?1, ?2)",
        [account_id, group_id],
    )?;
    Ok(())
}

pub(crate) fn unlink_account(conn: &mut Connection, artist_id: i64, account_id: i64) -> Result<()> {
    locked_mutation(conn, |conn| {
        get(conn, artist_id)?;
        get(conn, account_id)?;
        let Some(group) = group_id(conn, artist_id)? else {
            return Err(Error::invalid("This artist account is not linked"));
        };
        let removed = conn.execute(
            "DELETE FROM artist_group_members WHERE author_id = ?1 AND group_id = ?2",
            [account_id, group],
        )?;
        if removed == 0 {
            return Err(Error::invalid(
                "This artist account is not linked to the group",
            ));
        }
        if member_count(conn, group)? < 2 {
            conn.execute("DELETE FROM artist_groups WHERE id = ?1", [group])?;
        } else {
            conn.execute(
                "UPDATE artist_group_owners SET author_id = (
                     SELECT MIN(author_id) FROM artist_group_members WHERE group_id = ?1
                 ) WHERE group_id = ?1 AND author_id = ?2",
                [group, account_id],
            )?;
        }
        // A main link must not follow an account out of the artist, or
        // reappear by surprise if it is linked back later.
        conn.execute(
            "UPDATE artist_profiles SET main_account_id = NULL, main_watch_id = NULL
             WHERE (author_id = ?1 AND (main_account_id <> ?1 OR main_watch_id IN (
                SELECT id FROM watched_sources WHERE author_id <> ?1)))
                OR (author_id <> ?1 AND (main_account_id = ?1 OR main_watch_id IN (
                SELECT id FROM watched_sources WHERE author_id = ?1)))",
            [account_id],
        )?;
        Ok(())
    })
}

/// One other artist proposed for merging, with the evidence that made it a
/// suggestion. `same_name` and `matching_artwork` are zero/false for search
/// results that matched by handle, platform or account id instead.
pub(crate) struct MergeCandidate {
    pub id: i64,
    pub name: String,
    pub sources: Vec<String>,
    pub accounts: i64,
    pub saved: i64,
    pub matching_artwork: i64,
    pub same_name: bool,
}

#[derive(Debug)]
pub(crate) struct MergeOutcome {
    pub artist_id: i64,
    pub accounts: i64,
    pub name: String,
}

fn name_token(text: &str) -> Option<String> {
    let collapsed = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    (!collapsed.is_empty()).then_some(collapsed)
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

struct MergeSummary {
    name: String,
    sources: Vec<String>,
    accounts: i64,
    saved: i64,
}

/// The visible name, platforms and sizes of specific artist representatives.
fn merge_summaries(conn: &Connection, ids: &[i64]) -> Result<HashMap<i64, MergeSummary>> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let list = in_list(1, ids.len());
    let sql = format!(
        "SELECT i.artist_id, a.source, rep.name AS rep_name, rep.handle AS rep_handle,
                ap.name AS profile_name,
                (SELECT COUNT(*) FROM posts p WHERE p.author_id = a.id) AS saved
         FROM artist_identities i
         JOIN authors a ON a.id = i.author_id
         JOIN authors rep ON rep.id = i.artist_id
         LEFT JOIN artist_profiles ap ON ap.author_id = i.artist_id
         WHERE i.artist_id IN {list}
         ORDER BY i.artist_id, a.id"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params_from_iter(ids.iter().copied()), |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, Option<String>>(2)?,
            row.get::<_, Option<String>>(3)?,
            row.get::<_, Option<String>>(4)?,
            row.get::<_, i64>(5)?,
        ))
    })?;
    let mut summaries: HashMap<i64, MergeSummary> = HashMap::new();
    for row in rows {
        let (id, platform, rep_name, rep_handle, profile_name, saved) = row?;
        let summary = summaries.entry(id).or_insert_with(|| MergeSummary {
            name: profile_name
                .or(rep_name)
                .or(rep_handle)
                .unwrap_or_else(|| "unknown artist".into()),
            sources: Vec::new(),
            accounts: 0,
            saved: 0,
        });
        summary.accounts += 1;
        summary.saved += saved;
        if !summary.sources.contains(&platform) {
            summary.sources.push(platform);
        }
    }
    Ok(summaries)
}

/// Other artists that share a profile/account name or handle with this group.
fn same_name_artists(
    conn: &Connection,
    owner_id: i64,
    own_tokens: &HashSet<String>,
) -> Result<HashSet<i64>> {
    let mut stmt = conn.prepare(
        "SELECT i.artist_id, a.name, a.handle, ap.name AS profile_name
         FROM artist_identities i
         JOIN authors a ON a.id = i.author_id
         LEFT JOIN artist_profiles ap ON ap.author_id = i.artist_id
         WHERE i.artist_id <> ?1",
    )?;
    let rows = stmt.query_map([owner_id], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, Option<String>>(1)?,
            row.get::<_, Option<String>>(2)?,
            row.get::<_, Option<String>>(3)?,
        ))
    })?;
    let mut found = HashSet::new();
    for row in rows {
        let (id, account_name, handle, profile_name) = row?;
        if found.contains(&id) {
            continue;
        }
        let mut tokens = HashSet::new();
        add_name_tokens(
            &mut tokens,
            profile_name.as_deref().or(account_name.as_deref()),
            handle.as_deref(),
        );
        if account_name.as_deref() != profile_name.as_deref()
            && let Some(token) = account_name.as_deref().and_then(name_token)
        {
            tokens.insert(token);
        }
        if tokens.iter().any(|token| own_tokens.contains(token)) {
            found.insert(id);
        }
    }
    Ok(found)
}

/// Suggested artists to merge into the opened artist. Without a query they
/// share a name/handle or matched artwork (ordered by matching pairs); with a
/// query they are found through the same artist search as the Artists index.
pub(crate) fn merge_candidates(
    conn: &Connection,
    account_id: i64,
    search: &str,
    limit: i64,
) -> Result<Vec<MergeCandidate>> {
    get(conn, account_id)?;
    let profile = profile::load(conn, account_id)?;
    let owner_id = profile.artist_id;
    let owner = get(conn, owner_id)?;
    let members = accounts(conn, &owner)?;
    let member_ids: Vec<i64> = members.iter().map(|member| member.id).collect();

    let mut own_tokens = HashSet::new();
    if let Some(token) = profile.name.as_deref().and_then(name_token) {
        own_tokens.insert(token);
    }
    if let Some(token) = name_token(&owner.display()) {
        own_tokens.insert(token);
    }
    for member in &members {
        add_name_tokens(
            &mut own_tokens,
            member.name.as_deref(),
            member.handle.as_deref(),
        );
    }
    let same_name = same_name_artists(conn, owner_id, &own_tokens)?;
    let dismissed = merge_review::dismissed_artist_pairs(conn)?;
    let counts: HashMap<i64, i64> = super::duplicates::artist_match_counts(conn, &member_ids)?
        .into_iter()
        .filter(|(id, _)| {
            *id != owner_id && !merge_review::pair_is_dismissed(&dismissed, owner_id, *id)
        })
        .collect();

    let limit = limit.clamp(1, 50);
    let query = search.trim();
    let ids: Vec<i64> = if query.is_empty() {
        let mut ids: Vec<i64> = counts
            .keys()
            .copied()
            .chain(same_name.iter().copied())
            .filter(|id| !merge_review::pair_is_dismissed(&dismissed, owner_id, *id))
            .collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    } else {
        let filter = ArtistIndexFilter {
            search: query.to_owned(),
            ..Default::default()
        };
        index(conn, &filter, None, limit + 2)?
            .into_iter()
            .map(|row| row.id)
            .filter(|id| *id != owner_id)
            .take(limit as usize)
            .collect()
    };
    let summaries = merge_summaries(conn, &ids)?;
    let mut candidates: Vec<MergeCandidate> = ids
        .iter()
        .filter_map(|id| {
            summaries.get(id).map(|summary| MergeCandidate {
                id: *id,
                name: summary.name.clone(),
                sources: summary.sources.clone(),
                accounts: summary.accounts,
                saved: summary.saved,
                matching_artwork: counts.get(id).copied().unwrap_or(0),
                same_name: same_name.contains(id),
            })
        })
        .collect();
    if query.is_empty() {
        candidates.sort_by(|left, right| {
            right
                .matching_artwork
                .cmp(&left.matching_artwork)
                .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
                .then(left.id.cmp(&right.id))
        });
        candidates.truncate(limit as usize);
    }
    Ok(candidates)
}

/// Link every account of another artist into this artist's group. The opened
/// artist keeps its profile and tags; the moved accounts keep their own
/// dormant profile rows, so unlinking them later restores their original
/// identity. No posts, queues, watches or storage paths change.
pub(crate) fn merge_artist(
    conn: &mut Connection,
    artist_id: i64,
    other_artist_id: i64,
) -> Result<MergeOutcome> {
    locked_mutation(conn, |conn| {
        merge_artist_unlocked(conn, artist_id, other_artist_id)
    })
}

pub(super) fn merge_artist_unlocked(
    conn: &Connection,
    artist_id: i64,
    other_artist_id: i64,
) -> Result<MergeOutcome> {
    get(conn, artist_id)?;
    get(conn, other_artist_id)?;
    let target_id = profile::load(conn, artist_id)?.artist_id;
    let source_id = profile::load(conn, other_artist_id)?.artist_id;
    if target_id == source_id {
        return Err(Error::invalid(
            "These artists are already in the same group",
        ));
    }
    let target = get(conn, target_id)?;
    let source = get(conn, source_id)?;
    let target_accounts = accounts(conn, &target)?;
    let source_accounts = accounts(conn, &source)?;
    if target_accounts.len() + source_accounts.len() > MAX_ACCOUNTS {
        return Err(Error::invalid(format!(
            "Merging these artists would exceed the {MAX_ACCOUNTS}-account limit for one artist"
        )));
    }
    let group = match group_id(conn, target.id)? {
        Some(group) => group,
        None => {
            let create = match conn.dialect() {
                Dialect::MySql => "INSERT INTO artist_groups () VALUES () RETURNING id",
                _ => "INSERT INTO artist_groups DEFAULT VALUES RETURNING id",
            };
            let group = conn.insert_returning_id(create, [])?;
            insert_member(conn, target.id, group)?;
            conn.execute(
                "INSERT INTO artist_group_owners (group_id, author_id) VALUES (?1, ?2)",
                [group, target.id],
            )?;
            group
        }
    };
    let source_group = group_id(conn, source.id)?;
    for account in &source_accounts {
        let moved = conn.execute(
            "UPDATE artist_group_members SET group_id = ?1 WHERE author_id = ?2",
            [group, account.id],
        )?;
        if moved == 0 {
            insert_member(conn, account.id, group)?;
        }
    }
    if let Some(source_group) = source_group
        && source_group != group
    {
        conn.execute("DELETE FROM artist_groups WHERE id = ?1", [source_group])?;
    }
    let name = profile::load(conn, target.id)?
        .name
        .unwrap_or_else(|| target.display());
    Ok(MergeOutcome {
        artist_id: target.id,
        accounts: source_accounts.len() as i64,
        name,
    })
}

/// Merge several artists into one keeper in a single transaction. Any invalid,
/// duplicate or oversized target rolls the whole selection back.
pub(crate) fn merge_artists(
    conn: &mut Connection,
    artist_id: i64,
    other_artist_ids: &[i64],
) -> Result<MergeOutcome> {
    if other_artist_ids.is_empty() {
        return Err(Error::invalid("Choose at least one artist to merge"));
    }
    locked_mutation(conn, |conn| {
        let mut accounts = 0;
        let mut last = None;
        for other in other_artist_ids {
            let outcome = merge_artist_unlocked(conn, artist_id, *other)?;
            accounts += outcome.accounts;
            last = Some(outcome);
        }
        let mut outcome = last.ok_or_else(|| Error::invalid("Choose an artist to merge"))?;
        outcome.accounts = accounts;
        Ok(outcome)
    })
}

/// The unfiltered saved feed. The archive route goes through
/// [`saved_with_filter`]; this convenience form is kept for the live tests.
#[cfg(test)]
pub(crate) fn saved(
    conn: &Connection,
    accounts: &[Author],
    cursor: Option<(String, i64)>,
    limit: i64,
) -> Result<Vec<PostCard>> {
    let filter = super::posts::PostFilter {
        limit,
        ..Default::default()
    };
    saved_with_filter(conn, accounts, &filter, cursor)
}

/// The archive's saved feed with the caller's filters applied. The account
/// group's ids are the author scope, so the feed is still per-artist; an empty
/// account list yields no rows rather than an unscoped feed.
pub(crate) fn saved_with_filter(
    conn: &Connection,
    accounts: &[Author],
    filter: &super::posts::PostFilter,
    cursor: Option<(String, i64)>,
) -> Result<Vec<PostCard>> {
    let ids = accounts
        .iter()
        .map(|account| account.id)
        .collect::<Vec<_>>();
    super::posts::cards_before_for_authors(conn, &ids, filter, cursor)
}

pub(crate) struct SourceEntry {
    pub id: i64,
    pub source: String,
    pub source_id: String,
    pub title: Option<String>,
    pub url: Option<String>,
    pub rating: String,
    pub imported_at: String,
    pub saved_post_id: Option<i64>,
}

pub(crate) fn sources_in(
    conn: &Connection,
    accounts: &[Author],
    before: Option<i64>,
    limit: i64,
) -> Result<Vec<SourceEntry>> {
    if accounts.is_empty() {
        return Ok(Vec::new());
    }
    let dialect = conn.dialect();
    // Source identities are exact, even when MySQL compares its default
    // text columns case- and accent-insensitively.
    let mut identities = Vec::with_capacity(accounts.len());
    let mut values = Vec::with_capacity(2 * accounts.len() + 2);
    for account in accounts {
        let source = format!("?{}", values.len() + 1);
        let account_id = format!("?{}", values.len() + 2);
        let distinct = if dialect == Dialect::MySql {
            format!(
                " AND CAST(s.source AS BINARY) = CAST({source} AS BINARY)
                  AND CAST(s.author_source_id AS BINARY) = CAST({account_id} AS BINARY)"
            )
        } else {
            String::new()
        };
        identities.push(format!(
            "(s.source = {source} AND s.author_source_id = {account_id}{distinct})"
        ));
        values.extend([
            Value::Text(account.source.clone()),
            Value::Text(account.source_id.clone()),
        ]);
    }
    let identity = identities.join(" OR ");
    let cursor = dialect.as_int(&format!("?{}", values.len() + 1));
    let page_size = values.len() + 2;
    values.extend([
        before.map_or(Value::Null, Value::Integer),
        Value::Integer(limit),
    ]);
    let mut stmt = conn.prepare(&format!(
        "SELECT s.id, s.source, s.source_id, s.title, s.url, s.rating, s.imported_at,
                (SELECT MIN(link.post_id) FROM saved_post_sources link WHERE link.source_post_id = s.id)
         FROM source_posts s
         WHERE ({identity}) AND ({cursor} IS NULL OR s.id < {cursor})
         ORDER BY s.id DESC LIMIT ?{page_size}"
    ))?;
    stmt.query_map(values, |row| {
        Ok(SourceEntry {
            id: row.get(0)?,
            source: row.get(1)?,
            source_id: row.get(2)?,
            title: row.get(3)?,
            url: row.get(4)?,
            rating: row.get(5)?,
            imported_at: row.get(6)?,
            saved_post_id: row.get(7)?,
        })
    })?
    .collect()
}

/// One artist, including all its linked accounts and their watches.
pub(crate) struct ArtistIndexRow {
    pub id: i64,
    pub source: String,
    pub sources: Vec<String>,
    pub source_id: String,
    pub name: Option<String>,
    pub handle: Option<String>,
    pub url: Option<String>,
    pub saved: i64,
    pub source_records: i64,
    pub watches: i64,
    /// `none` (no watches), `active` (all enabled), `paused` (all disabled)
    /// or `mixed`.
    pub watch_state: &'static str,
}

#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub(crate) struct ArtistIndexFilter {
    pub search: String,
    /// Only artists with at least one account on this platform.
    pub platform: String,
    /// "yes" (has any watched source), "none", or one of the watch states
    /// "active", "paused" and "mixed". Empty or unknown values don't filter.
    pub watched: String,
}

/// Representatives matching the search text, comparing lowercase and
/// accent-folded keys with Cyrillic and kana romanized. Matching is substring
/// based, so prefixes work for names in either alphabet. The query may be in
/// either script: a Japanese name finds its romanized spelling and vice versa.
fn search_artist_ids(conn: &Connection, query: &str) -> Result<Vec<i64>> {
    let needle = crate::text::search_keys(query);
    if needle.iter().all(String::is_empty) {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare(
        "SELECT i.artist_id, alias.name, alias.handle, alias.source, alias.source_id,
                alias.url, ap.name, w.name, w.url
         FROM artist_identities i
         JOIN authors alias ON alias.id = i.author_id
         LEFT JOIN artist_profiles ap ON ap.author_id = alias.id
         LEFT JOIN watched_sources w ON w.author_id = alias.id",
    )?;
    let mut rows = stmt.query([])?;
    let mut matched = HashSet::new();
    while let Some(row) = rows.next()? {
        let artist_id: i64 = row.get(0)?;
        if matched.contains(&artist_id) {
            continue;
        }
        for column in 1..9 {
            let Some(value) = row.get::<_, Option<String>>(column)? else {
                continue;
            };
            let keys = crate::text::search_keys(&value);
            if keys
                .iter()
                .any(|key| needle.iter().any(|term| key.contains(term.as_str())))
            {
                matched.insert(artist_id);
                break;
            }
        }
    }
    let mut ids: Vec<i64> = matched.into_iter().collect();
    ids.sort_unstable();
    Ok(ids)
}

/// Page the representative IDs *before* expanding the matching groups. A hit
/// on any alias includes the entire artist, even at a one-row page boundary.
pub(crate) fn index(
    conn: &Connection,
    filter: &ArtistIndexFilter,
    cursor: Option<i64>,
    limit: i64,
) -> Result<Vec<ArtistIndexRow>> {
    let dialect = conn.dialect();
    let identified = identified_sql(dialect, "a.source", "a.source_id");
    // Source identities are exact, even when MySQL compares its default text
    // columns case- and accent-insensitively.
    let sources = if dialect == Dialect::MySql {
        "CAST(s.source AS BINARY) = CAST(a.source AS BINARY)
          AND CAST(s.author_source_id AS BINARY) = CAST(a.source_id AS BINARY)"
    } else {
        "s.source = a.source AND s.author_source_id = a.source_id"
    };
    let mut clauses = vec![
        identified,
        "(gm.group_id IS NULL OR owner.author_id = a.id)".into(),
    ];
    let mut values: Vec<Value> = Vec::new();
    let query = filter.search.trim();
    if !query.is_empty() {
        let ids = search_artist_ids(conn, query)?;
        if ids.is_empty() {
            clauses.push("1 = 0".into());
        } else {
            let start = values.len() + 1;
            clauses.push(format!("a.id IN {}", in_list(start, ids.len())));
            values.extend(ids.into_iter().map(Value::Integer));
        }
    }
    let platform = filter.platform.trim();
    if !platform.is_empty() {
        values.push(Value::Text(platform.to_owned()));
        clauses.push(format!(
            "a.id IN (SELECT pi.artist_id FROM artist_identities pi
                       JOIN authors account ON account.id = pi.author_id
                       WHERE account.source = ?{})",
            values.len()
        ));
    }
    let watched_has = |enabled: Option<bool>| {
        let enabled_sql = match enabled {
            Some(true) => " AND w.enabled = 1",
            Some(false) => " AND w.enabled = 0",
            None => "",
        };
        format!(
            "SELECT 1 FROM artist_identities wi
               JOIN watched_sources w ON w.author_id = wi.author_id
               WHERE wi.artist_id = a.id{enabled_sql}"
        )
    };
    let watched = match filter.watched.trim() {
        "yes" => Some(format!("EXISTS ({})", watched_has(None))),
        "none" => Some(format!("NOT EXISTS ({})", watched_has(None))),
        "active" => Some(format!(
            "EXISTS ({}) AND NOT EXISTS ({})",
            watched_has(Some(true)),
            watched_has(Some(false))
        )),
        "paused" => Some(format!(
            "EXISTS ({}) AND NOT EXISTS ({})",
            watched_has(Some(false)),
            watched_has(Some(true))
        )),
        "mixed" => Some(format!(
            "EXISTS ({}) AND EXISTS ({})",
            watched_has(Some(true)),
            watched_has(Some(false))
        )),
        _ => None,
    };
    if let Some(watched) = watched {
        clauses.push(watched);
    }
    if let Some(cursor) = cursor {
        values.push(Value::Integer(cursor));
        clauses.push(format!("a.id < ?{}", values.len()));
    }
    let page_size = values.len() + 1;
    values.push(Value::Integer(limit));
    let sql = format!(
        "WITH page AS (
            SELECT a.id, gm.group_id, a.source, a.source_id, COALESCE(ap.name, a.name) AS name,
                   a.handle, a.url
            FROM authors a
            LEFT JOIN artist_group_members gm ON gm.author_id = a.id
            LEFT JOIN artist_group_owners owner ON owner.group_id = gm.group_id
            LEFT JOIN artist_profiles ap ON ap.author_id = a.id
            WHERE {} ORDER BY a.id DESC LIMIT ?{page_size}
         )
         SELECT page.*, a.source AS platform,
                (SELECT COUNT(*) FROM posts p WHERE p.author_id = a.id) AS saved,
                (SELECT COUNT(*) FROM source_posts s WHERE {sources}) AS source_records,
                (SELECT COUNT(*) FROM watched_sources w WHERE w.author_id = a.id) AS watches,
                (SELECT COUNT(*) FROM watched_sources w
                  WHERE w.author_id = a.id AND w.enabled = 1) AS active_watches
         FROM page LEFT JOIN artist_group_members m ON m.group_id = page.group_id
         JOIN authors a ON a.id = COALESCE(m.author_id, page.id)
         ORDER BY page.id DESC, a.id",
        clauses.join(" AND ")
    );
    let mut stmt = conn.prepare(&sql)?;
    let mut artists: Vec<ArtistIndexRow> = Vec::new();
    let mut active = 0;
    let mut rows = stmt.query(values)?;
    while let Some(row) = rows.next()? {
        let id = row.get("id")?;
        if artists.last().is_none_or(|artist| artist.id != id) {
            active = 0;
            artists.push(ArtistIndexRow {
                id,
                source: row.get("source")?,
                sources: Vec::new(),
                source_id: row.get("source_id")?,
                name: row.get("name")?,
                handle: row.get("handle")?,
                url: row.get("url")?,
                saved: 0,
                source_records: 0,
                watches: 0,
                watch_state: "none",
            });
        }
        let artist = artists.last_mut().expect("artist just added");
        let platform = row.get("platform")?;
        if !artist.sources.contains(&platform) {
            artist.sources.push(platform);
        }
        artist.saved += row.get::<_, i64>("saved")?;
        artist.source_records += row.get::<_, i64>("source_records")?;
        artist.watches += row.get::<_, i64>("watches")?;
        active += row.get::<_, i64>("active_watches")?;
        artist.watch_state = if artist.watches == 0 {
            "none"
        } else if active == artist.watches {
            "active"
        } else if active == 0 {
            "paused"
        } else {
            "mixed"
        };
    }
    Ok(artists)
}

/// Platforms that have at least one identified account, for the index filter.
pub(crate) fn platforms(conn: &Connection) -> Result<Vec<String>> {
    let identified = identified_sql(conn.dialect(), "a.source", "a.source_id");
    let mut stmt = conn.prepare(&format!(
        "SELECT DISTINCT a.source FROM authors a WHERE {identified} ORDER BY a.source"
    ))?;
    stmt.query_map([], |row| row.get(0))?.collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::posts::{self, PostFilter};
    use crate::model::PostState;

    fn add_post(
        conn: &mut Connection,
        source_id: &str,
        artist: &str,
        title: &str,
    ) -> Result<(i64, i64)> {
        let mut post = crate::source::NormalizedPost::new("pixiv", source_id);
        post.title = Some(title.into());
        post.author = Some(PostAuthor {
            source_id: artist.into(),
            name: None,
            handle: None,
            url: None,
        });
        let (id, _) = posts::upsert(conn, &post, &[])?;
        let author = posts::get(conn, id)?.author.expect("a saved author").id;
        Ok((id, author))
    }

    #[test]
    fn the_saved_feed_combines_the_account_group_with_the_filters() {
        let db = crate::db::Db::open_in_memory().unwrap();
        let (first, second, foreign, group) = db
            .with(|conn| {
                let (first, artist) = add_post(conn, "1", "same", "cat nap")?;
                let (second, _) = add_post(conn, "2", "same", "dog day")?;
                let (foreign, _) = add_post(conn, "3", "other", "cat toy")?;
                posts::set_state(conn, second, PostState::Rejected)?;
                let group = accounts(conn, &get(conn, artist)?)?;
                Ok((first, second, foreign, group))
            })
            .unwrap();
        assert_eq!(
            group.len(),
            1,
            "a standalone artist is its own account group"
        );

        let saved = |filter: PostFilter| {
            db.with(|conn| saved_with_filter(conn, &group, &filter, None))
                .unwrap()
        };
        let ids = |filter: PostFilter| saved(filter).iter().map(|card| card.id).collect::<Vec<_>>();

        // the archive's default: every saved state, including rejected
        let all = PostFilter {
            limit: 10,
            ..Default::default()
        };
        assert_eq!(ids(all.clone()), vec![second, first]);
        assert!(!ids(all).contains(&foreign), "another artist stays out");

        let search = PostFilter {
            search: Some("cat".into()),
            limit: 10,
            ..Default::default()
        };
        assert_eq!(ids(search), vec![first]);

        let rejected = PostFilter {
            state: Some(PostState::Rejected),
            limit: 10,
            ..Default::default()
        };
        assert_eq!(ids(rejected), vec![second]);

        // the cursor still pages the filtered feed
        let page = saved(PostFilter {
            limit: 1,
            ..Default::default()
        });
        let cursor = db
            .with(|conn| posts::card_cursor(conn, page[0].id))
            .unwrap();
        let (imported_at, id) = cursor.split_once('|').expect("a card cursor");
        let cursor = (imported_at.to_string(), id.parse::<i64>().unwrap());
        let next = db
            .with(|conn| {
                saved_with_filter(
                    conn,
                    &group,
                    &PostFilter {
                        limit: 10,
                        ..Default::default()
                    },
                    Some(cursor),
                )
            })
            .unwrap();
        assert_eq!(
            next.iter().map(|card| card.id).collect::<Vec<_>>(),
            vec![first]
        );

        // no accounts means no feed, never an unscoped query
        db.with(|conn| {
            assert!(
                saved_with_filter(conn, &[], &PostFilter::default(), None)?.is_empty(),
                "an empty group must not widen the feed"
            );
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn merge_artist_keeps_the_opened_profile_and_leaves_the_source_dormant() {
        let db = crate::db::Db::open_in_memory().unwrap();
        db.with(|conn| {
            let target = create_manual(conn, "Target")?;
            let first = create_manual(conn, "Source")?;
            let second = create_manual(conn, "Source alt")?;
            let unrelated = create_manual(conn, "Unrelated")?;
            link_account(conn, first, second)?;
            profile::save(conn, target, "Curated", "", profile::MainSource::Default)?;
            profile::save(
                conn,
                first,
                "Source profile",
                "",
                profile::MainSource::Default,
            )?;
            profile::save(
                conn,
                unrelated,
                "Unrelated profile",
                "",
                profile::MainSource::Default,
            )?;

            // The candidate may be any account of its group; its whole group
            // joins the opened artist, which keeps its own profile.
            let outcome = merge_artist(conn, target, second)?;
            assert_eq!(outcome.artist_id, target);
            assert_eq!(outcome.accounts, 2);
            assert_eq!(outcome.name, "Curated");
            assert_eq!(
                accounts(conn, &get(conn, target)?)?
                    .iter()
                    .map(|account| account.id)
                    .collect::<Vec<_>>(),
                [target, first, second]
            );
            for id in [target, first, second] {
                assert_eq!(profile::load(conn, id)?.artist_id, target);
            }
            // While merged, every alias reads the opened artist's profile.
            assert_eq!(profile::load(conn, first)?.name.as_deref(), Some("Curated"));
            let groups: i64 =
                conn.query_row("SELECT COUNT(*) FROM artist_groups", [], |row| row.get(0))?;
            assert_eq!(groups, 1, "the source group is removed after moving");
            assert_eq!(accounts(conn, &get(conn, unrelated)?)?.len(), 1);
            assert!(matches!(
                merge_artist(conn, target, second),
                Err(Error::Invalid(_))
            ));
            assert!(matches!(
                merge_artist(conn, target, target),
                Err(Error::Invalid(_))
            ));

            // Unlinking the moved account restores its own dormant profile.
            unlink_account(conn, target, first)?;
            assert_eq!(profile::load(conn, first)?.artist_id, first);
            assert_eq!(
                profile::load(conn, first)?.name.as_deref(),
                Some("Source profile")
            );
            assert_eq!(accounts(conn, &get(conn, target)?)?.len(), 2);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn merge_artist_refuses_to_exceed_the_account_limit() {
        let db = crate::db::Db::open_in_memory().unwrap();
        db.with(|conn| {
            let target = create_manual(conn, "Target")?;
            for number in 0..15 {
                let account = create_manual(conn, &format!("Account {number}"))?;
                link_account(conn, target, account)?;
            }
            let other = create_manual(conn, "Other")?;
            let err = merge_artist(conn, target, other).unwrap_err().to_string();
            assert!(err.contains("16-account limit"), "{err}");
            assert_eq!(accounts(conn, &get(conn, target)?)?.len(), 16);
            assert_eq!(profile::load(conn, other)?.artist_id, other);
            Ok(())
        })
        .unwrap();
    }
}
