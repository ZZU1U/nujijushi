//! Post/author/media persistence.
use crate::db::sql::{
    Connection, Dialect, OptionalExtension, Row, TransactionBehavior, params, params_from_iter,
};

use crate::db::sql::types::Value;
use chrono::{DateTime, Utc};

use crate::error::{Error, Result};
use crate::model::{ArtistCredit, Author, MediaItem, Post, PostCard, PostState, Rating};
use crate::source::NormalizedPost;

use super::{fmt_ts, get_bool, get_ts, get_ts_required, tags};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewMedia {
    pub blob_hash: String,
    pub ext: String,
    pub mime: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub bytes: i64,
    pub is_video: bool,
    pub poster_hash: Option<String>,
    /// Source-side "this item is sensitive" flag.
    pub sensitive: bool,
    /// This item's own extractor metadata (JSON), when the source wrote one.
    pub meta_json: Option<String>,
}

impl From<&MediaItem> for NewMedia {
    fn from(item: &MediaItem) -> Self {
        Self {
            blob_hash: item.blob_hash.clone(),
            ext: item.ext.clone(),
            mime: item.mime.clone(),
            width: item.width,
            height: item.height,
            bytes: item.bytes,
            is_video: item.is_video,
            poster_hash: item.poster_hash.clone(),
            sensitive: item.sensitive,
            meta_json: item.meta_json.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SentFilter {
    /// Every post, sent or not (the CLI default).
    #[default]
    Any,
    /// Hide posts that already went out on a channel — the web grid's default,
    /// because a curated archive is mostly "what is still to publish".
    NotSent,
    /// Only posts that already went out.
    Sent,
    NotQueued,
}

#[derive(Debug, Clone, Default)]
pub struct PostFilter {
    pub state: Option<PostState>,
    pub source: Option<String>,
    pub tags: Vec<String>,
    pub nsfw: Option<bool>,
    pub ai_generated: Option<bool>,
    pub author_id: Option<i64>,
    /// Restrict the feed to a set of author accounts, e.g. one artist's linked
    /// accounts. Empty means no extra clause (the filter's default).
    pub author_ids: Vec<i64>,
    pub search: Option<String>,
    pub sent: SentFilter,
    /// Hide `rejected` posts — the web grid's default, because a rejected post
    /// is one the curator already said no to. A post with an explicit state
    /// filter ignores this, so `?state=rejected` still lists them.
    pub without_rejected: bool,
    pub limit: i64,
    pub offset: i64,
}

// Join by the original author for both single and batched reads. The owner's
// profile is independent of every account's import metadata and storage key.
pub(super) const CREDIT_JOINS: &str = "
    LEFT JOIN artist_group_members gm ON gm.author_id = a.id
    LEFT JOIN artist_group_owners goa ON goa.group_id = gm.group_id
    LEFT JOIN authors rep ON rep.id = goa.author_id
    LEFT JOIN artist_profiles ap ON ap.author_id = COALESCE(rep.id, a.id)
    LEFT JOIN authors ma ON ma.id = ap.main_account_id
    LEFT JOIN watched_sources wa ON wa.id = ap.main_watch_id";

const ARTIST_JOINS: &str = "
    LEFT JOIN authors a ON a.id = p.author_id
    LEFT JOIN artist_group_members gm ON gm.author_id = a.id
    LEFT JOIN artist_group_owners goa ON goa.group_id = gm.group_id
    LEFT JOIN authors rep ON rep.id = goa.author_id
    LEFT JOIN artist_profiles ap ON ap.author_id = COALESCE(rep.id, a.id)";

/// Columns [`credited_post`] reads. A caller with its own projection adds
/// these and [`CREDIT_JOINS`] rather than duplicating the credit rule.
pub(super) const CREDIT_COLUMNS: &str = "
    COALESCE(rep.id, a.id) AS artist_id,
    COALESCE(ap.name, rep.name, rep.handle) AS credit_name,
    COALESCE(wa.url, ma.url) AS credit_url, ma.source AS main_platform,
    ma.source_id AS main_source_id, ma.handle AS main_handle";

const POST_COLUMNS: &str = "
    p.id, p.source, p.source_id, p.url, p.title, p.description, p.rating, p.posted_at,
    p.imported_at, p.nsfw_override, p.state, p.notes, p.caption_url,
    a.id AS author_id, a.source AS author_source, a.source_id AS author_source_id,
    a.name AS author_name, a.handle AS author_handle, a.url AS author_url,
    a.blocked AS author_blocked, COALESCE(rep.id, a.id) AS artist_id,
    COALESCE(ap.name, rep.name, rep.handle) AS credit_name,
    COALESCE(wa.url, ma.url) AS credit_url, ma.source AS main_platform,
    ma.source_id AS main_source_id, ma.handle AS main_handle";

fn post_select() -> String {
    format!(
        "SELECT {POST_COLUMNS} FROM posts p {ARTIST_JOINS}
         LEFT JOIN authors ma ON ma.id = ap.main_account_id
         LEFT JOIN watched_sources wa ON wa.id = ap.main_watch_id"
    )
}

pub(super) fn credited_post(row: &Row) -> Result<Post> {
    let mut post = post_from_row(row)?;
    if let Some(author) = &mut post.author
        && super::artists::is_identified(&author.source, &author.source_id)
    {
        let mut url =
            crate::source::safe_author_url(row.get::<_, Option<String>>("credit_url")?.as_deref());
        if url.is_none()
            && let Some(source) = row.get::<_, Option<String>>("main_platform")?
        {
            url = crate::source::watch::inferred_profile(
                &source,
                &row.get::<_, String>("main_source_id")?,
                row.get::<_, Option<String>>("main_handle")?.as_deref(),
            );
        }
        author.credit = Some(ArtistCredit {
            id: row.get("artist_id")?,
            name: row.get("credit_name")?,
            url,
        });
    }
    Ok(post)
}

pub(super) fn post_from_row(row: &Row) -> Result<Post> {
    let author_id: Option<i64> = row.get("author_id")?;
    let author = match author_id {
        Some(id) => Some(Author {
            id,
            source: row.get("author_source")?,
            source_id: row.get("author_source_id")?,
            name: row.get("author_name")?,
            handle: row.get("author_handle")?,
            url: row.get("author_url")?,
            blocked: get_bool(row, "author_blocked")?,
            credit: None,
        }),
        None => None,
    };

    Ok(Post {
        id: row.get("id")?,
        source: row.get("source")?,
        source_id: row.get("source_id")?,
        url: row.get("url")?,
        caption_url: row.get("caption_url")?,
        author,
        title: row.get("title")?,
        description: row.get("description")?,
        rating: Rating::parse(&row.get::<_, String>("rating")?),
        posted_at: get_ts(row, "posted_at")?,
        imported_at: get_ts_required(row, "imported_at")?,
        nsfw_override: row.get::<_, Option<i64>>("nsfw_override")?.map(|v| v != 0),
        state: PostState::parse(&row.get::<_, String>("state")?),
        notes: row.get("notes")?,
        tags: Vec::new(),
        media: Vec::new(),
    })
}

pub(super) fn media_from_row(row: &Row) -> Result<MediaItem> {
    Ok(MediaItem {
        id: row.get("id")?,
        post_id: row.get("post_id")?,
        ordinal: row.get("ordinal")?,
        blob_hash: row.get("blob_hash")?,
        ext: row.get("ext")?,
        mime: row.get("mime")?,
        width: row.get::<_, Option<i64>>("width")?.map(|v| v as u32),
        height: row.get::<_, Option<i64>>("height")?.map(|v| v as u32),
        bytes: row.get("bytes")?,
        is_video: get_bool(row, "is_video")?,
        poster_hash: row.get("poster_hash")?,
        sensitive: get_bool(row, "sensitive")?,
        meta_json: row.get("meta_json")?,
    })
}

/// Insert or refresh a post. Returns (post_id, created).
pub fn upsert(
    conn: &mut Connection,
    np: &NormalizedPost,
    media: &[NewMedia],
) -> Result<(i64, bool)> {
    super::transaction(conn, |conn| {
        let (id, created, _) = upsert_post(conn, np, media)?;
        let (source_id, _) = super::source_posts::store(conn, np, media, None, false)?;
        super::source_posts::link(conn, id, source_id)?;
        Ok((id, created))
    })
}

#[derive(Debug)]
pub struct StoredImport {
    pub post_id: Option<i64>,
    pub source_post_id: Option<i64>,
    pub created: bool,
    pub suggestion: Option<super::reputation::Suggestion>,
    pub gallery_edits_reset: bool,
}

/// Apply archive changes and import-time curation in the same commit. Watched
/// imports and matched guest suggestions leave an existing post untouched.
pub fn store_import(
    conn: &mut Connection,
    post: &NormalizedPost,
    media: &[NewMedia],
    submitted_by: Option<i64>,
    insert_only: bool,
    config: &crate::config::Config,
) -> Result<StoredImport> {
    use super::{reputation, source_posts};

    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if insert_only && let Some(source_id) = source_posts::find(&tx, &post.source, &post.source_id)?
    {
        return Ok(StoredImport {
            post_id: if config.create_saved_post {
                find_by_source_id(&tx, &post.source, &post.source_id)?
            } else {
                None
            },
            source_post_id: Some(source_id),
            created: false,
            suggestion: None,
            gallery_edits_reset: false,
        });
    }
    // Archive-only refreshes the independent source, never the saved copy. In
    // particular it must not approve a post or record a publication suggestion.
    if !config.create_saved_post {
        let (source_id, created) = source_posts::store(&tx, post, media, submitted_by, true)?;
        tx.commit()?;
        return Ok(StoredImport {
            post_id: None,
            source_post_id: Some(source_id),
            created,
            suggestion: None,
            gallery_edits_reset: false,
        });
    }
    let guest = match submitted_by {
        Some(user) if reputation::is_guest(&tx, &config.access, user)? => Some(user),
        _ => None,
    };
    let rated_guest = guest.filter(|_| config.guest_reputation);
    if let Some(user) = rated_guest
        && let Some(matched) = reputation::match_suggestion(
            &tx,
            &config.access,
            &post.source,
            &post.source_id,
            media,
            user,
        )?
    {
        tx.commit()?;
        return Ok(StoredImport {
            post_id: matched.post_id,
            source_post_id: None,
            created: false,
            suggestion: Some(matched.status),
            gallery_edits_reset: false,
        });
    }
    let (id, created, gallery_edits_reset) = upsert_post(&tx, post, media)?;
    // Recurring media rules hide newly imported (or re-imported) artwork by an
    // author. Removing a rule never unhides older rows; this only re-applies
    // current rules, and hiding is an idempotent INSERT OR IGNORE.
    super::recurring::apply_to_post(&tx, id)?;
    let (source_id, _) = source_posts::store(&tx, post, media, submitted_by, false)?;
    source_posts::link(&tx, id, source_id)?;
    if created {
        tx.execute(
            "UPDATE posts SET operator_import = ?1 WHERE id = ?2",
            params![guest.is_none(), id],
        )?;
    }
    if let Some(user) = submitted_by {
        set_submitted_by(&tx, id, user)?;
    }
    let rules = tags::TagRules::load(&tx)?;
    let post_tags = tags::for_post(&tx, id)?;
    if let Some(hit) = rules.blocked_hit(&post_tags) {
        set_state(&tx, id, PostState::Rejected)?;
        set_notes(&tx, id, Some(&format!("auto-rejected: blocked tag {hit}")))?;
    } else if created
        && !insert_only
        && guest.is_none()
        && match submitted_by {
            None => true,
            Some(user) => super::users::is_admin(&tx, &config.access, user)?,
        }
    {
        set_state(&tx, id, PostState::Approved)?;
    }
    let suggestion = if let Some(user) = rated_guest {
        Some(reputation::register_new(&tx, id, user)?)
    } else {
        reputation::reattach_known(&tx, id, &post.source, &post.source_id, media)?;
        None
    };
    tx.commit()?;
    Ok(StoredImport {
        post_id: Some(id),
        source_post_id: Some(source_id),
        created,
        suggestion,
        gallery_edits_reset,
    })
}

fn upsert_post(
    conn: &Connection,
    np: &NormalizedPost,
    media: &[NewMedia],
) -> Result<(i64, bool, bool)> {
    let now = Utc::now();
    let author_id = match &np.author {
        Some(author) => Some(upsert_author(
            conn,
            &np.source,
            author,
            np.author_description.as_deref(),
            now,
        )?),
        None => None,
    };
    if let Some(author_id) = author_id
        && np.author_description.is_some()
    {
        super::artists::sources::sync_description(
            conn,
            author_id,
            super::artists::sources::ORIGIN_SOURCE,
            np.author_description.as_deref(),
        )?;
    }

    let existing: Option<i64> = conn
        .query_row(
            "SELECT id FROM posts WHERE source = ?1 AND source_id = ?2",
            params![np.source, np.source_id],
            |row| row.get(0),
        )
        .optional()?;

    let post_id = match existing {
        Some(id) => {
            conn.execute(
                "UPDATE posts SET url = COALESCE(?1, url), author_id = COALESCE(?2, author_id),
                    title = CASE WHEN title_edited = 0 THEN COALESCE(?3, title) ELSE title END,
                    description = CASE WHEN description_edited = 0
                        THEN COALESCE(?4, description) ELSE description END,
                    rating = ?5, posted_at = COALESCE(?6, posted_at), updated_at = ?7,
                    raw_json = COALESCE(?8, raw_json), notes = COALESCE(?10, notes),
                    caption_url = COALESCE(?11, caption_url)
                 WHERE id = ?9",
                params![
                    np.url,
                    author_id,
                    np.title,
                    np.description,
                    np.rating.as_str(),
                    np.posted_at.map(fmt_ts),
                    fmt_ts(now),
                    np.raw_json,
                    id,
                    np.notes,
                    np.caption_url,
                ],
            )?;
            id
        }
        None => {
            conn.execute(
                "INSERT INTO posts (source, source_id, url, author_id, title, description, rating,
                    posted_at, imported_at, updated_at, raw_json, notes, caption_url)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9, ?10, ?11, ?12)",
                params![
                    np.source,
                    np.source_id,
                    np.url,
                    author_id,
                    np.title,
                    np.description,
                    np.rating.as_str(),
                    np.posted_at.map(fmt_ts),
                    fmt_ts(now),
                    np.raw_json,
                    np.notes,
                    np.caption_url,
                ],
            )?;
            conn.last_insert_rowid()?
        }
    };

    tags::refresh_source(conn, post_id, &np.tags)?;

    let gallery_edits_reset =
        !media.is_empty() && super::media_merges::refresh(conn, post_id, media)?;
    Ok((post_id, existing.is_none(), gallery_edits_reset))
}

pub(super) fn ensure_media_blobs(conn: &Connection, item: &NewMedia) -> Result<()> {
    // Self-heal the blob catalogue: media and retained source rows are FK-bound to it.
    conn.execute(
        "INSERT INTO blobs (hash, ext, bytes, created_at) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (hash) DO NOTHING",
        params![item.blob_hash, item.ext, item.bytes, fmt_ts(Utc::now())],
    )?;
    if let Some(poster) = &item.poster_hash {
        conn.execute(
            "INSERT INTO blobs (hash, ext, bytes, created_at) VALUES (?1, 'jpg', 0, ?2)
                     ON CONFLICT (hash) DO NOTHING",
            params![poster, fmt_ts(Utc::now())],
        )?;
    }
    Ok(())
}

pub(super) fn replace_media(conn: &Connection, post_id: i64, media: &[NewMedia]) -> Result<()> {
    conn.execute("DELETE FROM media WHERE post_id = ?1", [post_id])?;
    for (ordinal, item) in media.iter().enumerate() {
        ensure_media_blobs(conn, item)?;
        conn.execute(
                &format!(
                    "INSERT INTO media (post_id, ordinal, blob_hash, mime, width, height, is_video, poster_hash, {sensitive}, meta_json)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                    sensitive = conn.dialect().quote("sensitive")
                ),
                params![
                    post_id,
                    ordinal as i64,
                    item.blob_hash,
                    item.mime,
                    item.width.map(|v| v as i64),
                    item.height.map(|v| v as i64),
                    if item.is_video { 1 } else { 0 },
                    item.poster_hash,
                    if item.sensitive { 1 } else { 0 },
                    item.meta_json
                ],
            )?;
    }
    Ok(())
}

pub(super) fn reorder_media(conn: &Connection, post_id: i64, ids: &[i64]) -> Result<()> {
    conn.execute(
        "UPDATE media SET ordinal = -ordinal - 1 WHERE post_id = ?1",
        [post_id],
    )?;
    let mut update =
        conn.prepare("UPDATE media SET ordinal = ?1 WHERE post_id = ?2 AND id = ?3")?;
    for (position, id) in ids.iter().enumerate() {
        update.execute(params![position as i64, post_id, id])?;
    }
    Ok(())
}

fn upsert_author(
    conn: &Connection,
    source: &str,
    author: &crate::source::PostAuthor,
    description: Option<&str>,
    now: DateTime<Utc>,
) -> Result<i64> {
    // No RETURNING: MySQL has none, and re-reading by the unique key keeps this
    // correct for both the insert and the update branch of the upsert.
    conn.execute(
        "INSERT INTO authors (source, source_id, name, handle, url, description, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT (source, source_id) DO UPDATE SET
            name = COALESCE(excluded.name, authors.name),
            handle = COALESCE(excluded.handle, authors.handle),
            url = COALESCE(excluded.url, authors.url),
            description = COALESCE(excluded.description, authors.description)",
        params![
            source,
            author.source_id,
            author.name,
            author.handle,
            author.url,
            description,
            fmt_ts(now)
        ],
    )?;
    conn.query_row(
        "SELECT id FROM authors WHERE source = ?1 AND source_id = ?2",
        params![source, author.source_id],
        |row| row.get(0),
    )
}

pub fn get(conn: &Connection, id: i64) -> Result<Post> {
    let sql = format!("{} WHERE p.id = ?1", post_select());
    let mut post = conn
        .query_row(&sql, [id], credited_post)
        .optional()?
        .ok_or_else(|| Error::NotFound(format!("post {id}")))?;

    if post.source == "rednote" && post.caption_url.is_none() {
        post.caption_url = previous_rednote_caption_url(conn, id, &post.source_id)?;
    }
    post.tags = tags::for_post(conn, id)?;

    post.media = media(conn, id)?;
    Ok(post)
}

/// Load several full posts in three queries (posts+author, tags, media).
///
/// The queue projection used to call `get` once per candidate; that is one
/// `Db::call` round trip each. This keeps the same row mapping in one snapshot.
pub(crate) fn get_many(
    conn: &Connection,
    ids: &[i64],
) -> Result<std::collections::HashMap<i64, Post>> {
    use std::collections::HashMap;

    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let slots = vec!["?"; ids.len()].join(", ");
    let sql = format!("{} WHERE p.id IN ({slots})", post_select());
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params_from_iter(ids), credited_post)?;
    let mut posts = HashMap::with_capacity(ids.len());
    for row in rows {
        let post = row?;
        posts.insert(post.id, post);
    }
    if posts.is_empty() {
        return Ok(posts);
    }

