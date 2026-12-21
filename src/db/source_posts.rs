//! Source identity and independently archived media, separate from saved posts.

use chrono::Utc;
use serde::Serialize;

use crate::db::sql::{Connection, OptionalExtension, Row, params};
use crate::error::Result;
use crate::source::{NormalizedPost, display_import_target};

use super::{fmt_ts, posts::NewMedia};

pub(crate) fn find(conn: &Connection<'_>, source: &str, source_id: &str) -> Result<Option<i64>> {
    conn.query_row(
        "SELECT id FROM source_posts WHERE source = ?1 AND source_id = ?2",
        params![source, source_id],
        |row| row.get(0),
    )
    .optional()
}

pub(crate) fn store(
    conn: &Connection<'_>,
    post: &NormalizedPost,
    media: &[NewMedia],
    submitted_by: Option<i64>,
    archive_only: bool,
) -> Result<(i64, bool)> {
    let existing = find(conn, &post.source, &post.source_id)?;
    let author = post.author.as_ref();
    let now = fmt_ts(Utc::now());
    if archive_only && let Some(author) = author {
        let account_id = super::artists::ensure_source_author(
            conn,
            &post.source,
            author,
            post.author_description.as_deref(),
            &now,
        )?;
        if let (Some(account_id), Some(description)) =
            (account_id, post.author_description.as_deref())
        {
            conn.execute(
                "UPDATE authors SET description = ?2 WHERE id = ?1",
                params![account_id, description],
            )?;
            super::artists::sources::sync_description(
                conn,
                account_id,
                super::artists::sources::ORIGIN_SOURCE,
                Some(description),
            )?;
        }
    }
    // MySQL cannot read `RETURNING` and PostgreSQL needs the stored row
    // qualified in the conflict update, so the upsert and the read-back stay
    // separate statements. The dialect strips the `source_posts.` prefix and
    // rewrites `excluded.` for MySQL.
    conn.execute(
        "INSERT INTO source_posts (source, source_id, url, caption_url, title, description, rating,
             posted_at, tags_json, author_source_id, author_name, author_handle, author_url,
             raw_json, notes, submitted_by, imported_at, updated_at, owns_media)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?17, ?18)
         ON CONFLICT (source, source_id) DO UPDATE SET
             url = COALESCE(excluded.url, source_posts.url),
             caption_url = COALESCE(excluded.caption_url, source_posts.caption_url),
             title = COALESCE(excluded.title, source_posts.title),
             description = COALESCE(excluded.description, source_posts.description),
             rating = excluded.rating,
             posted_at = COALESCE(excluded.posted_at, source_posts.posted_at),
             tags_json = excluded.tags_json,
             author_source_id = COALESCE(excluded.author_source_id, source_posts.author_source_id),
             author_name = COALESCE(excluded.author_name, source_posts.author_name),
             author_handle = COALESCE(excluded.author_handle, source_posts.author_handle),
             author_url = COALESCE(excluded.author_url, source_posts.author_url),
             raw_json = COALESCE(excluded.raw_json, source_posts.raw_json),
             notes = COALESCE(excluded.notes, source_posts.notes),
             submitted_by = COALESCE(source_posts.submitted_by, excluded.submitted_by),
             updated_at = excluded.updated_at,
             metadata_legacy = 0,
             owns_media = MAX(source_posts.owns_media, excluded.owns_media)",
        params![
            post.source,
            post.source_id,
            post.url,
            post.caption_url,
            post.title,
            post.description,
            post.rating.as_str(),
            post.posted_at.map(fmt_ts),
            serde_json::to_string(&post.tags)?,
            author.map(|a| a.source_id.as_str()),
            author.and_then(|a| a.name.as_deref()),
            author.and_then(|a| a.handle.as_deref()),
            author.and_then(|a| a.url.as_deref()),
            post.raw_json,
            post.notes,
            submitted_by,
            now,
            archive_only,
        ],
    )?;
    let (id, owns_media): (i64, bool) = conn.query_row(
        "SELECT id, owns_media FROM source_posts WHERE source = ?1 AND source_id = ?2",
        params![post.source, post.source_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    if owns_media && !media.is_empty() {
        conn.execute("DELETE FROM source_media WHERE source_post_id = ?1", [id])?;
        // `sensitive` is reserved on MySQL 8; quote it through the dialect like
        // media_merges and posts do.
        let sensitive = conn.dialect().quote("sensitive");
        let mut insert = conn.prepare_cached(&format!(
            "INSERT INTO source_media (source_post_id, ordinal, blob_hash, mime, width, height,
                  is_video, poster_hash, {sensitive}, meta_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)"
        ))?;
        for (ordinal, item) in media.iter().enumerate() {
            super::posts::ensure_media_blobs(conn, item)?;
            insert.execute(params![
                id,
                ordinal as i64,
                item.blob_hash,
                item.mime,
                item.width,
                item.height,
                item.is_video,
                item.poster_hash,
                item.sensitive,
                item.meta_json
            ])?;
        }
    }
    Ok((id, existing.is_none()))
}

