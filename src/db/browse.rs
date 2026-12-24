//! Delivery snapshots behind the in-app channel catalogue.
//!
//! The catalogue shows what Telegram already saw in a managed channel: rows in
//! `sends` with a stable destination and message id. It is a view of published
//! work, never a second archive browser, and every "is this safe to show?"
//! clause mirrors the archive's own rules.

use std::collections::{HashMap, HashSet};

use crate::db::sql::{Connection, OptionalExtension, params, params_from_iter, types::Value};
use chrono::{DateTime, NaiveDate, Utc};

use crate::error::Result;

use super::tags;

/// Bounded so a public request cannot walk an unbounded send history.
const ROW_LIMIT: i64 = 2000;
/// Tags shown on one catalogue card.
const CARD_TAGS: usize = 8;
/// Tag suggestions returned per page.
const FACET_TAGS: i64 = 40;

pub(crate) struct BrowseChannel {
    pub id: i64,
    pub alias: String,
    pub title: String,
    /// Protected channels never offer full-size catalogue copies.
    pub protect: bool,
    /// Posts with a confirmed, linkable delivery in this channel.
    pub indexed: i64,
}

pub(crate) fn channels(conn: &Connection) -> Result<Vec<BrowseChannel>> {
    let mut stmt = conn.prepare(
        "SELECT c.id, c.alias, c.title, c.protect, (
            SELECT COUNT(DISTINCT s.post_id) FROM sends s
            JOIN posts p ON p.id = s.post_id
            WHERE s.channel_id = c.id AND s.ok = 1 AND s.tg_message_ids <> ''
              AND s.sent_at >= p.imported_at AND p.state IN ('approved', 'archived')
         )
         FROM channels c ORDER BY c.id",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok(BrowseChannel {
            id: row.get(0)?,
            alias: row.get(1)?,
            title: row.get(2)?,
            protect: row.get::<_, i64>(3)? != 0,
            indexed: row.get(4)?,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

pub(crate) struct CatalogueFilter {
    pub channel_id: i64,
    /// Local author ID from a gallery link, not a name or an external ID.
    pub artist_id: Option<i64>,
    /// Mirrors `/ls`: guests without `allow_nsfw_browse` only see safe posts.
    pub allow_nsfw: bool,
    /// Guest preference: leave out posts whose effective tags say AI-generated.
    /// The same predicate drives the tag counts so paging stays consistent.
    pub hide_ai: bool,
    pub search: Option<String>,
    /// Every selected tag must be attached to the post.
    pub tags: Vec<String>,
    pub since: Option<NaiveDate>,
    pub until: Option<NaiveDate>,
}

pub(crate) struct Delivery {
    pub post_id: i64,
    pub send_id: i64,
    pub message_id: i32,
    pub sent_at: DateTime<Utc>,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub artist_url: Option<String>,
    pub username: Option<String>,
    pub chat_id: Option<i64>,
    /// The post carries sensitive content and belongs behind a consent cover
    /// wherever the catalogue shows its artwork.
    pub sensitive: bool,
}

/// One page of the catalogue plus the tag counts over the same filter.
pub(crate) struct CataloguePage {
    pub deliveries: Vec<Delivery>,
    pub facets: Vec<(String, i64)>,
    pub coverage_start: Option<NaiveDate>,
}

const FROM_SQL: &str = "FROM sends s \
     JOIN posts p ON p.id = s.post_id \
     LEFT JOIN authors a ON a.id = p.author_id \
     LEFT JOIN artist_identities ai ON ai.author_id = a.id \
     LEFT JOIN authors rep ON rep.id = ai.artist_id \
     LEFT JOIN artist_profiles ap ON ap.author_id = ai.artist_id";

const ARTIST_NAME_SQL: &str = "COALESCE(ap.name, rep.name, rep.handle, a.name, a.handle)";

/// What a guest may see unless the archive lets them browse sensitive posts.
/// Shared by the catalogue page and the full-size media check so the two can
/// never disagree about what is eligible. `sensitive` is a reserved word in
/// MySQL, so the column name comes from the dialect.
fn sfw_clauses(dialect: crate::db::sql::Dialect) -> Vec<String> {
    let mut clauses = sensitive_clauses(dialect);
    clauses.push("(a.blocked IS NULL OR a.blocked = 0)".to_string());
    clauses
}

/// The content part of `sfw_clauses`: everything that puts a post behind a
/// consent cover. Author blocking stays out of it — a blocked author is an
/// archive decision, not something the post itself carries.
fn sensitive_clauses(dialect: crate::db::sql::Dialect) -> Vec<String> {
    let sensitive = dialect.quote("sensitive");
    vec![
        "p.rating = 'sfw'".to_string(),
        "(p.nsfw_override IS NULL OR p.nsfw_override <> 1)".to_string(),
        format!("NOT EXISTS (SELECT 1 FROM media m WHERE m.post_id = p.id AND m.{sensitive} = 1)"),
        "NOT EXISTS (SELECT 1 FROM visible_post_tag_links pt \
     JOIN tags t ON t.id = pt.tag_id \
     JOIN tag_rules r ON r.tag = t.name \
     WHERE pt.post_id = p.id AND r.action IN ('block', 'nsfw'))"
            .to_string(),
    ]
}

/// True unless this exact occurrence was hidden from outgoing copies. The
/// occurrence is the index among media rows with the same hash, matching
/// `gallery_media` below.
const HIDDEN_MEDIA_CLAUSE: &str = "NOT EXISTS (\
     SELECT 1 FROM media_hidden_sources h \
     WHERE h.post_id = m.post_id AND h.blob_hash = m.blob_hash \
       AND h.occurrence = (SELECT COUNT(*) FROM media prior \
           WHERE prior.post_id = m.post_id AND prior.blob_hash = m.blob_hash \
             AND prior.ordinal < m.ordinal))";

/// `(WHERE …, bound values)` shared by the row, facet and coverage queries so
/// the three can never disagree about what is browsable.
fn filter_sql(dialect: crate::db::sql::Dialect, filter: &CatalogueFilter) -> (String, Vec<Value>) {
    let mut clauses: Vec<String> = vec![
        "s.channel_id = ?".into(),
        "s.ok = 1".into(),
        "s.tg_message_ids <> ''".into(),
        "s.sent_at >= p.imported_at".into(),
        "p.state IN ('approved', 'archived')".into(),
    ];
    let mut values = vec![Value::Integer(filter.channel_id)];
    if let Some(id) = filter.artist_id {
        // Resolve both ends against current membership. Missing and anonymous
        // anchors yield NULL, never an unfiltered channel or a bucket of unknowns.
        let identified = super::artists::identified_sql(dialect, "src.source", "src.source_id");
        clauses.push(format!(
            "ai.artist_id = (SELECT anchor.artist_id FROM artist_identities anchor \
             JOIN authors src ON src.id = anchor.author_id \
             WHERE anchor.author_id = ? AND {identified})"
        ));
        values.push(Value::Integer(id));
    }
    if !filter.allow_nsfw {
        clauses.extend(sfw_clauses(dialect));
    }
    if filter.hide_ai {
        clauses.push(
            "p.id NOT IN (SELECT pt.post_id FROM visible_post_tag_links pt \
              JOIN tags t ON t.id = pt.tag_id WHERE t.name = ?)"
                .into(),
        );
        values.push(Value::Text(tags::AI_GENERATED.into()));
    }
    if let Some(search) = filter.search.as_deref().filter(|search| !search.is_empty()) {
        clauses.push(format!(
            "(p.title {like} ? {escape} \
              OR {ARTIST_NAME_SQL} {like} ? {escape} \
              OR p.id IN (SELECT pt.post_id FROM visible_post_tag_links pt \
                          JOIN tags t ON t.id = pt.tag_id WHERE t.name {like} ? {escape}))",
            like = dialect.like(),
            escape = dialect.like_escape()
        ));
        let like = format!("%{}%", escape_like(search));
        values.push(Value::Text(like.clone()));
        values.push(Value::Text(like.clone()));
        values.push(Value::Text(like));
    }
    for tag in &filter.tags {
        clauses.push(
            "p.id IN (SELECT pt.post_id FROM visible_post_tag_links pt \
                      JOIN tags t ON t.id = pt.tag_id WHERE t.name = ?)"
                .into(),
        );
        values.push(Value::Text(tag.clone()));
    }
    if let Some(since) = filter.since {
        clauses.push("s.sent_at >= ?".into());
        values.push(Value::Text(format!("{since}T00:00:00+00:00")));
    }
    if let Some(until) = filter.until {
        clauses.push("s.sent_at < ?".into());
        values.push(Value::Text(format!(
            "{}T00:00:00+00:00",
            until.succ_opt().unwrap_or(until)
        )));
    }
    let where_sql = format!(" WHERE {}", clauses.join(" AND "));
    (where_sql, values)
}

/// Newest confirmed deliveries for the channel, deduplicated per post.
pub(crate) fn page(
    conn: &Connection,
    filter: &CatalogueFilter,
    cursor: Option<(String, i64)>,
    limit: i64,
) -> Result<CataloguePage> {
    let (mut where_sql, mut values) = filter_sql(conn.dialect(), filter);
    if let Some((sent_at, send_id)) = cursor {
        where_sql.push_str(" AND (s.sent_at, s.id) < (?, ?)");
        values.push(Value::Text(sent_at));
        values.push(Value::Integer(send_id));
    }
    let mut stmt = conn.prepare(&format!(
        "SELECT p.id, s.id, s.tg_message_ids, s.sent_at, p.title, \
                {ARTIST_NAME_SQL} AS artist, a.url AS artist_url, \
                s.delivery_username, s.delivery_chat_id, \
                NOT ({sensitive}) AS post_sensitive \
         {FROM_SQL}{where_sql} \
         ORDER BY s.sent_at DESC, s.id DESC LIMIT {ROW_LIMIT}",
        sensitive = sensitive_clauses(conn.dialect()).join(" AND "),
    ))?;
    let rows = stmt.query_map(params_from_iter(values.iter()), |row| {
        let ids: String = row.get(2)?;
        let date: String = row.get(3)?;
        Ok((
            row.get::<_, i64>(0)?, // post_id
            row.get::<_, i64>(1)?, // send_id
            ids,
            date,
            row.get::<_, Option<String>>(4)?, // title
            row.get::<_, Option<String>>(5)?, // artist
            row.get::<_, Option<String>>(6)?, // artist_url
            row.get::<_, Option<String>>(7)?, // username
            row.get::<_, Option<i64>>(8)?,    // chat_id
            row.get::<_, bool>(9)?,           // sensitive
        ))
    })?;
    let mut seen = HashSet::new();
    let mut deliveries = Vec::new();
    for row in rows {
        let (post_id, send_id, ids, date, title, artist, artist_url, username, chat_id, sensitive) =
            row?;
        if seen.contains(&post_id) {
            continue;
        }
        let Some(message_id) = super::reputation::parse_message_ids(&ids)
            .first()
            .copied()
            .filter(|id| *id > 0)
        else {
            continue;
        };
        let Some(sent_at) = super::parse_ts(&date) else {
            continue;
        };
        seen.insert(post_id);
        deliveries.push(Delivery {
            post_id,
            send_id,
            message_id,
            sent_at,
            title,
            artist,
            artist_url,
            username,
            chat_id,
            sensitive,
        });
        if deliveries.len() as i64 >= limit {
            break;
        }
    }

    // Tag counts over the whole filter, not just the page, so suggestions stay
    // stable while paging.
    let (where_sql, values) = filter_sql(conn.dialect(), filter);
    let mut stmt = conn.prepare(&format!(
        "SELECT t.name, COUNT(DISTINCT p.id) AS n \
         {FROM_SQL} \
         JOIN visible_post_tag_links pt ON pt.post_id = p.id \
         JOIN tags t ON t.id = pt.tag_id{where_sql} \
         GROUP BY t.id ORDER BY n DESC, t.name LIMIT {FACET_TAGS}",
    ))?;
    let facet_rows = stmt.query_map(params_from_iter(values.iter()), |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
    })?;
    let mut facets = Vec::new();
    for row in facet_rows {
        facets.push(row?);
    }

    // Coverage describes this artist's catalogue (or the whole channel)
    // before applying search, tag and date filters.
    let (where_sql, values) = filter_sql(conn.dialect(), &browse_channel_filter(filter));
    let mut stmt = conn.prepare(&format!("SELECT MIN(s.sent_at) {FROM_SQL}{where_sql}",))?;
    let coverage: Option<String> = stmt
        .query_row(params_from_iter(values.iter()), |row| row.get(0))
        .unwrap_or(None);

    Ok(CataloguePage {
        deliveries,
        facets,
        coverage_start: coverage
            .as_deref()
            .and_then(super::parse_ts)
            .map(|ts| ts.date_naive()),
    })
}