    let mut stmt = conn.prepare(&format!(
        "SELECT pt.post_id, t.name FROM active_post_tags pt JOIN tags t ON t.id = pt.tag_id
         WHERE pt.post_id IN ({slots}) ORDER BY pt.post_id, pt.position, pt.tag_id"
    ))?;
    let rows = stmt.query_map(params_from_iter(ids), |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
    })?;
    for row in rows {
        let (id, name) = row?;
        if let Some(post) = posts.get_mut(&id) {
            post.tags.push(name);
        }
    }

    let mut stmt = conn.prepare(&format!(
        "SELECT m.id, m.post_id, m.ordinal, m.blob_hash, m.mime, m.width, m.height, m.is_video,
                m.poster_hash, m.{sensitive}, m.meta_json, b.ext, b.bytes
         FROM media m JOIN blobs b ON b.hash = m.blob_hash
         WHERE m.post_id IN ({slots}) ORDER BY m.post_id, m.ordinal",
        sensitive = conn.dialect().quote("sensitive")
    ))?;
    let rows = stmt.query_map(params_from_iter(ids), |row| {
        Ok((row.get::<_, i64>("post_id")?, media_from_row(row)?))
    })?;
    for row in rows {
        let (id, item) = row?;
        if let Some(post) = posts.get_mut(&id) {
            post.media.push(item);
        }
    }

    // RedNote links can lose their caption URL on re-import; `get` recovers it
    // from the successful import job, so bulk loading must too.
    for post in posts.values_mut() {
        if post.source == "rednote" && post.caption_url.is_none() {
            post.caption_url = previous_rednote_caption_url(conn, post.id, &post.source_id)?;
        }
    }
    Ok(posts)
}

