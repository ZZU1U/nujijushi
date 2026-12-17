//! Backfill the text-derived tags added after the initial archive schema.
//!
//! This is data-only: titles, descriptions, raw source metadata and existing
//! source snapshots already contain the evidence. Manual edits and recorded
//! source-tag removals stay intact because the backfill only adds missing
//! `source` links; the visible-tag view still hides removed source tags.

use std::collections::HashMap;

use crate::db::sql::{Connection, params};
use crate::db::tags;
use crate::error::Result;

type PostRow = (i64, Option<String>, Option<String>, Option<String>);
type SourceRow = (i64, Option<String>, Option<String>, Option<String>, String);
const BATCH: i64 = 200;

fn post_rows_portable(conn: &Connection<'_>, after: i64) -> Result<Vec<PostRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, title, description, raw_json FROM posts
         WHERE id > ?1 ORDER BY id LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![after, BATCH], |row| {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
    })?;
    rows.collect()
}

fn source_rows_portable(conn: &Connection<'_>, after: i64) -> Result<Vec<SourceRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, title, description, raw_json, tags_json FROM source_posts
         WHERE id > ?1 ORDER BY id LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![after, BATCH], |row| {
        Ok((
            row.get(0)?,
            row.get(1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
        ))
    })?;
    rows.collect()
}

fn extracted_tags(
    title: Option<&str>,
    description: Option<&str>,
    raw_json: Option<&str>,
) -> Vec<String> {
    let mut names = Vec::new();
    for text in [title, description].into_iter().flatten() {
        names.extend(tags::text_tags(text));
    }
    if let Some(raw_json) = raw_json {
        names.extend(crate::source::normalize::metadata_text_tags(raw_json));
    }
    tags::normalize_all(names)
}

fn upsert_tag_portable(conn: &Connection<'_>, name: &str) -> Result<i64> {
    conn.execute(
        "INSERT INTO tags (name, display) VALUES (?1, ?1) ON CONFLICT (name) DO NOTHING",
        [name],
    )?;
    conn.query_row("SELECT id FROM tags WHERE name = ?1", [name], |row| {
        row.get(0)
    })
}

/// Backfill PostgreSQL and MySQL archives. SQLite uses the direct transaction
/// variant below because its migration runner holds a `rusqlite` transaction.
pub(super) fn backfill(conn: &Connection<'_>) -> Result<()> {
    let aliases = tags::load_aliases(conn)?;
    let mut after = 0;
    loop {
        let posts = post_rows_portable(conn, after)?;
        let Some(last) = posts.last().map(|row| row.0) else {
            break;
        };
        after = last;
        for (post_id, title, description, raw_json) in posts {
            let names = tags::apply_aliases(
                extracted_tags(
                    title.as_deref(),
                    description.as_deref(),
                    raw_json.as_deref(),
                ),
                &aliases,
            );
            for name in names {
                let tag_id = upsert_tag_portable(conn, &name)?;
                conn.execute(
                    "INSERT INTO post_tags (post_id, tag_id, origin) VALUES (?1, ?2, 'source')
                     ON CONFLICT (post_id, tag_id, origin) DO NOTHING",
                    params![post_id, tag_id],
                )?;
            }
        }
    }
    let mut after = 0;
    loop {
        let sources = source_rows_portable(conn, after)?;
        let Some(last) = sources.last().map(|row| row.0) else {
            break;
        };
        after = last;
        backfill_sources(sources, |id, names| {
            let serialized = serde_json::to_string(&names)?;
            conn.execute(
                "UPDATE source_posts SET tags_json = ?1 WHERE id = ?2",
                params![serialized, id],
            )?;
            Ok(())
        })?;
    }
    Ok(())
}