/// One item from a post's outgoing gallery.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct GalleryItem {
    pub hash: String,
    pub is_video: bool,
    pub poster: Option<String>,
}

/// The outgoing gallery of each post, in archive order: hidden sources are
/// skipped, and a video keeps its poster beside the video blob.
///
/// This is the post's current visible archive gallery, not a snapshot of the
/// exact bytes that went to Telegram: a confirmed delivery makes the post
/// browsable, but active merges and compressed derivatives are not replayed.
/// An item that was merged or compressed for publishing still appears here as
/// its original archived file.
pub(crate) fn gallery_media(
    conn: &Connection,
    ids: &[i64],
) -> Result<HashMap<i64, Vec<GalleryItem>>> {
    let mut out: HashMap<i64, Vec<GalleryItem>> = HashMap::new();
    if ids.is_empty() {
        return Ok(out);
    }
    let slots = vec!["?"; ids.len()].join(",");
    let mut stmt = conn.prepare(&format!(
        "SELECT post_id, ordinal, blob_hash, is_video, poster_hash \
         FROM media WHERE post_id IN ({slots}) ORDER BY post_id, ordinal",
    ))?;
    let rows = stmt.query_map(params_from_iter(ids.iter().copied()), |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(2)?,
            row.get::<_, i64>(3)? != 0,
            row.get::<_, Option<String>>(4)?,
        ))
    })?;
    let mut media: HashMap<i64, Vec<(String, bool, Option<String>)>> = HashMap::new();
    for row in rows {
        let (post_id, hash, is_video, poster) = row?;
        media
            .entry(post_id)
            .or_default()
            .push((hash, is_video, poster));
    }
    let mut stmt = conn.prepare(&format!(
        "SELECT post_id, blob_hash, occurrence FROM media_hidden_sources WHERE post_id IN ({slots})",
    ))?;
    let rows = stmt.query_map(params_from_iter(ids.iter().copied()), |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?,
        ))
    })?;
    let mut hidden: HashSet<(i64, String, i64)> = HashSet::new();
    for row in rows {
        let (post_id, hash, occurrence) = row?;
        hidden.insert((post_id, hash, occurrence));
    }
    for (post_id, items) in media {
        let mut seen_hashes: HashMap<String, i64> = HashMap::new();
        let mut visible = Vec::new();
        for (hash, is_video, poster) in items {
            let occurrence = *seen_hashes
                .entry(hash.clone())
                .and_modify(|n| {
                    *n += 1;
                })
                .or_insert(0);
            if hidden.contains(&(post_id, hash.clone(), occurrence)) {
                continue;
            }
            visible.push(GalleryItem {
                hash,
                is_video,
                poster,
            });
        }
        out.insert(post_id, visible);
    }
    Ok(out)
}

