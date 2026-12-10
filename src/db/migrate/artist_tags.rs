//! Server equivalent of the data backfill in SQLite migration 0032.

use crate::db::sql::{Connection, OptionalExtension, params};
use crate::error::Result;

const CANONICAL: &str = "ai_generated";
const OLD_NAMES: &str = "'aigenerated', 'ai_generated_art', 'ai生成', 'ai生成作品'";

pub(super) fn backfill(conn: &Connection<'_>) -> Result<()> {
    let aliases: i64 = conn.query_row(
        &format!("SELECT COUNT(*) FROM tags WHERE name IN ({OLD_NAMES})"),
        [],
        |row| row.get(0),
    )?;
    let tag_id = if aliases > 0 {
        let tag_id = canonical_tag(conn)?;
        consolidate_links(conn, tag_id)?;
        Some(tag_id)
    } else {
        None
    };
    backfill_pixiv(conn, tag_id)?;
    consolidate_rules(conn)
}

fn canonical_tag(conn: &Connection<'_>) -> Result<i64> {
    conn.execute(
        "INSERT OR IGNORE INTO tags (name, display) VALUES (?1, ?1)",
        [CANONICAL],
    )?;
    conn.query_row("SELECT id FROM tags WHERE name = ?1", [CANONICAL], |row| {
        row.get(0)
    })
}

fn consolidate_links(conn: &Connection<'_>, tag_id: i64) -> Result<()> {
    let old_ids = format!("SELECT id FROM tags WHERE name IN ({OLD_NAMES})");
    // Decide which removals to carry over before copying any source links. A
    // visible source spelling takes precedence over a removed spelling.
    let mut stmt = conn.prepare(&format!(
        "SELECT r.post_id,
                MAX(CASE WHEN v.tag_id = ?1 THEN 1 ELSE 0 END),
                MAX(CASE WHEN v.tag_id <> ?1 THEN 1 ELSE 0 END)
         FROM post_tag_removals r
         LEFT JOIN visible_post_tag_links v ON v.post_id = r.post_id AND v.origin = 'source'
           AND (v.tag_id = ?1 OR v.tag_id IN ({old_ids}))
         WHERE r.tag_id = ?1 OR r.tag_id IN ({old_ids})
         GROUP BY r.post_id"
    ))?;
    for row in stmt.query_map([tag_id], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, bool>(1)?,
            row.get::<_, bool>(2)?,
        ))
    })? {
        let (post_id, canonical_visible, alias_visible) = row?;
        if alias_visible {
            conn.execute(
                "DELETE FROM post_tag_removals WHERE post_id = ?1 AND tag_id = ?2",
                [post_id, tag_id],
            )?;
        } else if !canonical_visible {
            conn.execute(
                "INSERT OR IGNORE INTO post_tag_removals (post_id, tag_id) VALUES (?1, ?2)",
                [post_id, tag_id],
            )?;
        }
    }
    conn.execute(
        &format!(
            "INSERT OR IGNORE INTO post_tags (post_id, tag_id, origin)
                 SELECT post_id, ?1, origin FROM post_tags WHERE tag_id IN ({old_ids})"
        ),
        [tag_id],
    )?;
    for table in ["post_tags", "post_tag_removals"] {
        conn.execute(
            &format!("DELETE FROM {table} WHERE tag_id IN ({old_ids})"),
            [],
        )?;
    }
    Ok(())
}

fn backfill_pixiv(conn: &Connection<'_>, mut tag_id: Option<i64>) -> Result<()> {
    // Both backends store raw_json as text. Parse in Rust so malformed legacy
    // JSON can't abort an upgrade, including on PostgreSQL 14 and 15.
    let mut stmt = conn.prepare(
        "SELECT id, raw_json FROM posts WHERE id > ?1 AND source = 'pixiv'
           AND raw_json IS NOT NULL ORDER BY id LIMIT 256",
    )?;
    let mut after = 0;
    loop {
        let mut rows = stmt
            .query_map([after], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })?
            .peekable();
        if rows.peek().is_none() {
            return Ok(());
        }
        for row in rows {
            let (post_id, raw) = row?;
            after = post_id;
            if !has_pixiv_flag(&raw) {
                continue;
            }
            let tag = match tag_id {
                Some(tag) => tag,
                None => *tag_id.insert(canonical_tag(conn)?),
            };
            conn.execute(
                "INSERT OR IGNORE INTO post_tags (post_id, tag_id, origin) VALUES (?1, ?2, 'source')",
                [post_id, tag],
            )?;
        }
    }
}

fn has_pixiv_flag(raw: &str) -> bool {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) else {
        return false;
    };
    ["aiType", "illust_ai_type", "ai_type"].iter().any(|key| {
        value
            .get(key)
            .is_some_and(|flag| flag.as_f64() == Some(2.0) || flag.as_str() == Some("2"))
    })
}

fn consolidate_rules(conn: &Connection<'_>) -> Result<()> {
    let matching_rule = conn
        .query_row(
            &format!(
                "SELECT action, note FROM tag_rules WHERE tag IN ({OLD_NAMES})
                 ORDER BY CASE WHEN action = 'block' THEN 0 ELSE 1 END, tag LIMIT 1"
            ),
            [],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
        )
        .optional()?;
    if let Some((action, note)) = matching_rule {
        conn.execute(
            "INSERT OR IGNORE INTO tag_rules (tag, action, note) VALUES (?1, ?2, ?3)",
            params![CANONICAL, action, note],
        )?;
        if action == "block" {
            conn.execute(
                "UPDATE tag_rules SET action = 'block' WHERE tag = ?1",
                [CANONICAL],
            )?;
        }
        conn.execute(
            &format!("DELETE FROM tag_rules WHERE tag IN ({OLD_NAMES})"),
            [],
        )?;
    }
    Ok(())
}