pub(super) fn backfill_sqlite(conn: &rusqlite::Connection) -> Result<()> {
    let aliases: HashMap<String, String> = {
        let mut stmt = conn.prepare("SELECT from_tag, to_tag FROM tag_aliases")?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let mut after = 0;
    loop {
        let posts: Vec<PostRow> = {
            let mut stmt = conn.prepare(
                "SELECT id, title, description, raw_json FROM posts
                 WHERE id > ?1 ORDER BY id LIMIT ?2",
            )?;
            let rows = stmt.query_map(rusqlite::params![after, BATCH], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        let Some(last) = posts.last().map(|row| row.0) else {
            break;
        };
        after = last;
        for (post_id, title, description, raw_json) in posts {
            let names = tags::apply_aliases(
                extracted_tags(
                    title.as_deref(),
                    description.as_deref(),
                    raw_json.as_deref(),
                ),
                &aliases,
            );
            for name in names {
                conn.execute(
                    "INSERT INTO tags (name, display) VALUES (?1, ?1) ON CONFLICT (name) DO NOTHING",
                    [name.as_str()],
                )?;
                let tag_id: i64 = conn.query_row(
                    "SELECT id FROM tags WHERE name = ?1",
                    [name.as_str()],
                    |row| row.get(0),
                )?;
                conn.execute(
                    "INSERT OR IGNORE INTO post_tags (post_id, tag_id, origin)
                     VALUES (?1, ?2, 'source')",
                    rusqlite::params![post_id, tag_id],
                )?;
            }
        }
    }
    let mut after = 0;
    loop {
        let sources: Vec<SourceRow> = {
            let mut stmt = conn.prepare(
                "SELECT id, title, description, raw_json, tags_json FROM source_posts
                 WHERE id > ?1 ORDER BY id LIMIT ?2",
            )?;
            let rows = stmt.query_map(rusqlite::params![after, BATCH], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            })?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        let Some(last) = sources.last().map(|row| row.0) else {
            break;
        };
        after = last;
        backfill_sources(sources, |id, names| {
            let serialized = serde_json::to_string(&names)?;
            conn.execute(
                "UPDATE source_posts SET tags_json = ?1 WHERE id = ?2",
                rusqlite::params![serialized, id],
            )?;
            Ok(())
        })?;
    }
    Ok(())
}

fn backfill_sources(
    sources: Vec<SourceRow>,
    mut update: impl FnMut(i64, &[String]) -> Result<()>,
) -> Result<()> {
    for (id, title, description, raw_json, tags_json) in sources {
        let existing: Vec<String> = serde_json::from_str(&tags_json).unwrap_or_default();
        let names = tags::normalize_all(existing.iter().cloned().chain(extracted_tags(
            title.as_deref(),
            description.as_deref(),
            raw_json.as_deref(),
        )));
        if names != existing {
            update(id, &names)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backfill_adds_text_tags_without_resurrecting_removals() -> Result<()> {
        let db = crate::db::Db::open_in_memory()?;
        db.with_sqlite(|conn| {
            conn.execute(
                "INSERT INTO posts (source, source_id, title, description, rating, imported_at, updated_at)
                 VALUES ('twitter', '1', 'old title', 'めたもる♡wip rkgk #AIart', 'sfw',
                         '2025-01-01T00:00:00Z', '2025-01-01T00:00:00Z')",
                [],
            )?;
            let post_id = conn.last_insert_rowid();
            conn.execute(
                "INSERT INTO tags (name, display) VALUES ('keep', 'keep'), ('manual', 'manual'), ('wip', 'wip')",
                [],
            )?;
            conn.execute(
                "INSERT INTO post_tags (post_id, tag_id, origin)
                 SELECT ?1, id, 'source' FROM tags WHERE name = 'keep'",
                [post_id],
            )?;
            conn.execute(
                "INSERT INTO post_tags (post_id, tag_id, origin)
                 SELECT ?1, id, 'manual' FROM tags WHERE name = 'manual'",
                [post_id],
            )?;
            conn.execute(
                "INSERT INTO post_tag_removals (post_id, tag_id)
                 SELECT ?1, id FROM tags WHERE name = 'wip'",
                [post_id],
            )?;

            let raw = serde_json::json!({
                "category": "twitter",
                "tweet_id": 2,
                "content": "wip #AIart",
                "author": {"id": 2, "name": "artist", "description": "rkgkとらくがき"}
            })
            .to_string();
            conn.execute(
                "INSERT INTO posts (source, source_id, rating, imported_at, updated_at, raw_json)
                 VALUES ('twitter', '2', 'sfw', '2025-01-01T00:00:00Z', '2025-01-01T00:00:00Z', ?1)",
                [&raw],
            )?;

            conn.execute(
                "INSERT INTO source_posts (source, source_id, title, description, rating,
                     tags_json, raw_json, imported_at, updated_at)
                 VALUES ('twitter', '3', 'source title', 'work in progress #rkgk', 'sfw',
                         '[\"existing\"]', ?1, '2025-01-01T00:00:00Z', '2025-01-01T00:00:00Z')",
                [r#"{"author":{"description":"AIart"}}"#],
            )?;

            backfill_sqlite(conn)?;
            backfill_sqlite(conn)?;

            let source_tags: Vec<String> = {
                let mut stmt = conn.prepare(
                    "SELECT t.name FROM post_tags pt JOIN tags t ON t.id = pt.tag_id
                     WHERE pt.post_id = ?1 AND pt.origin = 'source' ORDER BY t.name",
                )?;
                let rows = stmt.query_map([post_id], |row| row.get(0))?;
                rows.collect::<rusqlite::Result<_>>()?
            };
            assert_eq!(
                source_tags,
                ["ai_generated", "keep", "rkgk", "wip"],
                "backfill adds text tags once and preserves the existing source tag"
            );
            let visible: Vec<String> = {
                let mut stmt = conn.prepare(
                    "SELECT t.name FROM active_post_tags pt JOIN tags t ON t.id = pt.tag_id
                     WHERE pt.post_id = ?1 ORDER BY pt.position, pt.tag_id",
                )?;
                let rows = stmt.query_map([post_id], |row| row.get(0))?;
                rows.collect::<rusqlite::Result<_>>()?
            };
            assert!(visible.contains(&"keep".to_string()));
            assert!(visible.contains(&"manual".to_string()));
            assert!(visible.contains(&"rkgk".to_string()));
            assert!(visible.contains(&"ai_generated".to_string()));
            assert!(!visible.contains(&"wip".to_string()), "{visible:?}");

            let raw_tags: Vec<String> = {
                let mut stmt = conn.prepare(
                    "SELECT t.name FROM post_tags pt JOIN tags t ON t.id = pt.tag_id
                     WHERE pt.post_id = 2 AND pt.origin = 'source' ORDER BY t.name",
                )?;
                let rows = stmt.query_map([], |row| row.get(0))?;
                rows.collect::<rusqlite::Result<_>>()?
            };
            assert_eq!(raw_tags, ["ai_generated", "rkgk", "wip"]);

            let snapshot: String =
                conn.query_row("SELECT tags_json FROM source_posts WHERE source_id = '3'", [], |row| {
                    row.get(0)
                })?;
            let snapshot: Vec<String> = serde_json::from_str(&snapshot)?;
            assert_eq!(snapshot, ["existing", "rkgk", "wip", "ai_generated"]);
            Ok(())
        })
    }
}