/// Whether `hash` is one outgoing media item of a post this viewer may see:
/// a confirmed delivery in `channel_id`, an archive state the catalogue shows,
/// the same NSFW rules as the catalogue, and no hidden source.
pub(crate) fn media_is_browsable(
    conn: &Connection,
    channel_id: i64,
    hash: &str,
    allow_nsfw: bool,
) -> Result<bool> {
    let mut clauses: Vec<String> = vec![
        "s.channel_id = ?1".into(),
        "m.blob_hash = ?2".into(),
        // A protected channel never allows saved copies, so a Browse link
        // must stop the moment protection is switched on.
        "c.protect = 0".into(),
        "s.ok = 1".into(),
        "s.tg_message_ids <> ''".into(),
        "s.sent_at >= p.imported_at".into(),
        "p.state IN ('approved', 'archived')".into(),
        HIDDEN_MEDIA_CLAUSE.into(),
    ];
    if !allow_nsfw {
        clauses.extend(sfw_clauses(conn.dialect()));
    }
    let sql = format!(
        "SELECT 1 FROM sends s \
         JOIN posts p ON p.id = s.post_id \
         LEFT JOIN authors a ON a.id = p.author_id \
         JOIN media m ON m.post_id = p.id \
         JOIN channels c ON c.id = s.channel_id \
         WHERE {} LIMIT 1",
        clauses.join(" AND ")
    );
    let found: Option<i64> = conn
        .query_row(&sql, params![channel_id, hash], |row| row.get(0))
        .optional()?;
    Ok(found.is_some())
}