pub(crate) fn link(conn: &Connection<'_>, saved_post_id: i64, source_post_id: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO saved_post_sources (post_id, source_post_id) VALUES (?1, ?2) ON CONFLICT DO NOTHING",
        params![saved_post_id, source_post_id],
    )?;
    Ok(())
}

pub(crate) fn for_saved_post(conn: &Connection<'_>, id: i64) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare(
        "SELECT source_post_id FROM saved_post_sources WHERE post_id = ?1 ORDER BY source_post_id",
    )?;
    stmt.query_map([id], |row| row.get(0))?.collect()
}

#[derive(Serialize)]
pub(crate) struct SourceCard {
    id: i64,
    source: String,
    source_id: String,
    url: Option<String>,
    title: Option<String>,
    rating: String,
    imported_at: String,
    metadata_legacy: bool,
    archive_only: bool,
}

impl SourceCard {
    pub(crate) fn id(&self) -> i64 {
        self.id
    }
}

#[derive(Serialize)]
pub(crate) struct SourceDetails {
    #[serde(flatten)]
    card: SourceCard,
    description: Option<String>,
    author: Option<String>,
    posted_at: Option<String>,
    tags: Vec<String>,
    saved_post_ids: Vec<i64>,
    media: Vec<SourceFile>,
    independent_media: bool,
}

#[derive(Serialize)]
struct SourceFile {
    ordinal: i64,
    hash: String,
    mime: Option<String>,
    is_video: bool,
    sensitive: bool,
}

const CARD: &str = "s.id, s.source, s.source_id, s.url, s.title, s.rating, s.imported_at, s.metadata_legacy,
    NOT EXISTS(SELECT 1 FROM saved_post_sources link WHERE link.source_post_id = s.id) AS archive_only";

fn card(row: &Row) -> Result<SourceCard> {
    Ok(SourceCard {
        id: row.get("id")?,
        source: row.get("source")?,
        source_id: row.get("source_id")?,
        url: row
            .get::<_, Option<String>>("url")?
            .map(|url| display_import_target(&url).into_owned()),
        title: row.get("title")?,
        rating: row.get("rating")?,
        imported_at: row.get("imported_at")?,
        metadata_legacy: row.get("metadata_legacy")?,
        archive_only: row.get("archive_only")?,
    })
}

pub(crate) fn list(
    conn: &Connection<'_>,
    before: Option<i64>,
    limit: i64,
) -> Result<Vec<SourceCard>> {
    // PostgreSQL cannot infer the type of a parameter that is only tested with
    // `IS NULL`, so the optional cursor is cast explicitly.
    let cursor = conn.dialect().as_int("?1");
    let mut stmt = conn.prepare(&format!(
        "SELECT {CARD} FROM source_posts s
         WHERE ({cursor} IS NULL OR s.id < {cursor})
         ORDER BY s.id DESC LIMIT ?2"
    ))?;
    stmt.query_map(params![before, limit], card)?.collect()
}