fn previous_rednote_caption_url(
    conn: &Connection,
    id: i64,
    source_id: &str,
) -> Result<Option<String>> {
    let mut stmt = conn.prepare(
        "SELECT payload FROM jobs WHERE post_id = ?1 AND kind = 'import'
         AND state = 'done' AND payload IS NOT NULL ORDER BY id DESC",
    )?;
    let targets = stmt.query_map([id], |row| row.get::<_, String>(0))?;
    for target in targets {
        if let Ok(url) = url::Url::parse(&target?)
            && let Some(link) = nujijushi_sources::rednote::caption_url(url, source_id)
        {
            return Ok(Some(link));
        }
    }
    Ok(None)
}

pub(super) fn media(conn: &Connection, id: i64) -> Result<Vec<MediaItem>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT m.id, m.post_id, m.ordinal, m.blob_hash, m.mime, m.width, m.height, m.is_video,
                m.poster_hash, m.{sensitive}, m.meta_json, b.ext, b.bytes
         FROM media m JOIN blobs b ON b.hash = m.blob_hash
         WHERE m.post_id = ?1 ORDER BY m.ordinal",
        sensitive = conn.dialect().quote("sensitive")
    ))?;
    stmt.query_map([id], media_from_row)?
        .collect::<Result<Vec<_>>>()
}

pub fn find_by_source_id(conn: &Connection, source: &str, source_id: &str) -> Result<Option<i64>> {
    conn.query_row(
        "SELECT id FROM posts WHERE source = ?1 AND source_id = ?2",
        params![source, source_id],
        |row| row.get(0),
    )
    .optional()
}

/// Post-card projection. A function rather than a const because the rules a card
/// depends on live elsewhere and must not be copied: what counts as nsfw
/// (`Rating::nsfw_sql`), what counts as delivered (`db::queue::DELIVERED_STATES`)
/// and how a submitter is named (`users::label`).
fn card_select(dialect: Dialect) -> String {
    let identified = super::artists::identified_sql(dialect, "a.source", "a.source_id");
    format!(
        "
    SELECT p.id, p.source, p.source_id, p.title, p.rating, p.state,
           CASE WHEN {identified} THEN COALESCE(rep.id, a.id) END AS author_id,
           COALESCE(ap.name, rep.name, rep.handle, a.name, a.handle) AS author_name,
           p.imported_at, p.description,
           COALESCE(p.nsfw_override, CASE WHEN {nsfw} THEN 1 ELSE 0 END) AS nsfw,
           (SELECT COUNT(*) FROM media m WHERE m.post_id = p.id) AS media_count,
           (SELECT COALESCE(m2.poster_hash, m2.blob_hash) FROM media m2 WHERE m2.post_id = p.id
             ORDER BY m2.ordinal LIMIT 1) AS thumb_hash,
           (SELECT COUNT(*) FROM queue q WHERE q.post_id = p.id) AS pushed,
           (SELECT COUNT(*) FROM queue q2 WHERE q2.post_id = p.id
             AND q2.state IN ({delivered})) AS delivered,
           (SELECT GROUP_CONCAT(ch.alias, ',') FROM queue q3
             JOIN channels ch ON ch.id = q3.channel_id WHERE q3.post_id = p.id) AS channels,
           p.submitted_by,
           {submitter} AS submitter,
           CASE WHEN {submitter_admin} THEN 1 ELSE 0 END AS submitter_admin
    FROM posts p {ARTIST_JOINS}
         LEFT JOIN users u ON u.tg_id = p.submitted_by",
        identified = identified,
        nsfw = Rating::nsfw_sql("p.rating"),
        delivered = crate::db::queue::DELIVERED_STATES,
        // a user we have no row for still counts as "not an admin": better a
        // badge too many than a guest post nobody notices
        submitter = submitter_sql("p"),
        submitter_admin = "u.role = 'admin'",
    )
}

/// How a submitter is named: `@handle`, else first name, else the raw id.
/// One expression, shared by the card projection and the detail page.
fn submitter_sql(prefix: &str) -> String {
    format!(
        "CASE
                 WHEN u.username IS NOT NULL THEN concat('@', u.username)
                 WHEN u.first_name IS NOT NULL THEN u.first_name
                 ELSE CAST({prefix}.submitted_by AS TEXT) END"
    )
}