/// Tags shown on each card, in the archive's own order.
pub(crate) fn card_tags(conn: &Connection, ids: &[i64]) -> Result<HashMap<i64, Vec<String>>> {
    let mut out: HashMap<i64, Vec<String>> = HashMap::new();
    if ids.is_empty() {
        return Ok(out);
    }
    let slots = vec!["?"; ids.len()].join(",");
    let mut stmt = conn.prepare(&format!(
        "SELECT pt.post_id, t.name FROM visible_post_tag_links pt \
         JOIN tags t ON t.id = pt.tag_id \
         WHERE pt.post_id IN ({slots}) GROUP BY pt.post_id, pt.tag_id, t.name \
         ORDER BY pt.post_id, MIN(pt.position), pt.tag_id"
    ))?;
    let rows = stmt.query_map(params_from_iter(ids.iter().copied()), |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
    })?;
    for row in rows {
        let (post_id, tag) = row?;
        let entry = out.entry(post_id).or_default();
        if entry.len() < CARD_TAGS {
            entry.push(tag);
        }
    }
    Ok(out)
}

/// Posts whose effective tags mark them AI-generated. This reads the same
/// visible tag view as the catalogue filter, so the card badge and the
/// "Hide AI-generated" switch can never disagree; tags inherited from the
/// artist count exactly like tags attached to the post.
pub(crate) fn ai_generated(conn: &Connection, ids: &[i64]) -> Result<HashSet<i64>> {
    let mut out = HashSet::new();
    if ids.is_empty() {
        return Ok(out);
    }
    let slots = vec!["?"; ids.len()].join(",");
    let mut stmt = conn.prepare(&format!(
        "SELECT DISTINCT pt.post_id FROM visible_post_tag_links pt \
         JOIN tags t ON t.id = pt.tag_id \
         WHERE pt.post_id IN ({slots}) AND t.name = ?"
    ))?;
    let mut values: Vec<Value> = ids.iter().copied().map(Value::Integer).collect();
    values.push(Value::Text(tags::AI_GENERATED.into()));
    let rows = stmt.query_map(params_from_iter(values.iter()), |row| row.get::<_, i64>(0))?;
    for row in rows {
        out.insert(row?);
    }
    Ok(out)
}