pub(crate) fn details(conn: &Connection<'_>, id: i64) -> Result<Option<SourceDetails>> {
    let Some((card, description, name, handle, posted_at, tags, owns)) = conn
        .query_row(
            &format!(
                "SELECT {CARD}, s.description, s.author_name, s.author_handle, s.posted_at,
             s.tags_json, s.owns_media FROM source_posts s WHERE s.id = ?1"
            ),
            [id],
            |row| {
                Ok((
                    card(row)?,
                    row.get("description")?,
                    row.get::<_, Option<String>>("author_name")?,
                    row.get::<_, Option<String>>("author_handle")?,
                    row.get("posted_at")?,
                    row.get::<_, String>("tags_json")?,
                    row.get::<_, bool>("owns_media")?,
                ))
            },
        )
        .optional()?
    else {
        return Ok(None);
    };
    let mut saved = conn.prepare(
        "SELECT post_id FROM saved_post_sources WHERE source_post_id = ?1 ORDER BY post_id",
    )?;
    let saved_post_ids: Vec<i64> = saved
        .query_map([id], |row| row.get(0))?
        .collect::<Result<_>>()?;
    // `sensitive` is reserved on MySQL 8; see `store`.
    let sensitive = conn.dialect().quote("sensitive");
    let (sql, media_id) = if owns {
        (
            format!(
                "SELECT ordinal, blob_hash, mime, is_video, {sensitive} FROM source_media
                 WHERE source_post_id = ?1 ORDER BY ordinal"
            ),
            Some(id),
        )
    } else {
        // The retained legacy source gallery (when present) precedes the outgoing derivatives.
        (
            format!(
                "SELECT ordinal, blob_hash, mime, is_video, {sensitive} FROM media_merge_sources
                 WHERE post_id = ?1
                 UNION ALL
                 SELECT ordinal, blob_hash, mime, is_video, {sensitive} FROM media
                 WHERE post_id = ?1
                   AND NOT EXISTS(SELECT 1 FROM media_merge_sources WHERE post_id = ?1)
                 ORDER BY ordinal"
            ),
            saved_post_ids.first().copied(),
        )
    };
    let media = conn
        .prepare(&sql)?
        .query_map([media_id], |row| {
            Ok(SourceFile {
                ordinal: row.get(0)?,
                hash: row.get(1)?,
                mime: row.get(2)?,
                is_video: row.get(3)?,
                sensitive: row.get(4)?,
            })
        })?
        .collect::<Result<_>>()?;
    Ok(Some(SourceDetails {
        card,
        description,
        author: name.or(handle),
        posted_at,
        tags: serde_json::from_str(&tags)?,
        saved_post_ids,
        media,
        independent_media: owns,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::db::{Db, posts};
    use crate::source::PostAuthor;

    fn file(hash: &str) -> NewMedia {
        NewMedia {
            blob_hash: hash.into(),
            ext: "png".into(),
            bytes: 42,
            mime: None,
            width: Some(12),
            height: Some(12),
            is_video: false,
            poster_hash: None,
            sensitive: false,
            meta_json: None,
        }
    }

    #[test]
    fn archive_mode_refresh_does_not_edit_saved_posts_and_survives_their_removal() {
        let db = Db::open_in_memory().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
        db.with(|conn| {
            let mut post = NormalizedPost::new("local", "linked");
            post.title = Some("Original title".into());
            let first = posts::store_import(conn, &post, &[file("aa11")], None, false, &cfg)?;
            let (saved, source) = (first.post_id.unwrap(), first.source_post_id.unwrap());
            posts::edit_text(conn, saved, Some("Curator title"), None)?;

            cfg.create_saved_post = false;
            post.title = Some("Upstream edit".into());
            let update = posts::store_import(conn, &post, &[file("bb22")], None, false, &cfg)?;
            assert_eq!(update.source_post_id, Some(source));
            assert!(!update.created && update.post_id.is_none());
            let saved_copy = posts::get(conn, saved)?;
            assert_eq!(saved_copy.title.as_deref(), Some("Curator title"));
            assert_eq!(saved_copy.media[0].blob_hash, "aa11");
            let source_copy = details(conn, source)?.unwrap();
            assert_eq!(source_copy.card.title.as_deref(), Some("Upstream edit"));
            assert_eq!(source_copy.media[0].hash, "bb22");

            assert!(posts::delete(conn, saved)?);
            assert!(details(conn, source)?.unwrap().card.archive_only);

            cfg.create_saved_post = true;
            let watched = posts::store_import(conn, &post, &[file("bb22")], None, true, &cfg)?;
            assert!(!watched.created && watched.post_id.is_none());
            let reimport = posts::store_import(conn, &post, &[file("bb22")], None, false, &cfg)?;
            assert!(reimport.created && reimport.post_id.is_some());
            assert_eq!(reimport.source_post_id, Some(source));

            let other = NormalizedPost::new("local", "compatibility-only");
            let legacy = posts::store_import(conn, &other, &[file("cc33")], None, false, &cfg)?;
            assert!(posts::delete(conn, legacy.post_id.unwrap())?);
            assert!(details(conn, legacy.source_post_id.unwrap())?.is_none());
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn archive_only_imports_extract_inactive_suggestions_from_the_author_bio() {
        let db = Db::open_in_memory().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
        cfg.create_saved_post = false;
        db.with(|conn| {
            let mut post = NormalizedPost::new("local", "archive-only-bio");
            post.author = Some(PostAuthor {
                source_id: "archive-only-artist".into(),
                name: Some("Archive Artist".into()),
                handle: None,
                url: None,
            });
            post.author_description = Some(
                "Pixiv: https://www.pixiv.net/users/321\nFanbox: https://archive.fanbox.cc".into(),
            );
            let stored = posts::store_import(conn, &post, &[], None, false, &cfg)?;
            assert!(stored.post_id.is_none());
            let author_id: i64 = conn.query_row(
                "SELECT id FROM authors WHERE source_id = 'archive-only-artist'",
                [],
                |row| row.get(0),
            )?;
            let suggestions = super::super::artists::sources::for_artist(conn, author_id)?;
            assert_eq!(
                suggestions
                    .suggested
                    .iter()
                    .map(|item| item.url.as_str())
                    .collect::<Vec<_>>(),
                [
                    "https://www.pixiv.net/users/321/artworks",
                    "https://archive.fanbox.cc/posts",
                ]
            );
            assert!(super::super::watches::list(conn)?.is_empty());
            assert!(super::super::jobs::list(conn, 10)?.is_empty());

            // A later archive-only refresh updates the public bio and its
            // suggestions without touching the saved posts (there are none).
            post.author_description = Some("Pixiv: https://www.pixiv.net/users/654".into());
            posts::store_import(conn, &post, &[], None, false, &cfg)?;
            let suggestions = super::super::artists::sources::for_artist(conn, author_id)?;
            assert_eq!(
                suggestions
                    .suggested
                    .iter()
                    .map(|item| item.url.as_str())
                    .collect::<Vec<_>>(),
                ["https://www.pixiv.net/users/654/artworks"]
            );
            let description: Option<String> = conn.query_row(
                "SELECT description FROM authors WHERE id = ?1",
                [author_id],
                |row| row.get(0),
            )?;
            assert_eq!(
                description.as_deref(),
                Some("Pixiv: https://www.pixiv.net/users/654")
            );
            Ok(())
        })
        .unwrap();
    }
}