/// `(tg_id, label, is_admin)` of the Telegram user who submitted this post.
///
/// `None` when the post did not come through the bot. The label uses the same
/// expression as the card grid, so both pages name the user identically.
pub fn submitter(conn: &Connection, post_id: i64) -> Result<Option<(i64, String, bool)>> {
    let sql = format!(
        "SELECT p.submitted_by, {} AS submitter, COALESCE(u.role = 'admin', 0) AS admin
           FROM posts p LEFT JOIN users u ON u.tg_id = p.submitted_by
          WHERE p.id = ?1 AND p.submitted_by IS NOT NULL",
        submitter_sql("p")
    );
    conn.query_row(&sql, [post_id], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)? != 0,
        ))
    })
    .optional()
}

fn card_from_row(row: &Row) -> Result<PostCard> {
    let description: Option<String> = row.get("description")?;
    let submitted_by: Option<i64> = row.get("submitted_by")?;
    // a post with no submitter is not a guest submission: the `LEFT JOIN` leaves
    // `u.role` NULL there, which must not read as "someone who is not an admin"
    let submitter_admin = row.get::<_, i64>("submitter_admin")? != 0;
    Ok(PostCard {
        id: row.get("id")?,
        source: row.get("source")?,
        source_id: row.get("source_id")?,
        title: row.get("title")?,
        rating: Rating::parse(&row.get::<_, String>("rating")?),
        state: PostState::parse(&row.get::<_, String>("state")?),
        author_name: row.get("author_name")?,
        author_id: row.get("author_id")?,
        imported_at: get_ts_required(row, "imported_at")?,
        media_count: row.get("media_count")?,
        thumb_hash: row.get("thumb_hash")?,
        pushed: row.get("pushed")?,
        delivered: row.get("delivered")?,
        channels: row.get("channels")?,
        nsfw: row.get::<_, i64>("nsfw")? != 0,
        submitted_by,
        submitter: row.get("submitter")?,
        submitter_guest: submitted_by.is_some() && !submitter_admin,
        snippet: description.map(|d| {
            let plain = crate::text::plain_if_markup(&d);
            plain.lines().next().unwrap_or_default().to_string()
        }),
    })
}

/// Escape SQL `LIKE` metacharacters so a search for `a_b` or `50%` is literal.
pub(super) fn escape_like(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// `(WHERE …, bound values)` for a card filter; every clause only touches `posts p`,
/// so `count_cards` can reuse it without the joins.
fn filter_sql(dialect: crate::db::sql::Dialect, filter: &PostFilter) -> (String, Vec<Value>) {
    let mut clauses: Vec<String> = Vec::new();
    let mut values: Vec<Value> = Vec::new();

    // "already sent" is one rule, shared with the queue: DELIVERED_STATES
    match filter.sent {
        SentFilter::Any => {}
        SentFilter::NotQueued => clauses.push(
            "p.state IN ('new', 'approved')
             AND NOT EXISTS (SELECT 1 FROM queue q WHERE q.post_id = p.id)
             AND p.id NOT IN (SELECT s.post_id FROM sends s JOIN posts published ON published.id = s.post_id
                 WHERE s.ok = 1 AND s.sent_at >= published.imported_at)"
                .into(),
        ),
        SentFilter::NotSent => clauses.push(format!(
            "NOT EXISTS (SELECT 1 FROM queue q WHERE q.post_id = p.id AND q.state IN ({}))",
            crate::db::queue::DELIVERED_STATES
        )),
        SentFilter::Sent => clauses.push(format!(
            "p.id IN (SELECT q.post_id FROM queue q WHERE q.state IN ({}))",
            crate::db::queue::DELIVERED_STATES
        )),
    }

    if filter.without_rejected && filter.state.is_none() {
        clauses.push("p.state != 'rejected'".into());
    }
    if let Some(state) = filter.state {
        clauses.push("p.state = ?".into());
        values.push(Value::Text(state.as_str().into()));
    }
    if let Some(source) = &filter.source {
        clauses.push("p.source = ?".into());
        values.push(Value::Text(source.clone()));
    }
    for tag in &filter.tags {
        if let Some(norm) = tags::normalize(tag) {
            clauses.push(
                "p.id IN (SELECT pt.post_id FROM visible_post_tag_links pt JOIN tags t ON t.id = pt.tag_id WHERE t.name = ?)"
                    .into(),
            );
            values.push(Value::Text(norm));
        }
    }
    if let Some(ai_generated) = filter.ai_generated {
        let op = if ai_generated { "IN" } else { "NOT IN" };
        clauses.push(format!(
            "p.id {op} (SELECT pt.post_id FROM visible_post_tag_links pt
             JOIN tags t ON t.id = pt.tag_id WHERE t.name = ?)"
        ));
        values.push(Value::Text(tags::AI_GENERATED.into()));
    }
    if let Some(author_id) = filter.author_id {
        clauses.push("p.author_id = ?".into());
        values.push(Value::Integer(author_id));
    }
    if !filter.author_ids.is_empty() {
        let slots = vec!["?"; filter.author_ids.len()].join(", ");
        clauses.push(format!("p.author_id IN ({slots})"));
        values.extend(filter.author_ids.iter().copied().map(Value::Integer));
    }
    if let Some(nsfw) = filter.nsfw {
        clauses.push(format!(
            "COALESCE(p.nsfw_override, CASE WHEN {} THEN 1 ELSE 0 END) = ?",
            Rating::nsfw_sql("p.rating")
        ));
        values.push(Value::Integer(if nsfw { 1 } else { 0 }));
    }
    if let Some(search) = &filter.search
        && !search.trim().is_empty()
    {
        let search = search.trim();
        let post_id = search
            .strip_prefix('#')
            .unwrap_or(search)
            .trim()
            .parse::<i64>()
            .ok();
        let id_clause = if post_id.is_some() {
            " OR p.id = ?"
        } else {
            ""
        };
        clauses.push(format!(
            "(p.title {like} ? {escape} OR p.description {like} ? {escape} OR p.source_id = ?{id_clause}
              OR p.author_id IN (SELECT i.author_id FROM artist_identities i
                 JOIN authors rep ON rep.id = i.artist_id
                 LEFT JOIN artist_profiles ap ON ap.author_id = i.artist_id
                 JOIN authors original ON original.id = i.author_id
                 WHERE COALESCE(ap.name, rep.name, rep.handle) {like} ? {escape}
                    OR original.name {like} ? {escape} OR original.handle {like} ? {escape}))",
            like = dialect.like(),
            escape = dialect.like_escape()
        ));
        let like = format!("%{}%", escape_like(search));
        values.push(Value::Text(like.clone()));
        values.push(Value::Text(like.clone()));
        values.push(Value::Text(search.to_string()));
        if let Some(post_id) = post_id {
            values.push(Value::Integer(post_id));
        }
        values.extend([
            Value::Text(like.clone()),
            Value::Text(like.clone()),
            Value::Text(like),
        ]);
    }

    let where_sql = if clauses.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", clauses.join(" AND "))
    };
    (where_sql, values)
}

pub fn cards(conn: &Connection, filter: &PostFilter) -> Result<Vec<PostCard>> {
    cards_before(conn, filter, None)
}

pub fn cards_before(
    conn: &Connection,
    filter: &PostFilter,
    cursor: Option<(String, i64)>,
) -> Result<Vec<PostCard>> {
    let (where_sql, values) = filter_sql(conn.dialect(), filter);
    let limit = if filter.limit > 0 { filter.limit } else { 60 };
    select_cards(conn, where_sql, values, cursor, limit, filter.offset.max(0))
}