/// The first media item that was actually part of the outgoing gallery:
/// hidden sources are skipped, and a video contributes its poster.
pub(crate) fn thumbs(conn: &Connection, ids: &[i64]) -> Result<HashMap<i64, Option<String>>> {
    Ok(gallery_media(conn, ids)?
        .into_iter()
        .map(|(post_id, items)| {
            let thumb = items.into_iter().next().and_then(|item| {
                if item.is_video {
                    item.poster
                } else {
                    Some(item.hash)
                }
            });
            (post_id, thumb)
        })
        .collect())
}

fn escape_like(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Keep the catalogue scope and safety rules, without search or date terms.
fn browse_channel_filter(filter: &CatalogueFilter) -> CatalogueFilter {
    CatalogueFilter {
        channel_id: filter.channel_id,
        artist_id: filter.artist_id,
        allow_nsfw: filter.allow_nsfw,
        hide_ai: false,
        search: None,
        tags: Vec::new(),
        since: None,
        until: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{Db, artists};

    fn catalogue() -> Result<Db> {
        let db = Db::open_in_memory()?;
        db.with(|conn| {
            conn.execute_batch(
                "INSERT INTO authors (id, source, source_id, name, created_at) VALUES
                    (1, 'pixiv', 'first', 'First', '2026-01-01'),
                    (2, 'fanbox', 'second', 'Second', '2026-01-01'),
                    (3, 'pixiv', 'other', 'Second', '2026-01-01'),
                    (4, 'local', 'unknown', 'Unknown', '2026-01-01'),
                    (5, 'telegram_forward', 'hidden:sender', 'Hidden', '2026-01-01');
                 INSERT INTO channels (id, alias, title, tg_id, created_at)
                    VALUES (1, 'art', 'Art', '@art_test', '2026-01-01');
                 INSERT INTO posts (id, source, source_id, author_id, state, imported_at, updated_at)
                    SELECT id, source, source_id, id, 'approved', created_at, created_at FROM authors;
                 INSERT INTO sends (id, channel_id, post_id, sent_at, ok, tg_message_ids, delivery_username)
                    SELECT id, 1, id, '2026-01-02T00:00:00+00:00', 1, id, 'art_test' FROM posts;
                 INSERT INTO tags (id, name) VALUES (1, 'ink'), (2, 'other'), (3, 'ai_generated');
                 INSERT INTO post_tags (post_id, tag_id) VALUES (1, 1), (3, 2), (2, 3);
                 INSERT INTO artist_tags (author_id, tag_id) VALUES (2, 1);",
            )?;
            artists::link_account(conn, 2, 1)
        })?;
        Ok(db)
    }

    fn filter(artist_id: Option<i64>) -> CatalogueFilter {
        CatalogueFilter {
            channel_id: 1,
            artist_id,
            allow_nsfw: false,
            hide_ai: false,
            search: None,
            tags: Vec::new(),
            since: None,
            until: None,
        }
    }

    #[test]
    fn gallery_follows_current_group_not_matching_names_or_anonymous_accounts() -> Result<()> {
        catalogue()?.with(|conn| {
            assert_eq!(page(conn, &filter(None), None, 10)?.deliveries.len(), 5);
            for id in [4, 5, 999] {
                let empty = page(conn, &filter(Some(id)), None, 10)?;
                assert!(empty.deliveries.is_empty());
                assert!(empty.facets.is_empty());
                assert!(empty.coverage_start.is_none());
            }
            let first = page(conn, &filter(Some(1)), None, 1)?;
            assert_eq!(first.deliveries[0].post_id, 2);
            assert_eq!(
                first.facets,
                [("ink".into(), 2), ("ai_generated".into(), 1)]
            );
            let row = &first.deliveries[0];
            let cursor = (row.sent_at.to_rfc3339(), row.send_id);
            let second = page(conn, &filter(Some(2)), Some(cursor), 10)?;
            assert_eq!(second.deliveries.len(), 1);
            assert_eq!(second.deliveries[0].post_id, 1);
            assert_eq!(second.deliveries[0].artist.as_deref(), Some("Second"));
            assert_eq!(card_tags(conn, &[1])?[&1], ["ink"]);

            artists::unlink_account(conn, 2, 1)?;
            let solo = page(conn, &filter(Some(1)), None, 10)?;
            assert_eq!(solo.deliveries.len(), 1);
            assert_eq!(solo.deliveries[0].artist.as_deref(), Some("First"));
            Ok(())
        })
    }

    #[test]
    fn gallery_searches_the_public_name_and_keeps_safety_and_tag_filters() -> Result<()> {
        catalogue()?.with(|conn| {
            conn.execute_batch(
                "INSERT INTO artist_profiles (author_id, name, description) VALUES (2, 'Shared', 'Private');
                 UPDATE posts SET rating = 'nsfw' WHERE id = 1;",
            )?;
            let mut query = filter(Some(1));
            query.search = Some("shared".into());
            query.tags = vec!["ink".into()];
            let safe = page(conn, &query, None, 10)?;
            assert_eq!(safe.deliveries.len(), 1);
            assert_eq!(safe.deliveries[0].post_id, 2);
            assert_eq!(safe.deliveries[0].artist.as_deref(), Some("Shared"));
            query.hide_ai = true;
            assert!(page(conn, &query, None, 10)?.facets.is_empty());
            query.allow_nsfw = true;
            let allowed = page(conn, &query, None, 10)?;
            assert_eq!(allowed.deliveries.len(), 1);
            assert_eq!(allowed.deliveries[0].post_id, 1);
            assert_eq!(allowed.deliveries[0].artist.as_deref(), Some("Shared"));
            query.search = Some("private".into());
            assert!(page(conn, &query, None, 10)?.deliveries.is_empty());
            Ok(())
        })
    }
}
