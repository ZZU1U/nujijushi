//! Upgrade an archive to description-derived inactive source suggestions.

use std::collections::{HashMap, HashSet};

use crate::db::artists::sources::ORIGIN_SOURCE;
use crate::db::sql::{Connection, params};
use crate::error::Result;
use crate::source::{links, normalize, watch::Feed};

use super::column_exists;

type SqliteAuthor = (
    i64,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
);

/// MySQL cannot retry `ALTER TABLE ... ADD COLUMN`; the migration runner holds
/// the schema lock around this check and the change.
pub(super) fn ensure_mysql_author_description(conn: &Connection<'_>) -> Result<()> {
    if column_exists(conn, "authors", "description")? {
        return Ok(());
    }
    conn.execute("ALTER TABLE authors ADD COLUMN description TEXT NULL", [])?;
    Ok(())
}

fn remember_latest(bios: &mut HashMap<i64, String>, author_id: i64, raw_json: &str) {
    if let Some(bio) = normalize::metadata_artist_description(raw_json)
        && !bio.trim().is_empty()
    {
        bios.insert(author_id, bio);
    }
}

fn collect_bios<'a>(
    author_keys: &HashMap<(String, String), i64>,
    posts: impl IntoIterator<Item = (i64, &'a str)>,
    sources: impl IntoIterator<Item = (String, String, &'a str)>,
) -> HashMap<i64, String> {
    let mut bios = HashMap::new();
    for (author_id, raw_json) in posts {
        remember_latest(&mut bios, author_id, raw_json);
    }
    for (source, author_source_id, raw_json) in sources {
        if let Some(author_id) = author_keys.get(&(source, author_source_id)) {
            remember_latest(&mut bios, *author_id, raw_json);
        }
    }
    bios
}

/// Server backfill runs inside the migration transaction through the portable
/// facade, reusing the same suggestion sync as new imports.
pub(super) fn backfill(conn: &Connection<'_>) -> Result<()> {
    let mut author_keys = HashMap::new();
    let mut stmt = conn.prepare("SELECT id, source, source_id FROM authors")?;
    for row in stmt.query_map([], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
        ))
    })? {
        let (id, source, source_id) = row?;
        author_keys.insert((source, source_id), id);
    }
    let posts: Vec<(i64, String)> = {
        let mut stmt = conn.prepare(
            "SELECT author_id, raw_json FROM posts
             WHERE author_id IS NOT NULL AND raw_json IS NOT NULL ORDER BY id",
        )?;
        stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<Vec<_>>>()?
    };
    let sources: Vec<(String, String, String)> = {
        let mut stmt = conn.prepare(
            "SELECT source, author_source_id, raw_json FROM source_posts
             WHERE author_source_id IS NOT NULL AND raw_json IS NOT NULL ORDER BY id",
        )?;
        stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<Result<Vec<_>>>()?
    };
    let bios = collect_bios(
        &author_keys,
        posts.iter().map(|(id, raw)| (*id, raw.as_str())),
        sources
            .iter()
            .map(|(source, author, raw)| (source.clone(), author.clone(), raw.as_str())),
    );
    for (author_id, bio) in bios {
        conn.execute(
            "UPDATE authors SET description = COALESCE(description, ?2) WHERE id = ?1",
            params![author_id, &bio],
        )?;
        crate::db::artists::sources::sync_description(conn, author_id, ORIGIN_SOURCE, Some(&bio))?;
    }
    Ok(())
}

/// SQLite migrations use a raw rusqlite transaction. Populate the new column
/// and suggestions directly while applying the same parser and exclusions.
pub(super) fn backfill_sqlite(conn: &rusqlite::Connection) -> Result<()> {
    let authors: Vec<SqliteAuthor> = {
        let mut stmt = conn
            .prepare("SELECT id, source, source_id, name, handle, url FROM authors ORDER BY id")?;
        stmt.query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut author_keys = HashMap::new();
    let mut models = HashMap::new();
    for (id, source, source_id, name, handle, url) in &authors {
        author_keys.insert((source.clone(), source_id.clone()), *id);
        models.insert(
            *id,
            crate::model::Author {
                id: *id,
                source: source.clone(),
                source_id: source_id.clone(),
                name: name.clone(),
                handle: handle.clone(),
                url: url.clone(),
                blocked: false,
                credit: None,
            },
        );
    }
    let mut groups: HashMap<i64, Vec<&crate::model::Author>> = HashMap::new();
    {
        let mut stmt = conn.prepare("SELECT author_id, artist_id FROM artist_identities")?;
        let rows = stmt
            .query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (author_id, artist_id) in rows {
            if let Some(author) = models.get(&author_id) {
                groups.entry(artist_id).or_default().push(author);
            }
        }
    }
    let mut watched = HashSet::new();
    {
        let mut stmt = conn.prepare("SELECT url FROM watched_sources")?;
        for url in stmt.query_map([], |row| row.get::<_, String>(0))? {
            watched.insert(url?);
        }
    }
    let posts: Vec<(i64, String)> = {
        let mut stmt = conn.prepare(
            "SELECT author_id, raw_json FROM posts
             WHERE author_id IS NOT NULL AND raw_json IS NOT NULL ORDER BY id",
        )?;
        stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    let sources: Vec<(String, String, String)> = {
        let mut stmt = conn.prepare(
            "SELECT source, author_source_id, raw_json FROM source_posts
             WHERE author_source_id IS NOT NULL AND raw_json IS NOT NULL ORDER BY id",
        )?;
        stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    let bios = collect_bios(
        &author_keys,
        posts.iter().map(|(id, raw)| (*id, raw.as_str())),
        sources
            .iter()
            .map(|(source, author, raw)| (source.clone(), author.clone(), raw.as_str())),
    );
    let now = crate::db::fmt_ts(chrono::Utc::now());
    for (author_id, bio) in bios {
        conn.execute(
            "UPDATE authors SET description = COALESCE(description, ?2) WHERE id = ?1",
            rusqlite::params![author_id, bio],
        )?;
        let artist_id = conn.query_row(
            "SELECT artist_id FROM artist_identities WHERE author_id = ?1",
            [author_id],
            |row| row.get::<_, i64>(0),
        )?;
        let mut excluded = watched.clone();
        for account in groups.get(&artist_id).into_iter().flatten() {
            if let Some(feed) = Feed::for_author(account) {
                excluded.insert(feed.url);
            }
        }
        for link in links::in_description(&bio) {
            if excluded.contains(&link.url) {
                continue;
            }
            conn.execute(
                "INSERT OR IGNORE INTO artist_source_suggestions
                    (account_id, url, source, origin, state, created_at)
                 VALUES (?1, ?2, ?3, ?4, 'suggested', ?5)",
                rusqlite::params![author_id, link.url, link.source, ORIGIN_SOURCE, now],
            )?;
        }
    }
    Ok(())
}
