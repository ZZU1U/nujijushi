//! Attach watched feeds to the archive account they follow.

use crate::db::sql::{Connection, Dialect, params};
use crate::error::Result;

/// MySQL cannot retry `ALTER TABLE ... ADD COLUMN`. The migration runner holds
/// the schema lock, so the check and the single atomic change cannot race.
pub(super) fn ensure_mysql_watches_column(conn: &Connection<'_>) -> Result<()> {
    if super::column_exists(conn, "watched_sources", "author_id")? {
        return Ok(());
    }
    conn.execute_batch(
        "ALTER TABLE watched_sources
             ADD COLUMN author_id BIGINT NULL,
             ADD KEY idx_watched_sources_author (author_id),
             ADD CONSTRAINT fk_watched_sources_author FOREIGN KEY (author_id)
                 REFERENCES authors (id) ON DELETE SET NULL",
    )
}

/// Give existing watches their artist account when the stored feed URL names
/// exactly one native creator identity. Ambiguous feeds keep NULL.
///
/// The URLs are the canonical forms `source::watch::Feed::parse` stores, so
/// the derivation mirrors that parser: only Pixiv user pages, FANBOX creator
/// subdomains and Pawchive creator pages name an account. X, Bluesky, Danbooru
/// and Gelbooru feeds have no deterministic author id.
pub(super) fn backfill(conn: &Connection<'_>) -> Result<()> {
    let mut after = 0i64;
    loop {
        let page: Vec<(i64, String)> = {
            let mut stmt = conn.prepare(
                "SELECT id, url FROM watched_sources
                  WHERE author_id IS NULL AND id > ?1 ORDER BY id LIMIT 128",
            )?;
            stmt.query_map([after], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<Result<Vec<_>>>()?
        };
        let Some(&(last, _)) = page.last() else {
            return Ok(());
        };
        for (id, url) in page {
            if let Some((source, source_id)) = creator_identity(&url)
                && let Some(author_id) = sole_author(conn, source, &source_id)?
            {
                conn.execute(
                    "UPDATE watched_sources SET author_id = ?2 WHERE id = ?1",
                    params![id, author_id],
                )?;
            }
        }
        after = last;
    }
}

/// The SQLite migration runs on a raw `rusqlite` transaction; this is the same
/// pass without the portable facade (and without the MySQL identity branch,
/// which cannot occur there).
pub(super) fn backfill_sqlite(conn: &rusqlite::Connection) -> Result<()> {
    let mut after = 0i64;
    loop {
        let page: Vec<(i64, String)> = {
            let mut stmt = conn.prepare(
                "SELECT id, url FROM watched_sources
                  WHERE author_id IS NULL AND id > ?1 ORDER BY id LIMIT 128",
            )?;
            stmt.query_map([after], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
        };
        let Some(&(last, _)) = page.last() else {
            return Ok(());
        };
        for (id, url) in page {
            if let Some((source, source_id)) = creator_identity(&url)
                && let Some(author_id) = sole_author_sqlite(conn, source, &source_id)?
            {
                conn.execute(
                    "UPDATE watched_sources SET author_id = ?2 WHERE id = ?1",
                    rusqlite::params![id, author_id],
                )?;
            }
        }
        after = last;
    }
}

/// The `(source, account id)` a canonical watch URL names, or None when the
/// feed does not identify exactly one native account.
fn creator_identity(raw: &str) -> Option<(&'static str, String)> {
    let url = url::Url::parse(raw.trim()).ok()?;
    let path: Vec<_> = url.path().trim_matches('/').split('/').collect();
    match (url.host_str(), path.as_slice()) {
        // The numeric Pixiv user id is both the watch identity and the author
        // account id the importer stores.
        (
            Some("www.pixiv.net" | "pixiv.net"),
            ["users", id]
            | ["users", id, "artworks"]
            | ["en", "users", id]
            | ["en", "users", id, "artworks"],
        ) if !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()) => {
            Some(("pixiv", (*id).to_string()))
        }
        // Feed::parse stores `{creator}.fanbox.cc/posts`; the importer keeps the
        // lowercased creator id as the author account id.
        (Some(host), ["" | "posts"]) => {
            let creator = host.strip_suffix(".fanbox.cc")?.to_ascii_lowercase();
            valid_fanbox_creator(&creator).then_some(Some(("fanbox", creator)))?
        }
        // Pawchive URLs carry the service-scoped account identity directly.
        _ => {
            let creator = nujijushi_sources::pawchive::creator_ref(raw)?;
            Some((
                "pawchive",
                nujijushi_sources::pawchive::author_source_id(&creator.service, &creator.creator),
            ))
        }
    }
}

/// The creator-id rule `source::fanbox::creator_id` applies, mirrored here
/// because that helper is private to the source module.
fn valid_fanbox_creator(creator: &str) -> bool {
    !creator.is_empty()
        && creator.len() <= 63
        && !creator.eq_ignore_ascii_case("www")
        && creator
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
}

/// The single author row for an exact identity match, if there is exactly one.
/// MySQL's default collation equates case and accent variants, so identities
/// compare as binary there, matching the rest of the artist lookups.
fn sole_author(conn: &Connection<'_>, source: &str, source_id: &str) -> Result<Option<i64>> {
    let identity = if conn.dialect() == Dialect::MySql {
        "CAST(a.source AS BINARY) = CAST(?1 AS BINARY)
          AND CAST(a.source_id AS BINARY) = CAST(?2 AS BINARY)"
    } else {
        "a.source = ?1 AND a.source_id = ?2"
    };
    let mut stmt = conn.prepare(&format!("SELECT a.id FROM authors a WHERE {identity}"))?;
    let ids = stmt
        .query_map(params![source, source_id], |row| row.get::<_, i64>(0))?
        .collect::<Result<Vec<_>>>()?;
    Ok(sole(ids))
}

/// The exact-match rule both backfills share: attach only when one author row
/// answers, so a colliding or missing account never silently wins.
fn sole(ids: Vec<i64>) -> Option<i64> {
    (ids.len() == 1).then(|| ids[0])
}

fn sole_author_sqlite(
    conn: &rusqlite::Connection,
    source: &str,
    source_id: &str,
) -> Result<Option<i64>> {
    let mut stmt =
        conn.prepare("SELECT a.id FROM authors a WHERE a.source = ?1 AND a.source_id = ?2")?;
    let ids = stmt
        .query_map(rusqlite::params![source, source_id], |row| {
            row.get::<_, i64>(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(sole(ids))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::sql::Backend;

    const FIXTURE: &str = "CREATE TABLE authors (
         id INTEGER PRIMARY KEY, source TEXT NOT NULL, source_id TEXT NOT NULL,
         name TEXT, handle TEXT, url TEXT, blocked INTEGER NOT NULL DEFAULT 0,
         created_at TEXT NOT NULL
     );
     CREATE TABLE watched_sources (
         id INTEGER PRIMARY KEY, name TEXT NOT NULL, url TEXT NOT NULL,
         initial_batch INTEGER NOT NULL,
         author_id INTEGER REFERENCES authors (id) ON DELETE SET NULL
     );
     INSERT INTO authors (source, source_id, created_at)
         VALUES ('pixiv', '4242', '2026-01-01T00:00:00Z'),
                ('fanbox', 'gallery', '2026-01-01T00:00:00Z');
     INSERT INTO watched_sources (name, url, initial_batch) VALUES
         ('Pixiv feed', 'https://www.pixiv.net/users/4242/artworks', 10),
         ('FANBOX feed', 'https://gallery.fanbox.cc/posts', 10),
         ('X feed', 'https://x.com/artist/media', 10),
         ('Unknown Pixiv feed', 'https://www.pixiv.net/users/999/artworks', 10);";

    const ASSIGNED: [(&str, Option<i64>); 4] = [
        ("https://www.pixiv.net/users/4242/artworks", Some(1)),
        ("https://gallery.fanbox.cc/posts", Some(2)),
        ("https://x.com/artist/media", None),
        ("https://www.pixiv.net/users/999/artworks", None),
    ];

    /// The backfill attaches only feeds whose canonical URL names exactly one
    /// known native account; everything else stays unassigned. This exercises
    /// the facade path the server migration uses.
    #[test]
    fn backfill_matches_only_unambiguous_native_accounts() {
        let mut backend = Backend::sqlite_in_memory().unwrap();
        backend.execute_batch(FIXTURE).unwrap();
        let conn = backend.conn();
        backfill(&conn).unwrap();
        let assigned: Vec<(String, Option<i64>)> = conn
            .prepare("SELECT url, author_id FROM watched_sources ORDER BY id")
            .unwrap()
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, Option<i64>>(1)?))
            })
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap();
        assert_eq!(
            assigned,
            vec![
                (
                    "https://www.pixiv.net/users/4242/artworks".to_string(),
                    Some(1)
                ),
                ("https://gallery.fanbox.cc/posts".to_string(), Some(2)),
                ("https://x.com/artist/media".to_string(), None),
                ("https://www.pixiv.net/users/999/artworks".to_string(), None),
            ]
        );
        // A rerun is a no-op: assigned rows are skipped, others stay NULL.
        backfill(&conn).unwrap();
    }

    /// The SQLite migration runs on the raw connection inside its transaction.
    #[test]
    fn backfill_sqlite_assigns_the_same_accounts() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(FIXTURE).unwrap();
        backfill_sqlite(&conn).unwrap();
        let assigned: Vec<(String, Option<i64>)> = conn
            .prepare("SELECT url, author_id FROM watched_sources ORDER BY id")
            .unwrap()
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, Option<i64>>(1)?))
            })
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        for ((url, author), (expected_url, expected_author)) in assigned.into_iter().zip(ASSIGNED) {
            assert_eq!(url, expected_url);
            assert_eq!(author, expected_author);
        }
        backfill_sqlite(&conn).unwrap();
    }
}