/// Every post card matching `filter`, in the default newest-first order,
/// ignoring `limit` and `offset`.
///
/// The Recommended grid scores the full unreviewed candidate set in memory
/// before slicing one ranked page, so it cannot apply a SQL row limit first.
pub fn cards_all(conn: &Connection, filter: &PostFilter) -> Result<Vec<PostCard>> {
    let (where_sql, values) = filter_sql(conn.dialect(), filter);
    let sql = format!(
        "{}{where_sql} ORDER BY p.imported_at DESC, p.id DESC",
        card_select(conn.dialect())
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params_from_iter(values), card_from_row)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

pub(super) fn cards_before_for_authors(
    conn: &Connection,
    author_ids: &[i64],
    filter: &PostFilter,
    cursor: Option<(String, i64)>,
) -> Result<Vec<PostCard>> {
    if author_ids.is_empty() {
        return Ok(Vec::new());
    }
    let filter = PostFilter {
        author_ids: author_ids.to_vec(),
        ..filter.clone()
    };
    cards_before(conn, &filter, cursor)
}

fn select_cards(
    conn: &Connection,
    mut where_sql: String,
    mut values: Vec<Value>,
    cursor: Option<(String, i64)>,
    limit: i64,
    offset: i64,
) -> Result<Vec<PostCard>> {
    if let Some((imported_at, id)) = cursor {
        where_sql.push_str(if where_sql.is_empty() {
            " WHERE "
        } else {
            " AND "
        });
        where_sql.push_str("(p.imported_at, p.id) < (?, ?)");
        values.extend([Value::Text(imported_at), Value::Integer(id)]);
    }
    let sql = format!(
        "{}{where_sql} ORDER BY p.imported_at DESC, p.id DESC LIMIT {limit} OFFSET {offset}",
        card_select(conn.dialect())
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params_from_iter(values), card_from_row)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

pub fn card_cursor(conn: &Connection, id: i64) -> Result<String> {
    let imported_at: String =
        conn.query_row("SELECT imported_at FROM posts WHERE id = ?1", [id], |row| {
            row.get(0)
        })?;
    Ok(format!("{imported_at}|{id}"))
}

/// How many posts match the filter (the pager total); `limit`/`offset` are ignored.
pub fn count_cards(conn: &Connection, filter: &PostFilter) -> Result<i64> {
    let (where_sql, values) = filter_sql(conn.dialect(), filter);
    let sql = format!("SELECT COUNT(*) FROM posts p{where_sql}");
    conn.query_row(&sql, params_from_iter(values), |row| row.get(0))
}

/// Count matching posts newer than `after` (the grid's cheap "new posts" probe).
pub fn count_newer(conn: &Connection, filter: &PostFilter, after: i64) -> Result<i64> {
    let (mut where_sql, mut values) = filter_sql(conn.dialect(), filter);
    where_sql.push_str(if where_sql.is_empty() {
        " WHERE "
    } else {
        " AND "
    });
    where_sql.push_str("p.id > ?");
    values.push(Value::Integer(after));
    let sql = format!("SELECT COUNT(*) FROM posts p{where_sql}");
    conn.query_row(&sql, params_from_iter(values), |row| row.get(0))
}

/// Posts imported through this Telegram user (`posts.submitted_by`).
pub fn count_submitted(conn: &Connection, tg_id: i64) -> Result<i64> {
    conn.query_row(
        "SELECT COUNT(*) FROM posts WHERE submitted_by = ?1",
        [tg_id],
        |row| row.get(0),
    )
}
/// One submission on the guest dashboard. This projection intentionally carries
/// no blob hash: guests are not allowed to read archive media.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubmittedPost {
    pub id: i64,
    pub source: String,
    pub source_id: String,
    pub title: Option<String>,
    pub author: Option<String>,
    pub state: PostState,
    pub rating: Rating,
    pub imported_at: DateTime<Utc>,
    pub url: Option<String>,
    pub media_count: i64,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SubmittedSummary {
    pub total: i64,
    pub approved: i64,
    pub pending: i64,
    pub rejected: i64,
}

/// Newest submissions by one Telegram user, with an exclusive post-id cursor.
pub fn submitted(
    conn: &Connection,
    tg_id: i64,
    limit: i64,
    before: Option<i64>,
) -> Result<Vec<SubmittedPost>> {
    let before_param = conn.dialect().as_int("?2");
    let sql = format!(
        "SELECT p.id, p.source, p.source_id, p.title, p.state, p.rating, p.imported_at, p.url,
                COALESCE(ap.name, rep.name, rep.handle, a.name, a.handle) AS author_name,
                (SELECT COUNT(*) FROM media m WHERE m.post_id = p.id) AS media_count
           FROM posts p {ARTIST_JOINS}
          WHERE p.submitted_by = ?1 AND ({before_param} IS NULL OR p.id < {before_param})
          ORDER BY p.id DESC LIMIT ?3",
    );
    let limit = limit.clamp(1, 50);
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params![tg_id, before, limit], |row| {
        Ok(SubmittedPost {
            id: row.get("id")?,
            source: row.get("source")?,
            source_id: row.get("source_id")?,
            title: row.get("title")?,
            author: row.get("author_name")?,
            state: PostState::parse(&row.get::<_, String>("state")?),
            rating: Rating::parse(&row.get::<_, String>("rating")?),
            imported_at: get_ts_required(row, "imported_at")?,
            url: row.get("url")?,
            media_count: row.get("media_count")?,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

pub fn submitted_summary(conn: &Connection, tg_id: i64) -> Result<SubmittedSummary> {
    conn.query_row(
        "SELECT COUNT(*),
                COALESCE(SUM(CASE WHEN state = 'approved' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN state = 'new' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN state = 'rejected' THEN 1 ELSE 0 END), 0)
           FROM posts WHERE submitted_by = ?1",
        [tg_id],
        |row| {
            Ok(SubmittedSummary {
                total: row.get(0)?,
                approved: row.get(1)?,
                pending: row.get(2)?,
                rejected: row.get(3)?,
            })
        },
    )
}

/// `(raw_json, submitted_by)` for one post — what `show --raw` reports.
pub fn diagnostics(conn: &Connection, id: i64) -> Result<(Option<String>, Option<i64>)> {
    conn.query_row(
        "SELECT raw_json, submitted_by FROM posts WHERE id = ?1",
        [id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
}

pub fn count(conn: &Connection, state: Option<PostState>) -> Result<i64> {
    let n = match state {
        Some(state) => conn.query_row(
            "SELECT COUNT(*) FROM posts WHERE state = ?1",
            [state.as_str()],
            |row| row.get(0),
        )?,
        None => conn.query_row("SELECT COUNT(*) FROM posts", [], |row| row.get(0))?,
    };
    Ok(n)
}

pub fn set_state(conn: &Connection, id: i64, state: PostState) -> Result<()> {
    conn.execute(
        "UPDATE posts SET state = ?1, updated_at = ?2 WHERE id = ?3",
        params![state.as_str(), fmt_ts(Utc::now()), id],
    )?;
    Ok(())
}

pub fn set_nsfw_override(conn: &Connection, id: i64, value: Option<bool>) -> Result<()> {
    conn.execute(
        "UPDATE posts SET nsfw_override = ?1, updated_at = ?2 WHERE id = ?3",
        params![value.map(|v| if v { 1 } else { 0 }), fmt_ts(Utc::now()), id],
    )?;
    Ok(())
}

pub fn set_rating(conn: &Connection, id: i64, rating: Rating) -> Result<()> {
    conn.execute(
        "UPDATE posts SET rating = ?1, updated_at = ?2 WHERE id = ?3",
        params![rating.as_str(), fmt_ts(Utc::now()), id],
    )?;
    Ok(())
}

/// Remember who submitted the post (Telegram user id).
pub fn set_submitted_by(conn: &Connection, id: i64, tg_id: i64) -> Result<()> {
    conn.execute(
        "UPDATE posts SET submitted_by = ?1 WHERE id = ?2 AND submitted_by IS NULL",
        params![tg_id, id],
    )?;
    Ok(())
}

pub fn set_notes(conn: &Connection, id: i64, notes: Option<&str>) -> Result<()> {
    conn.execute(
        "UPDATE posts SET notes = ?1, updated_at = ?2 WHERE id = ?3",
        params![notes, fmt_ts(Utc::now()), id],
    )?;
    Ok(())
}

/// An omitted field stays as it was. A submitted empty field clears its text.
pub fn edit_text(
    conn: &Connection,
    id: i64,
    title: Option<&str>,
    description: Option<&str>,
) -> Result<()> {
    let title = title.map(str::trim);
    let description = description.map(|text| text.replace("\r\n", "\n").replace('\r', "\n"));
    let description = description.as_deref().map(str::trim);
    // `x IS NOT expr` (SQLite's null-safe inequality) is not portable, so the
    // "did this edit change the text" test is spelled out with NULL checks.
    let title_param = conn.dialect().as_text("?1");
    let description_param = conn.dialect().as_text("?2");
    let changed = |column: &str, param: &str| {
        if conn.dialect() == Dialect::MySql {
            // The MySQL archive collation ignores case and accents. An edit
            // that changes only those still needs to survive later imports.
            format!("CAST({column} AS BINARY) <> CAST({param} AS BINARY)")
        } else {
            format!("{column} <> {param}")
        }
    };
    let updated = conn.execute(
        &format!(
            "UPDATE posts SET
                title_edited = CASE WHEN {title_param} IS NOT NULL
                        AND (title IS NULL OR {title_changed})
                    THEN 1 ELSE title_edited END,
                description_edited = CASE WHEN {description_param} IS NOT NULL
                        AND (description IS NULL OR {description_changed})
                    THEN 1 ELSE description_edited END,
                title = CASE WHEN {title_param} IS NULL THEN title
                             ELSE NULLIF({title_param}, '') END,
                description = CASE WHEN {description_param} IS NULL THEN description
                                   ELSE NULLIF({description_param}, '') END,
                updated_at = ?3
             WHERE id = ?4",
            title_changed = changed("title", &title_param),
            description_changed = changed("description", &description_param),
        ),
        params![title, description, fmt_ts(Utc::now()), id],
    )?;
    if updated == 0 {
        return Err(Error::NotFound(format!("post {id}")));
    }
    Ok(())
}

pub fn ids(conn: &Connection) -> Result<Vec<i64>> {
    let mut query = conn.prepare("SELECT id FROM posts ORDER BY id")?;
    query
        .query_map([], |row| row.get(0))?
        .collect::<Result<_>>()
}

pub fn delete(conn: &mut Connection, id: i64) -> Result<bool> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let deleted = delete_in(&tx, id)?;
    tx.commit()?;
    Ok(deleted)
}

/// Delete inside an existing transaction, collecting only sources that lost
/// their last saved-post link and have no independent snapshot.
pub(crate) fn delete_in(conn: &Connection, id: i64) -> Result<bool> {
    let row_locks = conn.dialect() != Dialect::Sqlite;
    if row_locks {
        // Match the import lock order: take the saved post before its sources.
        let post = conn
            .query_row(
                "SELECT id FROM posts WHERE id = ?1 FOR UPDATE",
                [id],
                |row| row.get::<_, i64>(0),
            )
            .optional()?;
        if post.is_none() {
            return Ok(false);
        }
    }
    let source_ids: Vec<i64> = if conn.dialect() == Dialect::MySql {
        // The caller may already have started an earlier consistent read.
        // Read the current links, not that transaction's old snapshot.
        conn.prepare(
            "SELECT source_post_id FROM saved_post_sources WHERE post_id = ?1
             ORDER BY source_post_id FOR UPDATE",
        )?
        .query_map([id], |row| row.get(0))?
        .collect::<Result<_>>()?
    } else {
        super::source_posts::for_saved_post(conn, id)?
    };
    if row_locks {
        // Serialize deletes of posts that share one source. Otherwise each
        // transaction could see the other's link and leave an unowned row.
        for source_id in &source_ids {
            conn.query_row(
                "SELECT id FROM source_posts WHERE id = ?1 FOR UPDATE",
                [*source_id],
                |row| row.get::<_, i64>(0),
            )?;
        }
    }
    if conn.execute("DELETE FROM posts WHERE id = ?1", [id])? == 0 {
        return Ok(false);
    }
    let mut reap = conn.prepare(
        "DELETE FROM source_posts WHERE id = ?1 AND owns_media = 0
            AND NOT EXISTS (SELECT 1 FROM saved_post_sources WHERE source_post_id = ?1)",
    )?;
    for source_id in source_ids {
        reap.execute([source_id])?;
    }
    Ok(true)
}

pub fn all_tags(conn: &Connection, limit: i64) -> Result<Vec<(String, i64)>> {
    tags::most_used(conn, limit)
}

/// Distinct sources present in the archive (for UI filters).
pub fn sources(conn: &Connection) -> Result<Vec<String>> {
    let mut stmt = conn.prepare("SELECT DISTINCT source FROM posts ORDER BY source")?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// Fetch cards for a set of ids in one query (order not preserved).
pub fn cards_by_ids(conn: &Connection, ids: &[i64]) -> Result<Vec<PostCard>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let placeholders = ids.iter().map(|_| "?").collect::<Vec<_>>().join(", ");
    let sql = format!(
        "{} WHERE p.id IN ({placeholders})",
        card_select(conn.dialect())
    );
    let values: Vec<Value> = ids.iter().map(|id| Value::Integer(*id)).collect();
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params_from_iter(values), card_from_row)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// Newest approved post that is not queued for this channel yet.
pub fn next_unenqueued(
    conn: &Connection,
    channel_id: i64,
    approved_only: bool,
) -> Result<Option<i64>> {
    conn.query_row(
        "SELECT p.id FROM posts p
             WHERE (p.state = 'approved' OR (NOT ?2 AND p.state = 'new'))
               AND (p.nsfw_override IS NULL OR p.nsfw_override <> 0)
               AND NOT EXISTS (
                   SELECT 1 FROM queue q WHERE q.post_id = p.id AND q.channel_id = ?1
               )
             ORDER BY p.imported_at DESC, p.id DESC LIMIT 1",
        params![channel_id, approved_only],
        |row| row.get(0),
    )
    .optional()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deleting_a_saved_post_reaps_sources_after_the_last_link_and_rolls_back_with_it() {
        use crate::db::{Db, source_posts};

        let db = Db::open_in_memory().unwrap();
        db.with(|conn| {
            let first = NormalizedPost::new("local", "shared-source");
            let (first_id, _) = upsert(conn, &first, &[])?;
            let (second_id, _) = upsert(conn, &NormalizedPost::new("local", "second"), &[])?;
            let source_id = source_posts::find(conn, &first.source, &first.source_id)?.unwrap();
            source_posts::link(conn, second_id, source_id)?;

            assert!(delete(conn, first_id)?);
            assert!(source_posts::for_saved_post(conn, second_id)?.contains(&source_id));

            let tx = conn.transaction()?;
            assert!(delete_in(&tx, second_id)?);
            assert!(source_posts::find(&tx, &first.source, &first.source_id)?.is_none());
            tx.rollback()?;
            assert!(get(conn, second_id).is_ok());
            assert!(source_posts::for_saved_post(conn, second_id)?.contains(&source_id));

            assert!(delete(conn, second_id)?);
            assert!(source_posts::find(conn, &first.source, &first.source_id)?.is_none());
            assert!(!delete(conn, second_id)?);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn new_direct_admin_imports_are_approved_after_the_block_check() {
        use crate::db::{Db, users};
        use crate::model::TagRuleAction;

        let home = tempfile::tempdir().unwrap();
        let mut config = crate::config::Config::load_from_home(home.path().to_owned()).unwrap();
        config.access.admins = vec![1];
        config.access.guests = vec![3, 4];
        config.access.public = false;
        for scoring in [false, true] {
            config.guest_reputation = scoring;
            let db = Db::open_in_memory().unwrap();
            db.with(|conn| {
                users::set_role(conn, 1, "guest")?;
                users::set_role(conn, 2, "admin")?;
                users::set_role(conn, 4, "banned")?;
                tags::set_rule(conn, "blocked_tag", TagRuleAction::Block)?;
                let cases = [
                    ("cli-or-web", None, false, PostState::Approved),
                    ("config-admin", Some(1), false, PostState::Approved),
                    ("promoted-admin", Some(2), false, PostState::Approved),
                    ("guest", Some(3), false, PostState::New),
                    ("banned", Some(4), false, PostState::New),
                    ("unknown", Some(5), false, PostState::New),
                    ("watched", None, true, PostState::New),
                    ("blocked", None, false, PostState::Rejected),
                ];
                for (source_id, user, watched, expected) in cases {
                    let mut post = NormalizedPost::new("local", source_id);
                    if source_id == "blocked" {
                        post.tags.push("blocked_tag".into());
                    }
                    let stored = store_import(conn, &post, &[], user, watched, &config)?;
                    assert!(stored.created);
                    assert_eq!(
                        get(conn, stored.post_id.unwrap())?.state,
                        expected,
                        "{source_id}"
                    );
                }
                for state in [PostState::New, PostState::Rejected, PostState::Archived] {
                    let post = NormalizedPost::new("local", "cli-or-web");
                    let id = find_by_source_id(conn, &post.source, &post.source_id)?.unwrap();
                    set_state(conn, id, state)?;
                    assert!(!store_import(conn, &post, &[], None, false, &config)?.created);
                    assert_eq!(get(conn, id)?.state, state);
                }
                Ok(())
            })
            .unwrap();
        }
    }

    #[test]
    fn filter_sql_feeds_both_cards_and_count() {
        assert_eq!(
            filter_sql(crate::db::sql::Dialect::Sqlite, &PostFilter::default()).0,
            ""
        );

        let filter = PostFilter {
            state: Some(PostState::Approved),
            search: Some("cat".into()),
            ..Default::default()
        };
        let (sql, values) = filter_sql(crate::db::sql::Dialect::Sqlite, &filter);
        assert!(sql.starts_with(" WHERE p.state = ?"), "{sql}");
        assert!(sql.contains("p.title LIKE ?"), "{sql}");
        // State, title, description, exact source id, profile and account aliases.
        assert_eq!(values.len(), 7);

        // a tag filter is normalised before it reaches SQL
        let tagged = PostFilter {
            tags: vec!["Night Sky".into(), "Sea".into()],
            ..Default::default()
        };
        let (sql, values) = filter_sql(crate::db::sql::Dialect::Sqlite, &tagged);
        assert_eq!(
            sql.matches("FROM visible_post_tag_links").count(),
            2,
            "{sql}"
        );
        assert_eq!(values.len(), 2);

        // an artist's account group is one IN list, bound in the same order
        let grouped = PostFilter {
            author_ids: vec![3, 7],
            ..Default::default()
        };
        let (sql, values) = filter_sql(crate::db::sql::Dialect::Sqlite, &grouped);
        assert_eq!(sql, " WHERE p.author_id IN (?, ?)", "{sql}");
        assert_eq!(
            values,
            vec![Value::Integer(3), Value::Integer(7)],
            "author ids keep their order"
        );
    }

    #[test]
    fn author_ids_scope_the_feed_to_the_account_group() {
        let db = crate::db::Db::open_in_memory().unwrap();
        let ids = db
            .with(|conn| {
                let mut ids = Vec::new();
                for (source_id, artist) in
                    [("1", "one"), ("2", "two"), ("3", "three"), ("4", "four")]
                {
                    let mut post = NormalizedPost::new("pixiv", source_id);
                    post.author = Some(crate::source::PostAuthor {
                        source_id: artist.into(),
                        name: None,
                        handle: None,
                        url: None,
                    });
                    ids.push(upsert(conn, &post, &[])?.0);
                }
                Ok(ids)
            })
            .unwrap();
        let authors = db
            .with(|conn| {
                let mut authors = Vec::new();
                for id in [ids[0], ids[3]] {
                    authors.push(get(conn, id)?.author.expect("a saved author").id);
                }
                Ok(authors)
            })
            .unwrap();

        let scoped = PostFilter {
            author_ids: authors.clone(),
            ..Default::default()
        };
        db.with(|conn| {
            let cards = cards(conn, &scoped)?;
            assert_eq!(
                cards.iter().map(|card| card.id).collect::<Vec<_>>(),
                vec![ids[3], ids[0]],
                "two accounts out of four"
            );
            assert_eq!(count_cards(conn, &scoped)?, 2);
            // an empty list is the default: no author clause at all
            assert_eq!(count_cards(conn, &PostFilter::default())?, 4);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn post_cards_only_link_identified_authors() {
        let db = crate::db::Db::open_in_memory().unwrap();
        let (identified, placeholder, hidden, identified_author) = db
            .with(|conn| {
                let mut ids = Vec::new();
                for (source, source_id, author_id) in [
                    ("pixiv", "identified-post", "artist"),
                    ("pixiv", "placeholder-post", "unknown"),
                    ("telegram", "hidden-post", "hidden:sender"),
                ] {
                    let mut post = NormalizedPost::new(source, source_id);
                    post.author = Some(crate::source::PostAuthor {
                        source_id: author_id.into(),
                        name: None,
                        handle: None,
                        url: None,
                    });
                    ids.push(upsert(conn, &post, &[])?.0);
                }
                let identified_author = get(conn, ids[0])?.author.expect("a saved author").id;
                Ok((ids[0], ids[1], ids[2], identified_author))
            })
            .unwrap();

        db.with(|conn| {
            let card = |id| -> Result<PostCard> {
                cards(conn, &PostFilter::default())?
                    .into_iter()
                    .find(|card| card.id == id)
                    .ok_or_else(|| Error::other("a card for the saved post"))
            };
            assert_eq!(card(identified)?.author_id, Some(identified_author));
            assert_eq!(card(placeholder)?.author_id, None);
            assert_eq!(card(hidden)?.author_id, None);

            let by_id = cards_by_ids(conn, &[identified, placeholder, hidden])?;
            let author_id = |id| by_id.iter().find(|card| card.id == id).unwrap().author_id;
            assert_eq!(author_id(identified), Some(identified_author));
            assert_eq!(author_id(placeholder), None);
            assert_eq!(author_id(hidden), None);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn search_treats_like_wildcards_literally() {
        let db = crate::db::Db::open_in_memory().unwrap();
        db.with(|conn| {
            for (id, title) in [("1", "axb"), ("2", "a_b"), ("3", "50x"), ("4", "50%")] {
                let mut post = NormalizedPost::new("pixiv", id);
                post.title = Some(title.into());
                upsert(conn, &post, &[])?;
            }
            Ok(())
        })
        .unwrap();

        let find = |search: &str| {
            let filter = PostFilter {
                search: Some(search.into()),
                ..Default::default()
            };
            db.with(|conn| cards(conn, &filter)).unwrap()
        };
        let underscore = find("a_b");
        assert_eq!(underscore.len(), 1, "underscore is not a wildcard");
        assert_eq!(underscore[0].source_id, "2");

        let percent = find("50%");
        assert_eq!(percent.len(), 1, "percent is not a wildcard");
        assert_eq!(percent[0].source_id, "4");
    }

    #[test]
    fn search_matches_internal_post_id_with_optional_hash_prefix() {
        let db = crate::db::Db::open_in_memory().unwrap();
        db.with(|conn| {
            for (index, title) in ["Alpha", "Beta", "Gamma", "Delta"].into_iter().enumerate() {
                let mut post = NormalizedPost::new("pixiv", format!("post-{index}"));
                post.title = Some(title.into());
                upsert(conn, &post, &[])?;
            }
            Ok(())
        })
        .unwrap();

        let find = |search: &str| {
            let filter = PostFilter {
                search: Some(search.into()),
                ..Default::default()
            };
            db.with(|conn| cards(conn, &filter))
                .unwrap()
                .into_iter()
                .map(|card| (card.id, card.title))
                .collect::<Vec<_>>()
        };
        assert_eq!(find("2"), [(2, Some("Beta".into()))]);
        assert_eq!(find("#2"), [(2, Some("Beta".into()))]);
        assert_eq!(find(" #2 "), [(2, Some("Beta".into()))]);
        assert!(find("#999").is_empty());

        let (sql, values) = filter_sql(
            crate::db::sql::Dialect::Sqlite,
            &PostFilter {
                search: Some("#42".into()),
                ..Default::default()
            },
        );
        assert!(sql.contains("p.id = ?"), "{sql}");
        assert!(values.contains(&Value::Integer(42)));
    }

    /// The grid's "not rejected" default is one SQL clause, and an explicit state
    /// filter wins over it, so `?state=rejected` can never contradict itself.
    #[test]
    fn a_rejected_post_is_hidden_only_when_no_state_was_asked_for() {
        let hidden = PostFilter {
            without_rejected: true,
            ..Default::default()
        };
        let (sql, values) = filter_sql(crate::db::sql::Dialect::Sqlite, &hidden);
        assert_eq!(sql, " WHERE p.state != 'rejected'", "{sql}");
        assert!(values.is_empty(), "it needs no parameter: {values:?}");

        for state in [PostState::Rejected, PostState::New] {
            let explicit = PostFilter {
                without_rejected: true,
                state: Some(state),
                ..Default::default()
            };
            let (sql, values) = filter_sql(crate::db::sql::Dialect::Sqlite, &explicit);
            assert_eq!(sql, " WHERE p.state = ?", "{sql}");
            assert_eq!(values.len(), 1, "{values:?}");
        }

        // `?state=all` and the CLI drop the flag entirely
        let (sql, _) = filter_sql(crate::db::sql::Dialect::Sqlite, &PostFilter::default());
        assert_eq!(sql, "", "{sql}");
    }

    #[test]
    fn bulk_post_load_matches_single_post_get() {
        let db = crate::db::Db::open_in_memory().unwrap();
        let ids = db
            .with(|conn| {
                let mut ids = Vec::new();
                for (source_id, tag) in [("1", "alpha"), ("2", "beta")] {
                    let mut post = NormalizedPost::new("pixiv", source_id);
                    post.tags = vec![tag.into()];
                    let media = vec![NewMedia {
                        blob_hash: format!("hash-{source_id}"),
                        ext: "png".into(),
                        mime: None,
                        width: Some(8),
                        height: Some(8),
                        bytes: 7,
                        is_video: false,
                        poster_hash: None,
                        sensitive: false,
                        meta_json: None,
                    }];
                    let (id, _) = upsert(conn, &post, &media)?;
                    ids.push(id);
                }
                Ok(ids)
            })
            .unwrap();

        db.with(|conn| {
            let many = get_many(conn, &ids)?;
            assert_eq!(many.len(), 2);
            for id in &ids {
                assert_eq!(many[id], get(conn, *id)?, "post {id}");
            }
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn count_newer_uses_the_same_filter_as_the_grid() {
        let db = crate::db::Db::open_in_memory().unwrap();
        let ids = db
            .with(|conn| {
                let mut ids = Vec::new();
                for (source, source_id) in [("pixiv", "1"), ("pixiv", "2"), ("twitter", "3")] {
                    let post = NormalizedPost::new(source, source_id);
                    let (id, _) = upsert(conn, &post, &[])?;
                    ids.push(id);
                }
                Ok(ids)
            })
            .unwrap();

        db.with(|conn| {
            let all = PostFilter::default();
            assert_eq!(count_newer(conn, &all, ids[0])?, 2);
            let pixiv = PostFilter {
                source: Some("pixiv".into()),
                ..Default::default()
            };
            assert_eq!(count_newer(conn, &pixiv, ids[0])?, 1);
            assert_eq!(count_newer(conn, &all, ids[2])?, 0);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn the_sql_nsfw_rule_agrees_with_is_nsfw() {
        let db = crate::db::Db::open_in_memory().unwrap();
        for rating in Rating::all() {
            // the rule must hold for a literal rating, exactly as it does in a query
            let expr = Rating::nsfw_sql(&format!("'{}'", rating.as_str()));
            let sql = format!("SELECT CASE WHEN {expr} THEN 1 ELSE 0 END");
            let flag: i64 = db
                .with(|conn| conn.query_row(&sql, [], |row| row.get(0)))
                .unwrap();
            assert_eq!(flag != 0, rating.is_nsfw(), "rating {rating}");
        }
    }

    #[test]
    fn a_sensitive_item_and_its_own_metadata_survive_the_round_trip() {
        let db = crate::db::Db::open_in_memory().unwrap();
        let post = crate::source::NormalizedPost::new("twitter", "42");
        let media = vec![NewMedia {
            blob_hash: "hash-1".into(),
            ext: "png".into(),
            mime: None,
            width: Some(100),
            height: Some(100),
            bytes: 7,
            is_video: false,
            poster_hash: None,
            sensitive: true,
            meta_json: Some(r#"{"media_id":7,"sensitive":true}"#.into()),
        }];
        let id = db
            .with(|conn| {
                let (id, _) = upsert(conn, &post, &media)?;
                Ok(id)
            })
            .unwrap();
        let stored = db.with(|conn| get(conn, id)).unwrap();
        assert_eq!(stored.media.len(), 1);
        assert!(stored.media[0].sensitive, "the per-item flag is persisted");
        assert_eq!(
            stored.media[0].meta_json.as_deref(),
            Some(r#"{"media_id":7,"sensitive":true}"#),
            "the item's own extractor metadata is persisted"
        );
    }

    fn a_post(db: &crate::db::Db, label: &str) -> i64 {
        db.with(|conn| {
            let mut post = crate::source::NormalizedPost::new("pixiv", label);
            post.title = Some(format!("post {label}"));
            let (id, _) = upsert(conn, &post, &[])?;
            Ok(id)
        })
        .unwrap()
    }

    #[test]
    fn the_sent_filter_hides_what_already_went_out() {
        let db = crate::db::Db::open_in_memory().unwrap();
        let delivered = a_post(&db, "1");
        let waiting = a_post(&db, "2");
        let channel_id = db
            .with(|conn| crate::db::channels::insert(conn, &crate::model::Channel::new("t", "@t")))
            .unwrap();
        db.with(|conn| {
            crate::db::queue::enqueue(conn, delivered, channel_id, 0)?;
            let queue_id: i64 = conn.query_row(
                "SELECT id FROM queue WHERE post_id = ?1",
                [delivered],
                |row| row.get(0),
            )?;
            crate::db::queue::mark_sent(conn, queue_id, "1", chrono::Utc::now())
        })
        .unwrap();

        let ids = |filter: PostFilter| {
            db.with(|conn| cards(conn, &filter))
                .unwrap()
                .iter()
                .map(|card| card.id)
                .collect::<Vec<_>>()
        };
        // the default (web) view hides what is already out, not what is queued
        let hidden = PostFilter {
            sent: SentFilter::NotSent,
            ..Default::default()
        };
        assert_eq!(ids(hidden.clone()), vec![waiting]);
        assert_eq!(db.with(|conn| count_cards(conn, &hidden)).unwrap(), 1);

        let only = PostFilter {
            sent: SentFilter::Sent,
            ..Default::default()
        };
        assert_eq!(ids(only), vec![delivered]);
        // `Any` is the CLI's view: everything
        assert_eq!(ids(PostFilter::default()).len(), 2);
    }

    #[test]
    fn cards_name_the_submitter_and_flag_guests() {
        let db = crate::db::Db::open_in_memory().unwrap();
        let post_id = a_post(&db, "1");
        db.with(|conn| {
            conn.execute(
                "INSERT INTO users (tg_id, username, first_name, role, created_at)
                 VALUES (42, 'fan', NULL, 'guest', '2026-01-01T00:00:00Z')",
                [],
            )?;
            set_submitted_by(conn, post_id, 42)
        })
        .unwrap();

        let card = db
            .with(|conn| cards(conn, &PostFilter::default()))
            .unwrap()
            .pop()
            .unwrap();
        assert_eq!(card.submitted_by, Some(42));
        assert_eq!(
            card.submitter.as_deref(),
            Some("@fan"),
            "the handle is shown"
        );
        assert!(card.submitter_guest, "a guest is flagged");

        // promoting the user clears the flag: same post, different role
        db.with(|conn| {
            conn.execute("UPDATE users SET role = 'admin' WHERE tg_id = 42", [])?;
            Ok(())
        })
        .unwrap();
        let card = db
            .with(|conn| cards(conn, &PostFilter::default()))
            .unwrap()
            .pop()
            .unwrap();
        assert!(!card.submitter_guest, "an admin submission is not flagged");

        // the detail page names the user the same way
        let (tg_id, label, admin) = db
            .with(|conn| submitter(conn, post_id))
            .unwrap()
            .expect("a submitter");
        assert_eq!((tg_id, label.as_str(), admin), (42, "@fan", true));
        // a post that did not come through the bot is not a guest submission:
        // the LEFT JOIN leaves `users.role` NULL, which once read as "guest"
        let plain = a_post(&db, "2");
        assert_eq!(db.with(|conn| submitter(conn, plain)).unwrap(), None);
        let plain_card = db
            .with(|conn| cards(conn, &PostFilter::default()))
            .unwrap()
            .into_iter()
            .find(|card| card.id == plain)
            .expect("the plain post");
        assert!(
            !plain_card.submitter_guest,
            "no submitter is not the same as a guest submitter"
        );
        assert_eq!(plain_card.submitter, None);
    }

    #[test]
    fn existing_rednote_posts_recover_attribution_from_successful_imports() {
        let db = crate::db::Db::open_in_memory().unwrap();
        db.with(|conn| {
            let source_id = "674051740000000007027a15";
            let mut post = NormalizedPost::new("rednote", source_id);
            post.url = Some(format!("https://www.rednote.com/explore/{source_id}"));
            let (id, _) = upsert(conn, &post, &[])?;
            let link = format!(
                "https://www.rednote.com/discovery/item/{source_id}?xsec_token=sample%3D&xsec_source=pc_feed"
            );
            let job_id = super::super::jobs::create(conn, "import", &link, 0)?;
            super::super::jobs::attach_post(conn, job_id, id)?;
            super::super::jobs::set_state(conn, job_id, "done", None)?;
            let stored = get(conn, id)?;
            assert_eq!(stored.url, post.url);
            assert_eq!(stored.caption_url.as_deref(), Some(link.as_str()));
            Ok(())
        })
        .unwrap();
    }
}
