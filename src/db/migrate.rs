//! Embedded schema migrations for SQLite and server databases.

mod artist_groups;
mod artist_sources;
mod artist_tags;
mod artist_watches;
mod server_lock;
mod source_posts;
mod text_tags;

use rusqlite::Connection;

use crate::db::sql::{self, Dialect};
use crate::error::Result;

const MIGRATIONS: &[&str] = &[
    include_str!("../../migrations/0001_init.sql"),
    include_str!("../../migrations/0002_queue.sql"),
    include_str!("../../migrations/0003_bot.sql"),
    include_str!("../../migrations/0004_storage.sql"),
    include_str!("../../migrations/0005_media_hygiene.sql"),
    include_str!("../../migrations/0006_media_meta.sql"),
    include_str!("../../migrations/0007_tag_provenance.sql"),
    include_str!("../../migrations/0008_queue_alerts.sql"),
    include_str!("../../migrations/0009_watched_sources.sql"),
    include_str!("../../migrations/0010_duplicate_artwork.sql"),
    include_str!("../../migrations/0011_watch_enabled.sql"),
    include_str!("../../migrations/0012_guest_reputation.sql"),
    include_str!("../../migrations/0013_tag_suggestions.sql"),
    include_str!("../../migrations/0014_post_grid_reads.sql"),
    include_str!("../../migrations/0015_media_merges.sql"),
    include_str!("../../migrations/0016_media_compressions.sql"),
    include_str!("../../migrations/0017_tagger_character_names.sql"),
    include_str!("../../migrations/0018_post_text_edits.sql"),
    include_str!("../../migrations/0019_gallery_visibility.sql"),
    include_str!("../../migrations/0020_gallery_order.sql"),
    include_str!("../../migrations/0021_duplicate_index_recovery.sql"),
    include_str!("../../migrations/0022_delivery_links.sql"),
    include_str!("../../migrations/0023_daily_watches.sql"),
    include_str!("../../migrations/0024_pixiv_watch_state.sql"),
    include_str!("../../migrations/0025_post_caption_url.sql"),
    include_str!("../../migrations/0026_mirror_files.sql"),
    include_str!("../../migrations/0027_post_keep_local.sql"),
    include_str!("../../migrations/0028_media_compression_poster.sql"),
    include_str!("../../migrations/0029_job_timing.sql"),
    include_str!("../../migrations/0030_watch_batch_cap.sql"),
    include_str!("../../migrations/0031_recurring_media.sql"),
    include_str!("../../migrations/0032_artist_tags.sql"),
    include_str!("../../migrations/0033_source_posts.sql"),
    include_str!("../../migrations/0034_artist_groups.sql"),
    include_str!("../../migrations/0035_artist_watches.sql"),
    include_str!("../../migrations/0036_jobs_post_state.sql"),
    include_str!("../../migrations/0037_shuffle_queue.sql"),
    include_str!("../../migrations/0038_artist_profiles.sql"),
    include_str!("../../migrations/0039_adaptive_pacing.sql"),
    include_str!("../../migrations/0040_description_tags.sql"),
    include_str!("../../migrations/0041_artist_source_suggestions.sql"),
    include_str!("../../migrations/0042_artist_merge_dismissals.sql"),
    include_str!("../../migrations/0043_phash_duplicate_reindex.sql"),
    include_str!("../../migrations/0044_channel_automation.sql"),
    include_str!("../../migrations/0045_review_decisions.sql"),
    include_str!("../../migrations/0046_rating_suggestions.sql"),
    include_str!("../../migrations/0047_embeddings.sql"),
    include_str!("../../migrations/0048_admin_access.sql"),
    include_str!("../../migrations/0049_approval_models.sql"),
];

/// Migrations that rebuild a referenced table to change a constraint. They run
/// with foreign keys off so child `REFERENCES` clauses and their rows survive;
/// `PRAGMA foreign_keys` is a no-op inside a transaction, so `migrate` toggles
/// it around these migrations instead of in the SQL itself.
const FOREIGN_KEYS_OFF: &[i64] = &[30];

/// Server backends start from a baseline, then apply numbered upgrades.
const POSTGRES_MIGRATIONS: &[&str] = &[
    include_str!("../../migrations/postgres/0001_baseline.sql"),
    include_str!("../../migrations/postgres/0002_artist_tags.sql"),
    include_str!("../../migrations/postgres/0003_source_posts.sql"),
    include_str!("../../migrations/postgres/0004_artist_groups.sql"),
    include_str!("../../migrations/postgres/0005_artist_watches.sql"),
    include_str!("../../migrations/postgres/0006_jobs_post_state.sql"),
    include_str!("../../migrations/postgres/0007_shuffle_queue.sql"),
    include_str!("../../migrations/postgres/0008_artist_profiles.sql"),
    include_str!("../../migrations/postgres/0009_adaptive_pacing.sql"),
    include_str!("../../migrations/postgres/0010_description_tags.sql"),
    include_str!("../../migrations/postgres/0011_artist_source_suggestions.sql"),
    include_str!("../../migrations/postgres/0012_artist_merge_dismissals.sql"),
    include_str!("../../migrations/postgres/0013_phash_duplicate_reindex.sql"),
    include_str!("../../migrations/postgres/0014_channel_automation.sql"),
    include_str!("../../migrations/postgres/0015_review_decisions.sql"),
    include_str!("../../migrations/postgres/0016_rating_suggestions.sql"),
    include_str!("../../migrations/postgres/0017_embeddings.sql"),
    include_str!("../../migrations/postgres/0018_admin_access.sql"),
    include_str!("../../migrations/postgres/0019_approval_models.sql"),
];
const MYSQL_MIGRATIONS: &[&str] = &[
    include_str!("../../migrations/mysql/0001_baseline.sql"),
    include_str!("../../migrations/mysql/0002_artist_tags.sql"),
    include_str!("../../migrations/mysql/0003_source_posts.sql"),
    include_str!("../../migrations/mysql/0004_artist_groups.sql"),
    include_str!("../../migrations/mysql/0005_artist_watches.sql"),
    include_str!("../../migrations/mysql/0006_jobs_post_state.sql"),
    include_str!("../../migrations/mysql/0007_shuffle_queue.sql"),
    include_str!("../../migrations/mysql/0008_artist_profiles.sql"),
    include_str!("../../migrations/mysql/0009_adaptive_pacing.sql"),
    include_str!("../../migrations/mysql/0010_description_tags.sql"),
    include_str!("../../migrations/mysql/0011_artist_source_suggestions.sql"),
    include_str!("../../migrations/mysql/0012_artist_merge_dismissals.sql"),
    include_str!("../../migrations/mysql/0013_phash_duplicate_reindex.sql"),
    include_str!("../../migrations/mysql/0014_channel_automation.sql"),
    include_str!("../../migrations/mysql/0015_review_decisions.sql"),
    include_str!("../../migrations/mysql/0016_rating_suggestions.sql"),
    include_str!("../../migrations/mysql/0017_embeddings.sql"),
    include_str!("../../migrations/mysql/0018_admin_access.sql"),
    include_str!("../../migrations/mysql/0019_approval_models.sql"),
];

pub fn schema_version(conn: &Connection) -> Result<i64> {
    Ok(conn.pragma_query_value(None, "user_version", |row| row.get(0))?)
}

/// Version of a PostgreSQL/MySQL database, tracked in `schema_migrations`.
/// A database that has never been migrated reports 0.
pub fn server_schema_version(conn: &mut sql::Connection<'_>) -> Result<i64> {
    if !table_exists(conn, "schema_migrations")? {
        return Ok(0);
    }
    conn.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
        [],
        |row| row.get(0),
    )
}

fn table_exists(conn: &sql::Connection<'_>, name: &str) -> Result<bool> {
    match conn.dialect() {
        Dialect::Postgres => conn.query_row("SELECT to_regclass(?1) IS NOT NULL", [name], |row| {
            row.get(0)
        }),
        Dialect::MySql => conn.query_row(
            "SELECT COUNT(*) FROM information_schema.tables
             WHERE table_schema = DATABASE() AND table_name = ?1",
            [name],
            |row| row.get::<_, i64>(0).map(|count| count != 0),
        ),
        Dialect::Sqlite => conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = ?1)",
            [name],
            |row| row.get(0),
        ),
    }
}

/// Whether `table` already has `column`. MySQL commits DDL implicitly, so an
/// `ALTER TABLE` in a retried server migration cannot be repeated; the upgrade
/// step checks first. The server migration lock serializes the check and the
/// change, so two processes cannot both pass the check.
fn column_exists(conn: &sql::Connection<'_>, table: &str, column: &str) -> Result<bool> {
    let count: i64 = match conn.dialect() {
        Dialect::Postgres => conn.query_row(
            "SELECT COUNT(*) FROM information_schema.columns
             WHERE table_schema = current_schema() AND table_name = ?1 AND column_name = ?2",
            [table, column],
            |row| row.get(0),
        )?,
        Dialect::MySql => conn.query_row(
            "SELECT COUNT(*) FROM information_schema.columns
             WHERE table_schema = DATABASE() AND table_name = ?1 AND column_name = ?2",
            [table, column],
            |row| row.get(0),
        )?,
        Dialect::Sqlite => conn.query_row(
            "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name = ?2",
            [table, column],
            |row| row.get(0),
        )?,
    };
    Ok(count != 0)
}

/// MySQL has no `CREATE INDEX IF NOT EXISTS`. Check under the migration lock
/// so a retry after DDL committed but before the version was recorded can finish.
fn mysql_has_jobs_post_state_index(conn: &sql::Connection<'_>) -> Result<bool> {
    conn.query_row(
        "SELECT COUNT(*) FROM information_schema.statistics
         WHERE table_schema = DATABASE() AND table_name = 'jobs'
           AND index_name = 'idx_jobs_post_state'",
        [],
        |row| row.get::<_, i64>(0).map(|count| count != 0),
    )
}

/// Add the channel automation flags on MySQL. Each ALTER is guarded so a retry
/// after a committed DDL (but before the version row) finishes the pair.
fn ensure_mysql_channel_automation_columns(conn: &sql::Connection<'_>) -> Result<()> {
    debug_assert_eq!(conn.dialect(), Dialect::MySql);
    for column in ["balance_queue", "auto_cover"] {
        if !column_exists(conn, "channels", column)? {
            conn.execute(
                &format!("ALTER TABLE channels ADD COLUMN {column} BIGINT NOT NULL DEFAULT 0"),
                [],
            )?;
        }
    }
    Ok(())
}

/// Record a backfill marker in `settings`. The marker keeps review decisions
/// seeded from `posts.state` strictly one-time, even when a server migration is
/// replayed after its DDL committed (MySQL cannot roll DDL back).
fn review_backfill_done(conn: &sql::Connection<'_>) -> Result<bool> {
    let key_column = conn.dialect().quote("key");
    let count: i64 = conn.query_row(
        &format!("SELECT COUNT(*) FROM settings WHERE {key_column} = ?1"),
        ["migration.0045_review_decisions_backfill"],
        |row| row.get(0),
    )?;
    Ok(count != 0)
}

/// One-time server equivalent of the SQLite 0045 backfill: turn existing
/// approved/rejected posts into `origin = 'backfill'` decision events.
fn backfill_review_decisions(conn: &sql::Connection<'_>) -> Result<()> {
    let key_column = conn.dialect().quote("key");
    let marker = "migration.0045_review_decisions_backfill";
    if review_backfill_done(conn)? {
        return Ok(());
    }
    conn.execute(
        "INSERT INTO post_review_decisions (post_id, decision, actor, origin, created_at)
         SELECT p.id, p.state, NULL, 'backfill', p.updated_at
         FROM posts p
         WHERE p.state IN ('approved', 'rejected')",
        [],
    )?;
    conn.execute(
        &format!("INSERT OR IGNORE INTO settings ({key_column}, value) VALUES (?1, 'done')"),
        [marker],
    )?;
    Ok(())
}

/// Apply pending PostgreSQL/MySQL migrations, starting from the baseline.
pub fn migrate_server(backend: &mut sql::Backend) -> Result<i64> {
    let migrations = match backend.dialect() {
        Dialect::Postgres => POSTGRES_MIGRATIONS,
        Dialect::MySql => MYSQL_MIGRATIONS,
        Dialect::Sqlite => return Err(crate::error::Error::other("sqlite uses migrate()")),
    };
    server_lock::with_lock(backend, |db| migrate_server_locked(db, migrations))
}

#[cfg(test)]
pub(in crate::db) fn with_server_migration_lock_for_test<T>(
    backend: &mut sql::Backend,
    f: impl FnOnce() -> T,
) -> Result<T> {
    server_lock::with_lock(backend, |_| Ok(f()))
}

fn migrate_server_locked(backend: &mut sql::Backend, migrations: &[&str]) -> Result<i64> {
    let dialect = backend.dialect();
    backend.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (version BIGINT NOT NULL PRIMARY KEY)",
    )?;
    let current = {
        let mut conn = backend.conn();
        server_schema_version(&mut conn)?
    };
    let target = migrations.len() as i64;
    for (index, script) in migrations.iter().enumerate() {
        let version = index as i64 + 1;
        if version <= current {
            continue;
        }
        // MySQL DDL commits implicitly. Keep its scripts safe to retry, then
        // write the backfill and version together. PostgreSQL can include DDL.
        if dialect == Dialect::MySql {
            let installed = match version {
                6 => mysql_has_jobs_post_state_index(&backend.conn())?,
                7 => column_exists(&backend.conn(), "channels", "shuffle_queue")?,
                9 => column_exists(&backend.conn(), "channels", "adaptive_pacing")?,
                14 => {
                    column_exists(&backend.conn(), "channels", "balance_queue")?
                        && column_exists(&backend.conn(), "channels", "auto_cover")?
                }
                _ => false,
            };
            if !installed {
                backend.execute_batch(script)?;
            }
            if version == 3 {
                // `ALTER TABLE ... ADD COLUMN` cannot be repeated, so the jobs
                // column is added here instead of in the retried script.
                source_posts::ensure_jobs_column(&backend.conn())?;
            }
            if version == 4 {
                artist_groups::ensure_mysql_source_index(&backend.conn())?;
            }
            if version == 5 {
                artist_watches::ensure_mysql_watches_column(&backend.conn())?;
            }
            if version == 11 {
                artist_sources::ensure_mysql_author_description(&backend.conn())?;
            }
            if version == 14 {
                ensure_mysql_channel_automation_columns(&backend.conn())?;
            }
        }
        let mut conn = backend.conn();
        super::transaction(&mut conn, |tx| {
            if dialect == Dialect::Postgres {
                tx.execute_batch(script)?;
            }
            if version == 2 {
                artist_tags::backfill(tx)?;
            }
            if version == 3 {
                source_posts::backfill(tx)?;
            }
            if version == 4 {
                tx.execute(&artist_groups::backfill_sql(dialect), [])?;
            }
            if version == 5 {
                artist_watches::backfill(tx)?;
            }
            if version == 8 {
                tx.execute(&artist_groups::backfill_owners_sql(dialect), [])?;
            }
            if version == 10 {
                text_tags::backfill(tx)?;
            }
            if version == 11 {
                artist_sources::backfill(tx)?;
            }
            if version == 15 {
                backfill_review_decisions(tx)?;
            }
            tx.execute(
                "INSERT OR IGNORE INTO schema_migrations (version) VALUES (?1)",
                [version],
            )?;
            Ok(())
        })?;
        tracing::info!(version, dialect = dialect.name(), "applied migration");
    }
    Ok(target.max(current))
}

fn has_table(conn: &Connection, name: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = ?1)",
        [name],
        |row| row.get(0),
    )?)
}

fn has_column(conn: &Connection, table: &str, column: &str) -> Result<bool> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let name: String = row.get(1)?;
        if name == column {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Apply all pending migrations. Each migration runs in its own transaction.
pub fn migrate(conn: &mut Connection) -> Result<i64> {
    let current = schema_version(conn)?;
    let target = MIGRATIONS.len() as i64;
    for (index, sql) in MIGRATIONS.iter().enumerate() {
        let version = index as i64 + 1;
        // Development archives can already contain either feature under a
        // different version. Check the schema before applying these migrations.
        let installed = match version {
            12 => has_table(conn, "reputation_events")?,
            13 => has_table(conn, "post_tag_suggestion_batches")?,
            41 => {
                has_column(conn, "authors", "description")?
                    && has_table(conn, "artist_source_suggestions")?
            }
            42 => has_table(conn, "artist_merge_dismissals")?,
            44 => {
                has_column(conn, "channels", "balance_queue")?
                    && has_column(conn, "channels", "auto_cover")?
            }
            45 => has_table(conn, "post_review_decisions")?,
            46 => has_table(conn, "post_rating_suggestions")?,
            47 => has_table(conn, "media_embeddings")? && has_table(conn, "embedding_failures")?,
            48 => has_table(conn, "admin_principals")? && has_table(conn, "admin_sessions")?,
            49 => has_table(conn, "approval_models")?,
            _ => version <= current,
        };
        if installed && version <= current {
            continue;
        }
        let foreign_keys_off = FOREIGN_KEYS_OFF.contains(&version);
        if foreign_keys_off {
            conn.pragma_update(None, "foreign_keys", false)?;
        }
        let applied = (|| -> Result<()> {
            let tx = conn.transaction()?;
            if !installed {
                tx.execute_batch(sql)?;
                if version == 34 {
                    tx.execute(&artist_groups::backfill_sql(Dialect::Sqlite), [])?;
                }
                if version == 35 {
                    artist_watches::backfill_sqlite(&tx)?;
                }
                if version == 38 {
                    tx.execute(&artist_groups::backfill_owners_sql(Dialect::Sqlite), [])?;
                }
                if version == 40 {
                    text_tags::backfill_sqlite(&tx)?;
                }
                if version == 41 {
                    artist_sources::backfill_sqlite(&tx)?;
                }
            }
            tx.pragma_update(None, "user_version", version.max(current))?;
            tx.commit()?;
            Ok(())
        })();
        if foreign_keys_off {
            conn.pragma_update(None, "foreign_keys", true)?;
        }
        applied?;
        tracing::info!(version, "applied migration");
    }
    Ok(target.max(current))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::db::sql::{OptionalExtension, params};
    use crate::db::tags::{self, AI_GENERATED, TagRules};

    /// Seed the old server schema on a fresh disposable database and apply the
    /// whole upgrade chain once, then check every backfill. Never insert
    /// migration fixtures into an existing schema.
    ///
    /// The live smoke test calls this before opening the database, so the
    /// numbered upgrades run against a populated version-1 database.
    pub(in crate::db) fn check_server_migrations(backend: &mut sql::Backend) -> Result<()> {
        if server_schema_version(&mut backend.conn())? != 0 {
            return Ok(());
        }
        let migrations = match backend.dialect() {
            Dialect::Postgres => POSTGRES_MIGRATIONS,
            Dialect::MySql => MYSQL_MIGRATIONS,
            Dialect::Sqlite => unreachable!("server fixture"),
        };
        backend.execute_batch(migrations[0])?;
        let (ai_ids, source_ids, watch_ids) = {
            let conn = backend.conn();
            conn.execute_batch(
                "CREATE TABLE schema_migrations (version BIGINT NOT NULL PRIMARY KEY)",
            )?;
            conn.execute("INSERT INTO schema_migrations (version) VALUES (1)", [])?;
            conn.execute(
                "INSERT INTO jobs (kind, state, post_id, created_at, updated_at)
                  VALUES ('prune-index-fixture', 'pending', 42, ?1, ?1)",
                ["2026-01-01T00:00:00Z"],
            )?;
            conn.execute(
                "INSERT INTO channels (alias, title, tg_id, created_at)
                 VALUES ('migration-channel', 'Legacy channel', '@migration_channel', '2026-01-01T00:00:00Z')",
                [],
            )?;
            (
                seed_ai_backfill(&conn)?,
                seed_source_backfill(&conn)?,
                seed_watch_backfill(&conn)?,
            )
        };
        if backend.dialect() == Dialect::MySql {
            // Simulate an interruption after the version-2 tables and views
            // committed, before the version row or its backfill was written.
            backend.execute_batch(migrations[1])?;
        }
        // Groups and artist tags did not exist in the baseline. Pause at v7
        // to populate them before applying the profile migration.
        server_lock::with_lock(backend, |db| migrate_server_locked(db, &migrations[..7]))?;
        assert_ai_backfill(&backend.conn(), ai_ids)?;
        assert_source_backfill(&backend.conn(), Some(source_ids), 0)?;
        assert_artist_group_backfill(&backend.conn())?;
        assert_watch_backfill(&backend.conn(), watch_ids)?;
        assert_server_jobs_post_state_index(&backend.conn())?;
        assert_shuffle_default(&backend.conn())?;
        if backend.dialect() == Dialect::MySql {
            // Simulate an interruption after the v3-v7 DDL committed, before
            // their backfills ran or any of their version rows were written.
            backend.execute_batch(
                "DELETE FROM saved_post_sources;
                 DELETE FROM source_posts WHERE metadata_legacy = 1;
                 DELETE FROM authors
                  WHERE source = 'pixiv' AND source_id = 'snapshot-author';
                 UPDATE watched_sources SET author_id = NULL
                  WHERE url IN ('https://www.pixiv.net/users/4242/artworks',
                                'https://gallery.fanbox.cc/posts');
                 DELETE FROM schema_migrations WHERE version >= 3 AND version <= 7;",
            )?;
            let removed: i64 = backend.conn().query_row(
                "SELECT COUNT(*) FROM authors
                  WHERE source = 'pixiv' AND source_id = 'snapshot-author'",
                [],
                |row| row.get(0),
            )?;
            assert_eq!(removed, 0, "the recovery fixture was reset");
            server_lock::with_lock(backend, |db| migrate_server_locked(db, &migrations[..7]))?;
            assert_source_backfill(&backend.conn(), Some(source_ids), 1)?;
            let restored: i64 = backend.conn().query_row(
                "SELECT COUNT(*) FROM authors
                  WHERE source = 'pixiv' AND source_id = 'snapshot-author'",
                [],
                |row| row.get(0),
            )?;
            assert_eq!(restored, 1, "the v4 author backfill reran");
            assert_watch_backfill(&backend.conn(), watch_ids)?;
            assert_server_jobs_post_state_index(&backend.conn())?;
            assert_shuffle_default(&backend.conn())?;
        }
        backend.execute_batch(LEGACY_ARTISTS)?;
        seed_phash_reindex(&backend.conn())?;
        seed_automation_upgrade(&backend.conn())?;
        let head = migrate_server(backend)?;
        assert!(head >= 19, "server schema reached {head}");
        assert_adaptive_default(&backend.conn())?;
        assert_automation_upgrade(&backend.conn())?;
        assert_phash_reindex(&backend.conn())?;
        assert_approval_models_upgrade(&backend.conn())?;
        if backend.dialect() == Dialect::MySql && head == 9 {
            // Replay the profile migration after its tables and views committed,
            // but without the owner rows or the version row.
            backend.execute_batch(
                "DELETE FROM artist_group_owners;
                 DELETE FROM schema_migrations WHERE version >= 8;",
            )?;
            assert_eq!(migrate_server(backend)?, head);
            let owners: Vec<(i64, i64)> = {
                let conn = backend.conn();
                let mut stmt = conn.prepare(
                    "SELECT group_id, author_id FROM artist_group_owners
                      WHERE group_id IN (710, 711) ORDER BY group_id",
                )?;
                let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
                rows.collect::<Result<Vec<_>>>()?
            };
            assert_eq!(owners, [(710, 702), (711, 704)]);

            // Replay every upgrade with all of its DDL already present and no
            // version rows recorded.
            backend
                .conn()
                .execute("DELETE FROM schema_migrations WHERE version >= 2", [])?;
            assert_eq!(migrate_server(backend)?, head);
            assert_eq!(server_schema_version(&mut backend.conn())?, head);
            assert_server_jobs_post_state_index(&backend.conn())?;
            assert_shuffle_default(&backend.conn())?;
            assert_adaptive_default(&backend.conn())?;
            let restored: i64 = backend.conn().query_row(
                "SELECT COUNT(*) FROM authors
                  WHERE source = 'pixiv' AND source_id = 'snapshot-author'",
                [],
                |row| row.get(0),
            )?;
            assert_eq!(restored, 1, "a full replay must not duplicate backfills");
        }
        assert_profile_upgrade(&backend.conn())
    }

    const LEGACY_ARTISTS: &str = "
        INSERT INTO authors (id, source, source_id, created_at) VALUES
            (701, 'pixiv', 'old-import', '2026-01-01'),
            (702, 'manual', 'first-manual', '2026-01-01'),
            (703, 'manual', 'second-manual', '2026-01-01'),
            (704, 'pixiv', 'another-import', '2026-01-01'),
            (705, 'fanbox', 'old-account', '2026-01-01'),
            (706, 'telegram', 'unknown', '2026-01-01');
        INSERT INTO artist_groups (id) VALUES (710), (711);
        INSERT INTO artist_group_members (group_id, author_id)
            VALUES (710, 703), (710, 701), (710, 702), (711, 705), (711, 704);
        INSERT INTO tags (id, name) VALUES (720, 'vintage'), (721, 'pastel');
        INSERT INTO artist_tags (author_id, tag_id) VALUES (701, 720), (704, 720), (705, 721);
        INSERT INTO posts (id, source, source_id, author_id, imported_at, updated_at)
            VALUES (730, 'pixiv', 'old-work', 704, '2026-01-01', '2026-01-01');
        INSERT INTO watched_sources (id, name, url, initial_batch, author_id)
            VALUES (740, 'Old watch', 'https://example.com/old-feed', 3, 701);";

    fn assert_profile_upgrade(conn: &sql::Connection<'_>) -> Result<()> {
        let identities = conn
            .prepare(
                "SELECT artist_id FROM artist_identities
                 WHERE author_id BETWEEN 701 AND 706 ORDER BY author_id",
            )?
            .query_map([], |row| row.get::<_, i64>(0))?
            .collect::<Result<Vec<_>>>()?;
        assert_eq!(identities, [702, 702, 702, 704, 704, 706]);
        assert_eq!(tags::for_artist(conn, 702)?, ["vintage"]);
        assert_eq!(tags::for_post(conn, 730)?, ["vintage", "pastel"]);

        conn.execute_batch(
            "INSERT INTO artist_profiles (author_id, description, main_account_id, main_watch_id)
                 VALUES (702, 'old group', 701, 740);
             DELETE FROM watched_sources WHERE id = 740;
             DELETE FROM authors WHERE id = 701;
             DELETE FROM artist_groups WHERE id IN (710, 711);",
        )?;
        let profile: String = conn.query_row(
            "SELECT description FROM artist_profiles WHERE author_id = 702 AND name IS NULL
             AND main_account_id IS NULL AND main_watch_id IS NULL",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(profile, "old group");
        assert!(tags::for_artist(conn, 702)?.is_empty());
        assert_eq!(tags::for_post(conn, 730)?, ["vintage"]);
        assert_eq!(tags::for_artist(conn, 705)?, ["pastel"]);
        conn.execute("DELETE FROM authors WHERE id = 702", [])?;
        let remaining: i64 = conn.query_row(
            "SELECT (SELECT COUNT(*) FROM artist_group_owners) + (SELECT COUNT(*) FROM artist_profiles)",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(remaining, 0, "group and profile ownership cascade");
        Ok(())
    }

    #[test]
    fn existing_groups_gain_stable_owners_without_rewriting_artist_tags() -> Result<()> {
        let mut conn = Connection::open_in_memory()?;
        for script in &MIGRATIONS[..37] {
            conn.execute_batch(script)?;
        }
        conn.pragma_update(None, "user_version", 37)?;
        conn.execute_batch(LEGACY_ARTISTS)?;
        assert!(migrate(&mut conn)? >= 38);
        crate::db::with_conn(&mut conn, |conn| assert_profile_upgrade(conn))
    }

    fn assert_shuffle_default(conn: &sql::Connection<'_>) -> Result<()> {
        let value: i64 = conn.query_row(
            "SELECT shuffle_queue FROM channels WHERE tg_id = '@migration_channel'",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(value, 0, "existing channels keep their current order");
        Ok(())
    }

    fn assert_adaptive_default(conn: &sql::Connection<'_>) -> Result<()> {
        let value: i64 = conn.query_row(
            "SELECT adaptive_pacing FROM channels WHERE tg_id = '@migration_channel'",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(value, 0, "existing channels start with a fixed pace");
        Ok(())
    }

    fn seed_automation_upgrade(conn: &sql::Connection<'_>) -> Result<()> {
        conn.execute_batch(
            "INSERT INTO posts (id, source, source_id, state, imported_at, updated_at) VALUES
                 (901, 'local', 'automation-new', 'new',
                  '2026-01-01T00:00:00Z', '2026-01-01T00:01:00Z'),
                 (902, 'local', 'automation-approved', 'approved',
                  '2026-01-01T00:00:00Z', '2026-01-01T00:02:00Z'),
                 (903, 'local', 'automation-rejected', 'rejected',
                  '2026-01-01T00:00:00Z', '2026-01-01T00:03:00Z'),
                 (904, 'local', 'automation-archived', 'archived',
                  '2026-01-01T00:00:00Z', '2026-01-01T00:04:00Z');
             INSERT INTO blobs (hash, ext, bytes, created_at)
                 VALUES ('automation-embed-blob', 'png', 4, '2026-01-01T00:00:00Z');",
        )?;
        Ok(())
    }

    fn assert_automation_upgrade(conn: &sql::Connection<'_>) -> Result<()> {
        let (balance, cover): (i64, i64) = conn.query_row(
            "SELECT balance_queue, auto_cover FROM channels WHERE tg_id = '@migration_channel'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        assert_eq!(
            (balance, cover),
            (0, 0),
            "existing channels keep both automation switches off"
        );
        let decisions: Vec<(i64, String, Option<String>, String, String)> = conn
            .prepare(
                "SELECT post_id, decision, actor, origin, created_at
                 FROM post_review_decisions
                 WHERE post_id BETWEEN 901 AND 904 ORDER BY post_id",
            )?
            .query_map([], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            })?
            .collect::<Result<Vec<_>>>()?;
        assert_eq!(
            decisions,
            [
                (
                    902,
                    "approved".to_string(),
                    None,
                    "backfill".to_string(),
                    "2026-01-01T00:02:00Z".to_string(),
                ),
                (
                    903,
                    "rejected".to_string(),
                    None,
                    "backfill".to_string(),
                    "2026-01-01T00:03:00Z".to_string(),
                ),
            ],
            "only approved/rejected posts are backfilled"
        );

        conn.execute(
            "INSERT INTO post_rating_suggestions
                 (post_id, fingerprint, label, score, scores, model, created_at)
             VALUES (902, 'fp', 'sfw', 0.5, '{\"sfw\":0.5}', 'model-v1',
                     '2026-01-02T00:00:00Z')",
            [],
        )?;
        let images: String = conn.query_row(
            "SELECT images FROM post_rating_suggestions WHERE post_id = 902",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(images, "[]");

        conn.execute(
            "INSERT INTO media_embeddings (blob_hash, model, dimensions, vector, created_at)
             VALUES ('automation-embed-blob', 'model-v1', 2, ?1, '2026-01-02T00:00:00Z')",
            params![vec![0u8, 0, 128, 63, 0, 0, 0, 64]],
        )?;
        let vector: Vec<u8> = conn.query_row(
            "SELECT vector FROM media_embeddings
             WHERE blob_hash = 'automation-embed-blob' AND model = 'model-v1'",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(vector.len(), 8, "embedding vector round-trips as a blob");
        conn.execute(
            "INSERT INTO embedding_failures (blob_hash, model, last_error)
             VALUES ('automation-embed-blob', 'model-v1', 'sidecar unavailable')",
            [],
        )?;
        let attempts: i64 = conn.query_row(
            "SELECT attempts FROM embedding_failures
             WHERE blob_hash = 'automation-embed-blob' AND model = 'model-v1'",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(attempts, 0);

        conn.execute(
            "INSERT INTO admin_principals (label, token_hash, permissions, created_at)
             VALUES ('Migration admin', 'automation-token-hash', 'view,curate',
                     '2026-01-02T00:00:00Z')",
            [],
        )?;
        let principal_id: i64 = conn.query_row(
            "SELECT id FROM admin_principals WHERE token_hash = 'automation-token-hash'",
            [],
            |row| row.get(0),
        )?;
        let (disabled, last_used): (Option<String>, Option<String>) = conn.query_row(
            "SELECT disabled_at, last_used_at FROM admin_principals WHERE id = ?1",
            [principal_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        assert_eq!((disabled, last_used), (None, None));
        conn.execute(
            "INSERT INTO admin_sessions (session_hash, principal_id, csrf, created_at, expires_at)
             VALUES ('automation-session', ?1, 'automation-csrf',
                     '2026-01-02T00:00:00Z', '2026-02-01T00:00:00Z')",
            [principal_id],
        )?;

        conn.execute(
            "INSERT INTO posts (id, source, source_id, state, imported_at, updated_at)
             VALUES (905, 'local', 'automation-cascade', 'approved',
                     '2026-01-02T00:00:00Z', '2026-01-02T00:00:00Z')",
            [],
        )?;
        conn.execute(
            "INSERT INTO post_review_decisions (post_id, decision, actor, origin, created_at)
             VALUES (905, 'approved', NULL, 'backfill', '2026-01-02T00:00:00Z')",
            [],
        )?;
        conn.execute(
            "INSERT INTO post_rating_suggestions (post_id, label, images, created_at)
             VALUES (905, 'sfw', '[]', '2026-01-02T00:00:00Z')",
            [],
        )?;
        conn.execute("DELETE FROM posts WHERE id = 905", [])?;
        let leftovers: i64 = conn.query_row(
            "SELECT (SELECT COUNT(*) FROM post_review_decisions WHERE post_id = 905)
                  + (SELECT COUNT(*) FROM post_rating_suggestions WHERE post_id = 905)",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(leftovers, 0, "post-owned automation rows cascade");
        conn.execute("DELETE FROM blobs WHERE hash = 'automation-embed-blob'", [])?;
        let embeddings: i64 = conn.query_row(
            "SELECT COUNT(*) FROM media_embeddings
             WHERE blob_hash = 'automation-embed-blob'",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(embeddings, 0, "embeddings cascade with their blob");
        conn.execute("DELETE FROM admin_principals WHERE id = ?1", [principal_id])?;
        let sessions: i64 = conn.query_row(
            "SELECT COUNT(*) FROM admin_sessions WHERE principal_id = ?1",
            [principal_id],
            |row| row.get(0),
        )?;
        assert_eq!(sessions, 0, "admin sessions cascade with their principal");
        Ok(())
    }

    /// Exercise the server approval-model table with portable SQL on the live
    /// backend: required columns, defaults, NULL metrics and id allocation.
    fn assert_approval_models_upgrade(conn: &sql::Connection<'_>) -> Result<()> {
        let id = conn.insert_returning_id(
            "INSERT INTO approval_models
                 (version, active, status, decision, fallback_reason, trained_at,
                  feature_version, fingerprint, weights)
             VALUES ('lr-v1-migration-test', 1, 'promoted', 'promoted', NULL,
                     '2026-01-01T00:00:00Z', 'v1', 'migration-fingerprint', '[]')
             RETURNING id",
            [],
        )?;
        let (active, status, decision, weights): (i64, String, String, String) = conn.query_row(
            "SELECT active, status, decision, weights FROM approval_models WHERE id = ?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?;
        assert_eq!(active, 1);
        assert_eq!(status, "promoted");
        assert_eq!(decision, "promoted");
        assert_eq!(weights, "[]");
        let (labeled_approved, labeled_rejected, validation_rejected, model_log_loss): (
            i64,
            i64,
            i64,
            Option<f64>,
        ) = conn.query_row(
            "SELECT labeled_approved, labeled_rejected, validation_rejected, model_log_loss
             FROM approval_models WHERE id = ?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?;
        assert_eq!(
            (labeled_approved, labeled_rejected, validation_rejected),
            (0, 0, 0)
        );
        assert_eq!(model_log_loss, None);
        conn.execute("DELETE FROM approval_models WHERE id = ?1", [id])?;
        Ok(())
    }

    fn seed_phash_reindex(conn: &sql::Connection<'_>) -> Result<()> {
        conn.execute_batch(
            "INSERT INTO posts (id, source, source_id, imported_at, updated_at) VALUES
                 (801, 'pixiv', 'phash-reset-1', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
                 (802, 'danbooru', 'phash-reset-2', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
                 (803, 'twitter', 'phash-reset-3', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
             INSERT INTO blobs (hash, ext, bytes, created_at) VALUES
                 ('phash-reset-same', 'png', 10, '2026-01-01T00:00:00Z'),
                 ('phash-reset-near', 'jpg', 10, '2026-01-01T00:00:00Z');
             INSERT INTO media (id, post_id, ordinal, blob_hash, duplicate_indexed) VALUES
                 (811, 801, 0, 'phash-reset-same', 1),
                 (812, 802, 0, 'phash-reset-same', 1),
                 (813, 803, 0, 'phash-reset-near', 1);
             INSERT INTO image_fingerprints (blob_hash, hash, aspect) VALUES
                 ('phash-reset-same', 7, 1.25), ('phash-reset-near', 9, 1.25);
             INSERT INTO duplicate_matches
                 (left_media_id, right_media_id, left_post_id, right_post_id, distance)
                 VALUES (811, 813, 801, 803, 2), (812, 813, 802, 803, 3);
             INSERT INTO duplicate_dismissals (left_post_id, right_post_id) VALUES (801, 803);
             INSERT INTO duplicate_fingerprint_failures (blob_hash, attempts, retry_at)
                 VALUES ('phash-reset-near', 2, 9999999999);",
        )?;
        Ok(())
    }

    fn assert_phash_reindex(conn: &sql::Connection<'_>) -> Result<()> {
        for table in [
            "image_fingerprints",
            "duplicate_matches",
            "duplicate_fingerprint_failures",
        ] {
            let count: i64 =
                conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })?;
            assert_eq!(count, 0, "{table} must be cleared");
        }
        let pending: i64 = conn.query_row(
            "SELECT COUNT(*) FROM media
             WHERE id IN (811, 812, 813) AND duplicate_indexed = 0",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(pending, 3, "all seeded stills are queued again");
        let dismissed: i64 = conn.query_row(
            "SELECT COUNT(*) FROM duplicate_dismissals WHERE left_post_id = 801 AND right_post_id = 803",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(dismissed, 1, "dismissals survive the reset");
        let posts: i64 = conn.query_row(
            "SELECT COUNT(*) FROM posts WHERE id IN (801, 802, 803)",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(posts, 3);
        Ok(())
    }

    fn assert_server_jobs_post_state_index(conn: &sql::Connection<'_>) -> Result<()> {
        let columns = match conn.dialect() {
            Dialect::Postgres => {
                let columns: (String, String) = conn.query_row(
                    "SELECT pg_get_indexdef(indexrelid, 1, true), pg_get_indexdef(indexrelid, 2, true)
                     FROM pg_index WHERE indrelid = to_regclass('jobs')
                       AND indexrelid = to_regclass('idx_jobs_post_state') AND indnatts = 2",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )?;
                vec![columns.0, columns.1]
            }
            Dialect::MySql => conn
                .prepare(
                    "SELECT column_name FROM information_schema.statistics
                     WHERE table_schema = DATABASE() AND table_name = 'jobs'
                       AND index_name = 'idx_jobs_post_state' ORDER BY seq_in_index",
                )?
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>>>()?,
            Dialect::Sqlite => unreachable!("server fixture"),
        };
        assert_eq!(columns, ["post_id", "state"]);
        let jobs: i64 = conn.query_row(
            "SELECT COUNT(*) FROM jobs WHERE post_id = 42 AND state IN ('pending', 'running')
               AND kind = 'prune-index-fixture'",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(jobs, 1, "the migration preserved existing jobs");
        Ok(())
    }

    /// Seed watches whose canonical feed URLs name zero or one native account,
    /// plus the two accounts the version-5 backfill must find.
    fn seed_watch_backfill(conn: &sql::Connection<'_>) -> Result<(i64, i64)> {
        let stamp = "2026-01-01T00:00:00Z";
        let pixiv = conn.insert_returning_id(
            "INSERT INTO authors (source, source_id, name, created_at)
             VALUES ('pixiv', '4242', 'Watched Pixiv', ?1) RETURNING id",
            [stamp],
        )?;
        let fanbox = conn.insert_returning_id(
            "INSERT INTO authors (source, source_id, name, created_at)
             VALUES ('fanbox', 'gallery', 'Watched FANBOX', ?1) RETURNING id",
            [stamp],
        )?;
        for (name, url) in [
            ("Pixiv feed", "https://www.pixiv.net/users/4242/artworks"),
            ("FANBOX feed", "https://gallery.fanbox.cc/posts"),
            ("X feed", "https://x.com/artist/media"),
            (
                "Unknown Pixiv feed",
                "https://www.pixiv.net/users/999/artworks",
            ),
        ] {
            conn.execute(
                "INSERT INTO watched_sources (name, url, initial_batch) VALUES (?1, ?2, 10)",
                params![name, url],
            )?;
        }
        Ok((pixiv, fanbox))
    }

    fn assert_watch_backfill(conn: &sql::Connection<'_>, expected: (i64, i64)) -> Result<()> {
        let (pixiv, fanbox) = expected;
        let assigned: [i64; 2] = conn.query_row(
            "SELECT (SELECT author_id FROM watched_sources WHERE url LIKE '%pixiv.net/users/4242%'),
                    (SELECT author_id FROM watched_sources WHERE url LIKE '%fanbox.cc%')",
            [],
            |row| Ok([row.get(0)?, row.get(1)?]),
        )?;
        assert_eq!(
            assigned,
            [pixiv, fanbox],
            "native feeds found their account"
        );
        let unassigned: i64 = conn.query_row(
            "SELECT COUNT(*) FROM watched_sources WHERE author_id IS NULL",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(
            unassigned, 2,
            "ambiguous and unmatched feeds stay unassigned"
        );
        Ok(())
    }

    /// The seeded posts only produce `owns_media = 0` compatibility sources.
    /// Add one independent snapshot whose author never had a saved post, then
    /// rerun the version-4 backfill: it must register exactly that author.
    /// Running it a second time also proves the upsert is idempotent.
    fn assert_artist_group_backfill(conn: &sql::Connection<'_>) -> Result<()> {
        conn.execute(
            "INSERT INTO source_posts (source, source_id, rating, tags_json, author_source_id,
                 author_name, imported_at, updated_at, owns_media)
             VALUES ('pixiv', 'independent-snapshot', 'sfw', '[]', 'snapshot-author',
                 'Snapshot Artist', '2026-01-02T00:00:00Z', '2026-01-02T00:00:00Z', 1)",
            [],
        )?;
        let dialect = conn.dialect();
        conn.execute(&artist_groups::backfill_sql(dialect), [])?;
        let author = conn
            .query_row(
                "SELECT name FROM authors
                  WHERE source = 'pixiv' AND source_id = 'snapshot-author'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        let name = author
            .ok_or_else(|| crate::error::Error::other("snapshot author was not backfilled"))?;
        assert_eq!(name, "Snapshot Artist");
        conn.execute(&artist_groups::backfill_sql(dialect), [])?;
        let after: i64 = conn.query_row(
            "SELECT COUNT(*) FROM authors
              WHERE source = 'pixiv' AND source_id = 'snapshot-author'",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(after, 1, "the backfill must not duplicate an author");
        Ok(())
    }

    fn seed_source_backfill(conn: &sql::Connection<'_>) -> Result<[i64; 2]> {
        let stamp = "2026-01-01T00:00:00Z";
        let author = conn.insert_returning_id(
            "INSERT INTO authors (source, source_id, name, handle, created_at)
             VALUES ('pixiv', 'source-upgrade', 'Artist', 'artist', ?1) RETURNING id",
            [stamp],
        )?;
        let curated = conn.insert_returning_id(
            "INSERT INTO posts (source, source_id, author_id, title, title_edited, description,
                                description_edited, rating, raw_json, imported_at, updated_at)
             VALUES ('pixiv', 'source-upgrade-1', ?1, 'Curator title', 1, 'Raw description', 0,
                     'nsfw', '{\"aiType\":1}', ?2, ?2) RETURNING id",
            params![author, stamp],
        )?;
        let verbatim = conn.insert_returning_id(
            "INSERT INTO posts (source, source_id, author_id, title, title_edited, description,
                                description_edited, rating, imported_at, updated_at)
             VALUES ('pixiv', 'source-upgrade-2', ?1, 'Verbatim title', 0, 'Edited description', 1,
                     'sfw', ?2, ?2) RETURNING id",
            params![author, stamp],
        )?;
        let tag =
            conn.insert_returning_id("INSERT INTO tags (name) VALUES ('solo') RETURNING id", [])?;
        conn.execute(
            "INSERT INTO post_tags (post_id, tag_id, origin) VALUES (?1, ?2, 'source')",
            [curated, tag],
        )?;
        Ok([curated, verbatim])
    }

    fn assert_source_backfill(
        conn: &sql::Connection<'_>,
        seeded: Option<[i64; 2]>,
        standalone: i64,
    ) -> Result<()> {
        assert!(column_exists(conn, "jobs", "source_post_id")?);
        let (posts, sources, links): (i64, i64, i64) = conn.query_row(
            "SELECT (SELECT COUNT(*) FROM posts), (SELECT COUNT(*) FROM source_posts),
                    (SELECT COUNT(*) FROM saved_post_sources)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        assert_eq!(
            posts + standalone,
            sources,
            "each saved post has one source"
        );
        assert_eq!(posts, links, "each saved post is linked to its source");
        let legacy: i64 = conn.query_row(
            "SELECT COUNT(*) FROM source_posts WHERE metadata_legacy <> 1 OR owns_media <> 0",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(
            legacy, standalone,
            "only independent snapshots are not compatibility copies"
        );
        let mut stmt = conn.prepare("SELECT id, tags_json FROM source_posts ORDER BY id")?;
        for row in stmt.query_map([], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })? {
            let (_, tags) = row?;
            serde_json::from_str::<Vec<String>>(&tags)?;
        }
        let Some([curated, verbatim]) = seeded else {
            return Ok(());
        };
        let source_of = |post_id: i64| -> Result<i64> {
            conn.query_row(
                "SELECT source_post_id FROM saved_post_sources WHERE post_id = ?1",
                [post_id],
                |row| row.get(0),
            )
        };
        let curated_source = source_of(curated)?;
        let (title, description, legacy, owns, tags): (
            Option<String>,
            Option<String>,
            bool,
            bool,
            String,
        ) = conn.query_row(
            "SELECT title, description, metadata_legacy, owns_media, tags_json
             FROM source_posts WHERE id = ?1",
            [curated_source],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )?;
        assert_eq!(title, None, "a curated title is not claimed as source text");
        assert_eq!(description.as_deref(), Some("Raw description"));
        assert!(legacy && !owns);
        assert_eq!(serde_json::from_str::<Vec<String>>(&tags)?, ["solo"]);
        let verbatim_source = source_of(verbatim)?;
        let (title, description): (Option<String>, Option<String>) = conn.query_row(
            "SELECT title, description FROM source_posts WHERE id = ?1",
            [verbatim_source],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        assert_eq!(title.as_deref(), Some("Verbatim title"));
        assert_eq!(description, None, "an edited description is not copied");
        Ok(())
    }

    #[test]
    fn migrates_to_head_and_is_idempotent() {
        let mut conn = Connection::open_in_memory().unwrap();
        assert_eq!(schema_version(&conn).unwrap(), 0);
        let head = migrate(&mut conn).unwrap();
        assert_eq!(head, MIGRATIONS.len() as i64);
        assert_eq!(schema_version(&conn).unwrap(), head);
        // running again must not fail
        migrate(&mut conn).unwrap();
        let tables: Vec<String> = conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap();
        for expected in [
            "admin_principals",
            "admin_sessions",
            "artist_group_lock",
            "artist_group_members",
            "artist_group_owners",
            "artist_groups",
            "artist_profiles",
            "artist_tags",
            "authors",
            "blobs",
            "channels",
            "duplicate_dismissals",
            "duplicate_fingerprint_failures",
            "duplicate_matches",
            "embedding_failures",
            "image_fingerprints",
            "jobs",
            "media",
            "media_compressions",
            "media_embeddings",
            "media_gallery_order",
            "media_hidden_sources",
            "media_merge_members",
            "media_merge_sources",
            "media_merges",
            "mirror_files",
            "tag_character_names",
            "post_tag_removals",
            "post_tag_suggestion_batches",
            "post_tag_suggestion_images",
            "post_tag_suggestions",
            "post_tags",
            "post_rating_suggestions",
            "post_review_decisions",
            "posts",
            "queue",
            "recurring_media",
            "reputation_events",
            "reputation_keys",
            "reputation_posts",
            "reputation_publications",
            "reputation_subjects",
            "reputation_suggestions",
            "saved_post_sources",
            "sends",
            "settings",
            "source_media",
            "source_posts",
            "tag_aliases",
            "tag_franchise_associations",
            "tag_rules",
            "tags",
            "watched_items",
            "watched_pixiv_seen",
            "watched_sources",
        ] {
            assert!(
                tables.iter().any(|t| t == expected),
                "missing table {expected}"
            );
        }

        // 0005 added the per-media flag; a fresh database must have it
        let media_columns: Vec<String> = conn
            .prepare("SELECT name FROM pragma_table_info('media')")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap();
        assert!(
            media_columns.iter().any(|column| column == "sensitive")
                && media_columns.iter().any(|column| column == "meta_json"),
            "media.sensitive / media.meta_json are missing: {media_columns:?}"
        );
        let edit_columns: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('posts')
                 WHERE name IN ('title_edited', 'description_edited', 'caption_url')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(edit_columns, 3);
        // 0027 added the post-local keep window used by storage restore
        let posts_columns: Vec<String> = conn
            .prepare("SELECT name FROM pragma_table_info('posts')")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap();
        assert!(
            posts_columns
                .iter()
                .any(|column| column == "keep_local_until"),
            "posts.keep_local_until is missing: {posts_columns:?}"
        );
        let delivery_columns: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('sends')
                 WHERE name IN ('delivery_target', 'delivery_chat_id', 'delivery_username')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(delivery_columns, 3);
        let poster_column: (String, i64) = conn
            .query_row(
                "SELECT type, \"notnull\" FROM pragma_table_info('media_compressions')
                 WHERE name = 'poster_hash'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(poster_column, ("TEXT".into(), 0));
        assert_eq!(
            sqlite_jobs_post_state_index_columns(&conn),
            ["post_id", "state"]
        );
        let automation_columns: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('channels')
                 WHERE name IN ('balance_queue', 'auto_cover')
                   AND type = 'INTEGER' AND \"notnull\" = 1 AND dflt_value = '0'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            automation_columns, 2,
            "channels carry both automation flags with safe defaults"
        );
    }

    fn sqlite_jobs_post_state_index_columns(conn: &Connection) -> Vec<String> {
        conn.prepare("SELECT name FROM pragma_index_info('idx_jobs_post_state') ORDER BY seqno")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    #[test]
    fn jobs_post_state_index_is_added_to_existing_archives() {
        let mut conn = Connection::open_in_memory().unwrap();
        for script in &MIGRATIONS[..35] {
            conn.execute_batch(script).unwrap();
        }
        conn.pragma_update(None, "user_version", 35).unwrap();
        assert!(sqlite_jobs_post_state_index_columns(&conn).is_empty());
        conn.execute(
            "INSERT INTO jobs (kind, state, post_id, created_at, updated_at)
             VALUES ('import', 'pending', 42, '2026-01-01', '2026-01-01')",
            [],
        )
        .unwrap();

        assert!(migrate(&mut conn).unwrap() >= 36);
        assert_eq!(
            sqlite_jobs_post_state_index_columns(&conn),
            ["post_id", "state"]
        );
        let active: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM jobs WHERE post_id = 42 AND state IN ('pending', 'running')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(active, 1, "the migration preserved the existing job");
    }

    #[test]
    fn old_channels_keep_their_order_on_upgrade() {
        let mut conn = Connection::open_in_memory().unwrap();
        for script in &MIGRATIONS[..36] {
            conn.execute_batch(script).unwrap();
        }
        conn.pragma_update(None, "user_version", 36).unwrap();
        conn.execute(
            "INSERT INTO channels (alias, title, tg_id, created_at)
             VALUES ('migration-channel', 'Legacy channel', '@migration_channel', '2026-01-01T00:00:00Z')",
            [],
        )
        .unwrap();
        assert!(migrate(&mut conn).unwrap() >= 37);
        crate::db::with_conn(&mut conn, |conn| assert_shuffle_default(conn)).unwrap();
    }

    #[test]
    fn old_channels_keep_a_fixed_pace_on_upgrade() {
        let mut conn = Connection::open_in_memory().unwrap();
        for script in &MIGRATIONS[..38] {
            conn.execute_batch(script).unwrap();
        }
        conn.pragma_update(None, "user_version", 38).unwrap();
        conn.execute(
            "INSERT INTO channels (alias, title, tg_id, created_at)
             VALUES ('migration-channel', 'Legacy channel', '@migration_channel', '2026-01-01T00:00:00Z')",
            [],
        )
        .unwrap();
        assert_eq!(migrate(&mut conn).unwrap(), MIGRATIONS.len() as i64);
        crate::db::with_conn(&mut conn, |conn| assert_adaptive_default(conn)).unwrap();
    }

    #[test]
    fn job_timing_migration_does_not_invent_durations_for_existing_jobs() {
        let mut conn = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..28] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 28).unwrap();
        let id = crate::db::with_conn(&mut conn, |conn| {
            super::super::jobs::create(conn, "import", "example", 0)
        })
        .unwrap();
        conn.execute("UPDATE jobs SET state = 'done' WHERE id = ?1", [id])
            .unwrap();

        migrate(&mut conn).unwrap();

        let job = crate::db::with_conn(&mut conn, |conn| super::super::jobs::get(conn, id))
            .unwrap()
            .unwrap();
        assert_eq!(job.state, "done");
        assert_eq!(job.payload.as_deref(), Some("example"));
        assert_eq!(job.started_at, None);
        assert_eq!(job.finished_at, None);
        assert_eq!(job.source_post_id, None);
    }

    #[test]
    fn source_backfill_keeps_existing_post_queue_and_send_ids() {
        let mut conn = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..32] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 32).unwrap();
        conn.execute_batch(
            "INSERT INTO posts (id, source, source_id, title, title_edited, description, state,
                imported_at, updated_at)
                VALUES (42,'local','legacy','Curator title',1,'Original description','approved',
                  '2025-01-01T00:00:00Z','2025-01-02T00:00:00Z');
             INSERT INTO channels (id, title, tg_id, created_at) VALUES (1,'Artwork','@art','2025-01-01');
             INSERT INTO queue (id, post_id, channel_id, state, added_at) VALUES (18,42,1,'unknown','2025-01-01');
             INSERT INTO sends (id, post_id, queue_id, channel_id, sent_at, ok, tg_message_ids)
                VALUES (32,42,18,1,'2025-01-02',0,'10');
             INSERT INTO jobs (id, kind, state, post_id, created_at, updated_at, started_at, finished_at)
                VALUES (17,'import','done',42,'2025-01-01T00:00:00Z','2025-01-01T00:00:12Z',
                        '2025-01-01T00:00:02Z','2025-01-01T00:00:12Z');",
        ).unwrap();

        migrate(&mut conn).unwrap();

        let (source, title, description, legacy): (i64, Option<String>, String, bool) = conn
            .query_row(
                "SELECT s.id, s.title, s.description, s.metadata_legacy FROM source_posts s
             JOIN saved_post_sources j ON j.source_post_id = s.id WHERE j.post_id = 42",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
        assert!(source > 0 && legacy);
        assert_eq!(title, None);
        assert_eq!(description, "Original description");
        let saved: (String, String, String) = conn.query_row(
            "SELECT p.title, q.state, s.tg_message_ids FROM posts p JOIN queue q ON q.post_id = p.id
             JOIN sends s ON s.queue_id = q.id WHERE p.id = 42 AND q.id = 18 AND s.id = 32", [],
             |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        ).unwrap();
        assert_eq!(
            saved,
            ("Curator title".into(), "unknown".into(), "10".into())
        );
        let job = crate::db::with_conn(&mut conn, |conn| super::super::jobs::get(conn, 17))
            .unwrap()
            .unwrap();
        assert_eq!(job.post_id, Some(42));
        assert_eq!(job.source_post_id, None);
        assert_eq!(
            (job.finished_at.unwrap() - job.started_at.unwrap()).num_seconds(),
            10
        );
    }

    #[test]
    fn delivery_link_migration_keeps_the_original_destination_for_matching_sends() {
        let mut conn = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..21] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 21).unwrap();
        conn.execute_batch(
            "INSERT INTO posts (id, source, source_id, imported_at, updated_at)
                 VALUES (1, 'local', 'delivered', '2026-01-01', '2026-01-01');
             INSERT INTO channels (id, alias, title, tg_id, created_at)
                 VALUES (1, 'artwork', 'Artwork', '@new_channel', '2026-01-01');
             INSERT INTO queue (id, post_id, channel_id, state, added_at, sent_at, tg_message_ids,
                                delivery_target)
                 VALUES (1, 1, 1, 'sent', '2026-01-01', '2026-01-03', '22,23', '@old_channel');
             INSERT INTO sends (channel_id, queue_id, post_id, sent_at, ok, tg_message_ids)
                 VALUES (1, 1, 1, '2026-01-02', 1, '22,23'),
                        (1, 1, 1, '2026-01-03', 1, '22,23');",
        )
        .unwrap();

        migrate(&mut conn).unwrap();
        crate::db::with_conn(&mut conn, |conn| super::super::queue::requeue(conn, 1)).unwrap();
        let links = crate::db::with_conn(&mut conn, |conn| {
            super::super::queue::delivery_links(conn, 1)
        })
        .unwrap();
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].url, "https://t.me/old_channel/22");
        assert_eq!(
            conn.query_row(
                "SELECT delivery_target FROM sends WHERE id = 1",
                [],
                |row| row.get::<_, Option<String>>(0)
            )
            .unwrap(),
            None
        );
    }

    #[test]
    fn duplicate_recovery_requeues_legacy_null_fingerprints() {
        let mut conn = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..20] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 20).unwrap();
        conn.execute_batch(
            "INSERT INTO posts (id, source, source_id, imported_at, updated_at)
                 VALUES (1, 'local', 'first', '', ''), (2, 'local', 'second', '', '');
             INSERT INTO blobs (hash, ext, bytes, created_at)
                 VALUES ('unreadable', 'png', 10, ''), ('readable', 'png', 10, '');
             INSERT INTO media (id, post_id, ordinal, blob_hash, duplicate_indexed)
                 VALUES (1, 1, 0, 'unreadable', 1), (2, 1, 1, 'readable', 1),
                        (3, 2, 0, 'readable', 1);
             INSERT INTO image_fingerprints (blob_hash, hash, aspect)
                 VALUES ('unreadable', NULL, NULL), ('readable', 42, 1.0);
             INSERT INTO duplicate_matches VALUES (2, 3, 1, 2, 0);
             INSERT INTO duplicate_dismissals VALUES (1, 2);",
        )
        .unwrap();

        // Exercise the v21 recovery step itself; later schema upgrades discard
        // these dHash fingerprints again when the pHash index is introduced.
        conn.execute_batch(MIGRATIONS[20]).unwrap();
        conn.pragma_update(None, "user_version", 21).unwrap();

        let pending =
            crate::db::with_conn(&mut conn, |conn| crate::db::duplicates::pending(conn, 10))
                .unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].blob_hash, "unreadable");
        assert!(!pending[0].fingerprinted);
        assert_eq!(
            conn.query_row("SELECT hash FROM image_fingerprints", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            42
        );
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM duplicate_matches", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM duplicate_dismissals", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap(),
            1
        );
    }

    #[test]
    fn upgrades_existing_contiguous_merges_to_explicit_membership() {
        let mut conn = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..18] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 18).unwrap();
        conn.execute_batch(
            "INSERT INTO posts (id, source, source_id, imported_at, updated_at)
             VALUES (1, 'local', 'sample', '2026-01-01', '2026-01-01');
             INSERT INTO blobs (hash, ext, bytes, created_at)
             VALUES ('source', 'png', 1, '2026-01-01'), ('merged', 'png', 1, '2026-01-01');
             INSERT INTO media_merge_sources (post_id, ordinal, blob_hash, is_video, sensitive)
             VALUES (1, 0, 'source', 0, 0), (1, 1, 'source', 0, 0), (1, 2, 'source', 0, 0),
                    (1, 3, 'source', 0, 0);
             INSERT INTO media_merges (id, post_id, first_ordinal, last_ordinal, blob_hash, width, height)
             VALUES (9, 1, 1, 3, 'merged', 3, 1);",
        )
        .unwrap();

        migrate(&mut conn).unwrap();
        let members = conn
            .prepare("SELECT source_ordinal FROM media_merge_members WHERE merge_id = 9 ORDER BY source_ordinal")
            .unwrap()
            .query_map([], |row| row.get::<_, i64>(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(members, [1, 2, 3]);
    }

    #[test]
    fn upgrades_when_a_development_archive_already_uses_version_twelve() {
        let mut conn = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..11] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 12).unwrap();
        assert!(!has_table(&conn, "reputation_events").unwrap());

        migrate(&mut conn).unwrap();
        assert!(has_table(&conn, "reputation_events").unwrap());
        assert_eq!(schema_version(&conn).unwrap(), MIGRATIONS.len() as i64);
        migrate(&mut conn).unwrap();
    }

    #[test]
    fn preserves_tag_suggestions_from_earlier_development_archives() {
        let mut conn = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..11] {
            conn.execute_batch(sql).unwrap();
        }
        conn.execute_batch(MIGRATIONS[12]).unwrap();
        conn.pragma_update(None, "user_version", 12).unwrap();
        conn.execute(
            "INSERT INTO tag_franchise_associations (character_tag_id, origin, franchise, wiki_title)
             VALUES (42, 'manual', 'custom_franchise', NULL),
                    (42, 'lookup', 'old_franchise', 'previously_resolved_name')",
            [],
        )
        .unwrap();

        migrate(&mut conn).unwrap();
        assert!(has_table(&conn, "reputation_events").unwrap());
        assert_eq!(schema_version(&conn).unwrap(), MIGRATIONS.len() as i64);
        let franchise: String = conn
            .query_row(
                "SELECT franchise FROM tag_franchise_associations
                 WHERE character_tag_id = 42 AND origin = 'manual'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(franchise, "custom_franchise");
        let character_id = crate::db::with_conn(&mut conn, |conn| {
            super::super::tag_suggestions::character_id(conn, "previously_resolved_name")
        })
        .unwrap();
        assert_eq!(character_id, Some(Some(42)));
    }

    #[test]
    fn upgrading_from_v6_preserves_tag_links_and_origins() {
        let mut conn = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..6] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 6).unwrap();
        conn.execute_batch(
            "INSERT INTO posts (id, source, source_id, imported_at, updated_at)
             VALUES (1, 'pixiv', '42', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
             INSERT INTO tags (id, name) VALUES (1, 'imported'), (2, 'curated');
             INSERT INTO post_tags (post_id, tag_id, origin)
             VALUES (1, 2, 'manual'), (1, 1, 'source');",
        )
        .unwrap();

        migrate(&mut conn).unwrap();

        let tags =
            crate::db::with_conn(&mut conn, |conn| crate::db::tags::provenance(conn, 1)).unwrap();
        assert_eq!(tags.len(), 2);
        assert_eq!(tags[0].name, "curated");
        assert!(tags[0].manual && !tags[0].source);
        assert_eq!(tags[1].name, "imported");
        assert!(tags[1].source && !tags[1].manual);
        assert!(
            crate::db::with_conn(&mut conn, |conn| crate::db::tags::removals(conn, 1))
                .unwrap()
                .is_empty()
        );
    }

    fn seed_ai_backfill(conn: &sql::Connection<'_>) -> Result<[i64; 7]> {
        let mut ids = [0; 7];
        for (index, (source, raw)) in [
            ("pixiv", Some(r#"{"aiType":2}"#)),
            ("pixiv", Some(r#"{"illust_ai_type":"2"}"#)),
            ("pixiv", Some(r#"{"aiType":1}"#)),
            ("pixiv", Some("<invalid JSON>")),
            ("other", Some(r#"{"aiType":2}"#)),
            ("pixiv", None),
            ("pixiv", None),
        ]
        .into_iter()
        .enumerate()
        {
            ids[index] = conn.insert_returning_id(
                "INSERT INTO posts (source, source_id, imported_at, updated_at, raw_json)
                 VALUES (?1, ?2, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', ?3)
                 RETURNING id",
                params![source, format!("ai-migration-{index}"), raw],
            )?;
        }
        let [removed, _, manual, _, _, alias_removed, canonical_removed] = ids;
        let old =
            conn.insert_returning_id("INSERT INTO tags (name) VALUES ('ai生成') RETURNING id", [])?;
        let new = conn.insert_returning_id(
            "INSERT INTO tags (name) VALUES ('ai_generated') RETURNING id",
            [],
        )?;
        for (id, tag, origin) in [
            (removed, old, "source"),
            (manual, old, "manual"),
            (alias_removed, old, "source"),
            (alias_removed, new, "source"),
            (canonical_removed, old, "source"),
            (canonical_removed, new, "source"),
        ] {
            conn.execute(
                "INSERT INTO post_tags (post_id, tag_id, origin) VALUES (?1, ?2, ?3)",
                params![id, tag, origin],
            )?;
        }
        for (id, tag) in [
            (removed, old),
            (alias_removed, old),
            (canonical_removed, new),
        ] {
            conn.execute(
                "INSERT INTO post_tag_removals (post_id, tag_id) VALUES (?1, ?2)",
                [id, tag],
            )?;
        }
        conn.execute("INSERT INTO tag_rules (tag, action) VALUES ('ai生成', 'block'), ('ai_generated', 'nsfw')", [])?;
        Ok(ids)
    }

    fn assert_ai_backfill(conn: &sql::Connection<'_>, ids: [i64; 7]) -> Result<()> {
        let [
            removed,
            detected,
            manual,
            invalid,
            other,
            alias_removed,
            canonical_removed,
        ] = ids;
        assert!(tags::for_post(conn, removed)?.is_empty());
        assert_eq!(tags::removals(conn, removed)?[0].name, AI_GENERATED);
        assert!(tags::provenance(conn, detected)?[0].source);
        assert!(tags::provenance(conn, manual)?[0].manual);
        for id in [invalid, other] {
            assert!(tags::for_post(conn, id)?.is_empty());
        }
        for id in [alias_removed, canonical_removed] {
            assert_eq!(tags::for_post(conn, id)?, [AI_GENERATED]);
            assert!(tags::removals(conn, id)?.is_empty());
        }
        assert_eq!(TagRules::load(conn)?.block, [AI_GENERATED]);
        Ok(())
    }

    #[test]
    fn ai_migration_backfills_explicit_evidence_and_preserves_source_removals() {
        let mut conn = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..31] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 31).unwrap();
        let ids = crate::db::with_conn(&mut conn, |conn| seed_ai_backfill(conn)).unwrap();
        migrate(&mut conn).unwrap();
        crate::db::with_conn(&mut conn, |conn| assert_ai_backfill(conn, ids)).unwrap();
    }

    #[test]
    fn daily_watch_migration_uses_the_last_settled_check() {
        let mut conn = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..22] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 22).unwrap();
        conn.execute_batch(
            "INSERT INTO watched_sources (name, url, initial_batch)
                 VALUES ('Artist', 'https://x.com/artist/media', 3),
                        ('Never checked', 'https://x.com/other/media', 3);
             INSERT INTO jobs (id, kind, payload, state, created_at, updated_at)
                 VALUES (1, 'watch_check', '1', 'done', '2026-01-01T00:00:00Z', '2026-01-01T00:01:00Z'),
                        (2, 'watch_check', '1', 'failed', '2026-01-02T00:00:00Z', '2026-01-02T00:01:00Z'),
                        (3, 'watch_check', '1', 'pending', '2026-01-03T00:00:00Z', '2026-01-03T00:00:00Z');
             UPDATE watched_sources SET last_job_id = 3 WHERE id = 1;",
        )
        .unwrap();

        migrate(&mut conn).unwrap();

        let watch =
            crate::db::with_conn(&mut conn, |conn| super::super::watches::get(conn, 1)).unwrap();
        assert_eq!(watch.last_job_id, Some(3));
        assert_eq!(
            watch.last_run_at,
            super::super::parse_ts("2026-01-02T00:01:00Z")
        );
        assert_eq!(
            crate::db::with_conn(&mut conn, |conn| super::super::watches::get(conn, 2))
                .unwrap()
                .last_run_at,
            None
        );
    }

    #[test]
    fn pixiv_watch_migration_preserves_existing_checkpoint_and_queue() {
        let mut conn = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..23] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 23).unwrap();
        conn.execute_batch(
            "INSERT INTO watched_sources (id, name, url, initial_batch, checkpoint)
                 VALUES (1, 'Artist', 'https://www.pixiv.net/users/7/artworks', 2, '2026-01-01T00:00:00Z');
             INSERT INTO watched_items (watch_id, source_id, url, published_at, last_attempt_job_id)
                 VALUES (1, '42', 'https://www.pixiv.net/artworks/42', '2026-01-01T00:00:00Z', 8);",
        )
        .unwrap();
        migrate(&mut conn).unwrap();

        use super::super::{parse_ts, watches};
        let watch = crate::db::with_conn(&mut conn, |conn| watches::get(conn, 1)).unwrap();
        assert_eq!(watch.checkpoint, parse_ts("2026-01-01T00:00:00Z"));
        assert!(!watch.pixiv_baselined);
        assert!(
            crate::db::with_conn(&mut conn, |conn| watches::pixiv_seen(conn, 1))
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            crate::db::with_conn(&mut conn, |conn| watches::pending(conn, 1, 1, true)).unwrap(),
            [(
                "42".to_owned(),
                "https://www.pixiv.net/artworks/42".to_owned()
            )]
        );
        assert_eq!(
            crate::db::with_conn(&mut conn, |conn| watches::pixiv_deferred_count(conn, 1)).unwrap(),
            0
        );
    }

    #[test]
    fn upgrading_from_v10_keeps_existing_watches_enabled() {
        let mut conn = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..10] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 10).unwrap();
        conn.execute(
            "INSERT INTO watched_sources (name, url, initial_batch, checkpoint)
             VALUES ('Artist', 'https://x.com/artist/media', 3, '2025-01-02T00:00:00Z')",
            [],
        )
        .unwrap();

        migrate(&mut conn).unwrap();

        let watch =
            crate::db::with_conn(&mut conn, |conn| super::super::watches::get(conn, 1)).unwrap();
        assert!(watch.enabled);
        assert_eq!(watch.initial_batch, 3);
        assert!(watch.checkpoint.is_some());
    }

    #[test]
    fn watch_batch_cap_migration_keeps_children_and_widens_the_limit() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        for sql in &MIGRATIONS[..29] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 29).unwrap();
        conn.execute_batch(
            "INSERT INTO watched_sources (id, name, url, initial_batch, checkpoint, enabled)
                 VALUES (1, 'Artist', 'https://x.com/artist/media', 100, '2026-01-01T00:00:00Z', 0);
             INSERT INTO watched_items (watch_id, source_id, url, published_at)
                 VALUES (1, '7', 'https://x.com/i/web/status/7', '2026-01-01T00:00:00Z');
             INSERT INTO watched_pixiv_seen (watch_id, source_id) VALUES (1, '7');",
        )
        .unwrap();

        assert_eq!(migrate(&mut conn).unwrap(), MIGRATIONS.len() as i64);

        let watch =
            crate::db::with_conn(&mut conn, |conn| super::super::watches::get(conn, 1)).unwrap();
        assert_eq!(watch.initial_batch, 100);
        assert!(!watch.enabled);
        assert_eq!(
            watch.checkpoint,
            super::super::parse_ts("2026-01-01T00:00:00Z")
        );
        for table in ["watched_items", "watched_pixiv_seen"] {
            let count: i64 = conn
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(count, 1, "{table} rows survive the rebuild");
        }

        // The rebuilt table accepts the raised cap, keeps the child foreign key
        // and continues its AUTOINCREMENT sequence past the copied rows.
        crate::db::with_conn(&mut conn, |conn| {
            super::super::watches::create(conn, "Many", "https://x.com/many/media", 3000)
        })
        .unwrap();
        conn.execute(
            "INSERT INTO watched_items (watch_id, source_id, url, published_at)
             VALUES (2, '8', 'https://x.com/i/web/status/8', '2026-01-02T00:00:00Z')",
            [],
        )
        .unwrap();
        crate::db::with_conn(&mut conn, |conn| {
            super::super::watches::create(conn, "Later", "https://x.com/later/media", 10)
        })
        .unwrap();
        let watches =
            crate::db::with_conn(&mut conn, |conn| super::super::watches::list(conn)).unwrap();
        assert_eq!(watches.len(), 3);
        let many = watches.iter().find(|watch| watch.name == "Many").unwrap();
        assert_eq!(many.id, 2);
        assert_eq!(many.initial_batch, 3000);
        let later = watches.iter().find(|watch| watch.name == "Later").unwrap();
        assert_eq!(later.id, 3, "AUTOINCREMENT continues past the copied rows");

        let mut check = conn.prepare("PRAGMA foreign_key_check").unwrap();
        assert!(
            check.query([]).unwrap().next().unwrap().is_none(),
            "no foreign key violations after the rebuild"
        );
    }

    #[test]
    fn description_tag_migration_backfills_existing_text() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        for sql in &MIGRATIONS[..39] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 39).unwrap();
        conn.execute(
            "INSERT INTO posts (source, source_id, description, rating, imported_at, updated_at)
             VALUES ('twitter', '1', 'rkgk WIP #aiart', 'sfw',
                     '2025-01-01T00:00:00Z', '2025-01-01T00:00:00Z')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO source_posts (source, source_id, description, rating, tags_json,
                 imported_at, updated_at)
             VALUES ('twitter', '1', 'work in progress', 'sfw', '[]',
                     '2025-01-01T00:00:00Z', '2025-01-01T00:00:00Z')",
            [],
        )
        .unwrap();

        assert_eq!(migrate(&mut conn).unwrap(), MIGRATIONS.len() as i64);
        let tags: Vec<String> = {
            let mut stmt = conn
                .prepare(
                    "SELECT t.name FROM post_tags pt JOIN tags t ON t.id = pt.tag_id
                     WHERE pt.post_id = 1 AND pt.origin = 'source' ORDER BY t.name",
                )
                .unwrap();
            let rows = stmt.query_map([], |row| row.get(0)).unwrap();
            rows.collect::<std::result::Result<_, _>>().unwrap()
        };
        assert_eq!(tags, ["ai_generated", "rkgk", "wip"]);
        let snapshot: String = conn
            .query_row(
                "SELECT tags_json FROM source_posts WHERE id = 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(snapshot, r#"["wip"]"#);

        // The data-only step is safe to repeat.
        conn.pragma_update(None, "user_version", 39).unwrap();
        assert_eq!(migrate(&mut conn).unwrap(), MIGRATIONS.len() as i64);
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM post_tags WHERE post_id = 1 AND origin = 'source'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 3);
    }

    #[test]
    fn artist_source_migration_backfills_bios_and_inactive_suggestions() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        for sql in &MIGRATIONS[..40] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 40).unwrap();
        conn.execute_batch(
            "INSERT INTO authors (id, source, source_id, name, created_at) VALUES
                 (1, 'pixiv', '123', 'Paper Bird', '2025-01-01T00:00:00Z'),
                 (2, 'fanbox', 'paper-bird', 'Paper Bird', '2025-01-01T00:00:00Z');
             INSERT INTO posts (source, source_id, author_id, raw_json, rating, imported_at, updated_at)
                 VALUES ('twitter', 'p1', 1,
                     '{\"category\":\"twitter\",\"author\":{\"description\":\"Pixiv https://www.pixiv.net/users/777 and me https://www.pixiv.net/users/123 plus https://www.pixiv.net/artworks/4\"}}',
                     'sfw', '2025-01-01T00:00:00Z', '2025-01-01T00:00:00Z');
             INSERT INTO source_posts (source, source_id, rating, author_source_id, raw_json,
                 imported_at, updated_at)
                 VALUES ('fanbox', 's1', 'sfw', 'paper-bird',
                     '{\"category\":\"fanbox\",\"creatorId\":\"paper-bird\",\"author_description\":\"Support https://other.fanbox.cc and https://www.patreon.com/c/paper_bird\"}',
                     '2025-01-01T00:00:00Z', '2025-01-01T00:00:00Z');
             INSERT INTO watched_sources (name, url, initial_batch)
                 VALUES ('Watched', 'https://x.com/watched/media', 10);",
        )
        .unwrap();

        assert_eq!(migrate(&mut conn).unwrap(), MIGRATIONS.len() as i64);
        let description = |id: i64| {
            conn.query_row(
                "SELECT description FROM authors WHERE id = ?1",
                [id],
                |row| row.get::<_, Option<String>>(0),
            )
            .unwrap()
        };
        assert!(
            description(1)
                .as_deref()
                .is_some_and(|bio| bio.contains("pixiv.net/users/777"))
        );
        assert!(
            description(2)
                .as_deref()
                .is_some_and(|bio| bio.contains("other.fanbox.cc"))
        );
        crate::db::with_conn(&mut conn, |conn| {
            let first = crate::db::artists::sources::for_artist(conn, 1)?;
            assert_eq!(
                first
                    .suggested
                    .iter()
                    .map(|item| (item.account_id, item.url.as_str(), item.source.as_str()))
                    .collect::<Vec<_>>(),
                [(1, "https://www.pixiv.net/users/777/artworks", "pixiv")]
            );
            assert!(first.dismissed.is_empty());
            let second = crate::db::artists::sources::for_artist(conn, 2)?;
            assert_eq!(
                second
                    .suggested
                    .iter()
                    .map(|item| item.url.as_str())
                    .collect::<Vec<_>>(),
                [
                    "https://other.fanbox.cc/posts",
                    "https://www.patreon.com/c/paper_bird/posts",
                ]
            );
            assert_eq!(crate::db::watches::list(conn)?.len(), 1);
            assert!(crate::db::jobs::list(conn, 10)?.is_empty());
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn watch_schema_rejects_a_batch_above_3000() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        migrate(&mut conn).unwrap();
        let insert = |name: &str, batch: i64| {
            conn.execute(
                "INSERT INTO watched_sources (name, url, initial_batch) VALUES (?1, ?2, ?3)",
                rusqlite::params![name, format!("https://x.com/{name}/media"), batch],
            )
        };
        assert!(insert("Too many", 3001).is_err());
        insert("Max", 3000).unwrap();
    }

    #[test]
    fn phash_migration_discards_old_visual_index_and_queues_stills_again() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        for sql in &MIGRATIONS[..42] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 42).unwrap();
        conn.execute_batch(
            "INSERT INTO posts (id, source, source_id, imported_at, updated_at) VALUES
                 (1, 'pixiv', 'p1', '', ''), (2, 'danbooru', 'p2', '', ''),
                 (3, 'twitter', 'p3', '', '');
             INSERT INTO blobs (hash, ext, bytes, created_at) VALUES
                 ('same', 'png', 10, ''), ('near', 'jpg', 10, '');
             INSERT INTO media (id, post_id, ordinal, blob_hash, duplicate_indexed) VALUES
                 (1, 1, 0, 'same', 1), (2, 2, 0, 'same', 1), (3, 3, 0, 'near', 1);
             INSERT INTO image_fingerprints (blob_hash, hash, aspect) VALUES
                 ('same', 7, 1.25), ('near', 9, 1.25);
             INSERT INTO duplicate_matches
                 (left_media_id, right_media_id, left_post_id, right_post_id, distance)
                 VALUES (1, 3, 1, 3, 2), (2, 3, 2, 3, 3);
             INSERT INTO duplicate_dismissals (left_post_id, right_post_id) VALUES (1, 3);
             INSERT INTO duplicate_fingerprint_failures (blob_hash, attempts, retry_at)
                 VALUES ('near', 2, 9999999999);",
        )
        .unwrap();

        assert_eq!(migrate(&mut conn).unwrap(), MIGRATIONS.len() as i64);
        crate::db::with_conn(&mut conn, |conn| {
            for table in [
                "image_fingerprints",
                "duplicate_matches",
                "duplicate_fingerprint_failures",
            ] {
                let count: i64 =
                    conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                        row.get(0)
                    })?;
                assert_eq!(count, 0, "{table} must be cleared");
            }
            let indexed: i64 = conn.query_row(
                "SELECT COUNT(*) FROM media WHERE duplicate_indexed <> 0",
                [],
                |row| row.get(0),
            )?;
            assert_eq!(indexed, 0);
            let pending = super::super::duplicates::pending(conn, 10)?;
            assert_eq!(pending.len(), 3);
            assert!(pending.iter().all(|item| !item.fingerprinted));
            assert_eq!(
                super::super::duplicates::pairs(conn, 0)?,
                [(1, 2)],
                "exact matches remain live after the derived index is cleared"
            );
            let dismissed: i64 = conn.query_row(
                "SELECT COUNT(*) FROM duplicate_dismissals WHERE left_post_id = 1 AND right_post_id = 3",
                [],
                |row| row.get(0),
            )?;
            assert_eq!(dismissed, 1);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn automation_upgrade_from_v43_adds_schema_defaults_and_review_backfill() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        for sql in &MIGRATIONS[..43] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 43).unwrap();
        conn.execute_batch(
            "INSERT INTO channels (id, alias, title, tg_id, created_at)
                 VALUES (1, 'automation', 'Automation', '@automation', '2026-01-01T00:00:00Z');
             INSERT INTO posts (id, source, source_id, state, imported_at, updated_at) VALUES
                 (1, 'local', 'new', 'new', '2026-01-01T00:00:00Z', '2026-01-01T01:00:00Z'),
                 (2, 'local', 'approved', 'approved',
                  '2026-01-01T00:00:00Z', '2026-01-01T02:00:00Z'),
                 (3, 'local', 'rejected', 'rejected',
                  '2026-01-01T00:00:00Z', '2026-01-01T03:00:00Z'),
                 (4, 'local', 'archived', 'archived',
                  '2026-01-01T00:00:00Z', '2026-01-01T04:00:00Z');
             INSERT INTO blobs (hash, ext, bytes, created_at)
                 VALUES ('automation-blob', 'png', 4, '2026-01-01T00:00:00Z');",
        )
        .unwrap();

        assert_eq!(migrate(&mut conn).unwrap(), 49);
        // A repeated migrate must not duplicate the one-time backfill.
        assert_eq!(migrate(&mut conn).unwrap(), 49);

        let decisions: Vec<(i64, String, Option<String>, String, String)> = conn
            .prepare(
                "SELECT post_id, decision, actor, origin, created_at
                 FROM post_review_decisions ORDER BY post_id",
            )
            .unwrap()
            .query_map([], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(
            decisions,
            [
                (
                    2,
                    "approved".to_string(),
                    None,
                    "backfill".to_string(),
                    "2026-01-01T02:00:00Z".to_string(),
                ),
                (
                    3,
                    "rejected".to_string(),
                    None,
                    "backfill".to_string(),
                    "2026-01-01T03:00:00Z".to_string(),
                ),
            ],
            "only approved and rejected posts are backfilled"
        );
        let (balance, cover): (i64, i64) = conn
            .query_row(
                "SELECT balance_queue, auto_cover FROM channels WHERE id = 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!((balance, cover), (0, 0));
        let column_types: Vec<(String, String, i64, Option<String>)> = conn
            .prepare(
                "SELECT name, type, \"notnull\", dflt_value FROM pragma_table_info('channels')
                 WHERE name IN ('balance_queue', 'auto_cover') ORDER BY name",
            )
            .unwrap()
            .query_map([], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(
            column_types,
            [
                (
                    "auto_cover".to_string(),
                    "INTEGER".to_string(),
                    1,
                    Some("0".to_string())
                ),
                (
                    "balance_queue".to_string(),
                    "INTEGER".to_string(),
                    1,
                    Some("0".to_string())
                ),
            ]
        );

        // Rating suggestions default the evidence list to an empty JSON array.
        conn.execute(
            "INSERT INTO post_rating_suggestions
                 (post_id, fingerprint, label, score, scores, model, created_at)
             VALUES (2, 'fp', 'questionable', 0.75,
                     '{\"sfw\":0.2,\"questionable\":0.75,\"explicit\":0.05}',
                     'model-v1', '2026-01-02T00:00:00Z')",
            [],
        )
        .unwrap();
        let (score, images): (f64, String) = conn
            .query_row(
                "SELECT score, images FROM post_rating_suggestions WHERE post_id = 2",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert!((score - 0.75).abs() < 1e-9);
        assert_eq!(images, "[]");

        // Embeddings store vectors as bytes and failures start at zero attempts.
        conn.execute(
            "INSERT INTO media_embeddings (blob_hash, model, dimensions, vector, created_at)
             VALUES ('automation-blob', 'model-v1', 2, X'0000803F00000040',
                     '2026-01-02T00:00:00Z')",
            [],
        )
        .unwrap();
        let vector: Vec<u8> = conn
            .query_row(
                "SELECT vector FROM media_embeddings
                 WHERE blob_hash = 'automation-blob' AND model = 'model-v1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(vector.len(), 8);
        conn.execute(
            "INSERT INTO embedding_failures (blob_hash, model, last_error)
             VALUES ('automation-blob', 'model-v1', 'timeout')",
            [],
        )
        .unwrap();
        let attempts: i64 = conn
            .query_row(
                "SELECT attempts FROM embedding_failures
                 WHERE blob_hash = 'automation-blob' AND model = 'model-v1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(attempts, 0);

        // Admin principals default optional fields and sessions carry a CSRF token.
        conn.execute(
            "INSERT INTO admin_principals (label, token_hash, permissions, created_at)
             VALUES ('Editor', 'hash-1', 'view,curate', '2026-01-02T00:00:00Z')",
            [],
        )
        .unwrap();
        let principal_id: i64 = conn
            .query_row(
                "SELECT id FROM admin_principals WHERE token_hash = 'hash-1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let (disabled, last_used): (Option<String>, Option<String>) = conn
            .query_row(
                "SELECT disabled_at, last_used_at FROM admin_principals WHERE id = ?1",
                [principal_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!((disabled, last_used), (None, None));
        let duplicate = conn.execute(
            "INSERT INTO admin_principals (label, token_hash, permissions, created_at)
             VALUES ('Duplicate', 'hash-1', '', '2026-01-02T00:00:00Z')",
            [],
        );
        assert!(duplicate.is_err(), "token hashes must be unique");
        conn.execute(
            "INSERT INTO admin_sessions (session_hash, principal_id, csrf, created_at, expires_at)
             VALUES ('session-1', ?1, 'csrf-1',
                     '2026-01-02T00:00:00Z', '2026-02-01T00:00:00Z')",
            [principal_id],
        )
        .unwrap();

        // Cascades: post rows follow the post, embeddings follow the blob,
        // and sessions follow the principal.
        conn.execute("DELETE FROM posts WHERE id = 2", []).unwrap();
        let post_rows: i64 = conn
            .query_row(
                "SELECT (SELECT COUNT(*) FROM post_review_decisions WHERE post_id = 2)
                      + (SELECT COUNT(*) FROM post_rating_suggestions WHERE post_id = 2)",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(post_rows, 0, "review and rating rows cascade with the post");
        conn.execute("DELETE FROM blobs WHERE hash = 'automation-blob'", [])
            .unwrap();
        let embeddings: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM media_embeddings WHERE blob_hash = 'automation-blob'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(embeddings, 0, "embeddings cascade with the blob");
        conn.execute("DELETE FROM admin_principals WHERE id = ?1", [principal_id])
            .unwrap();
        let sessions: i64 = conn
            .query_row("SELECT COUNT(*) FROM admin_sessions", [], |row| row.get(0))
            .unwrap();
        assert_eq!(sessions, 0, "admin sessions cascade with the principal");

        let mut check = conn.prepare("PRAGMA foreign_key_check").unwrap();
        assert!(
            check.query([]).unwrap().next().unwrap().is_none(),
            "no foreign key violations after upgrades and deletes"
        );
    }

    #[test]
    fn approval_models_migration_upgrades_from_v48_and_replays_safely() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        for sql in &MIGRATIONS[..48] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 48).unwrap();
        conn.execute_batch(
            "INSERT INTO posts (id, source, source_id, state, imported_at, updated_at)
                 VALUES (1, 'local', 'existing-v48', 'approved',
                         '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
             INSERT INTO post_review_decisions (post_id, decision, actor, origin, created_at)
                 VALUES (1, 'approved', NULL, 'manual', '2026-01-01T00:00:00Z');",
        )
        .unwrap();
        assert!(!has_table(&conn, "approval_models").unwrap());

        assert_eq!(migrate(&mut conn).unwrap(), 49);
        assert_eq!(schema_version(&conn).unwrap(), 49);
        assert!(has_table(&conn, "approval_models").unwrap());
        // Existing review-log data is untouched by the additive migration.
        let decisions: i64 = conn
            .query_row("SELECT COUNT(*) FROM post_review_decisions", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(decisions, 1);
        let state: String = conn
            .query_row("SELECT state FROM posts WHERE id = 1", [], |row| row.get(0))
            .unwrap();
        assert_eq!(state, "approved");

        // Defaults: inactive, zero counts, NULL metrics/reason, JSON weights.
        conn.execute(
            "INSERT INTO approval_models
                 (version, status, decision, trained_at, feature_version, fingerprint, weights)
             VALUES ('lr-v1-test', 'insufficient_history', 'insufficient_history',
                     '2026-01-01T00:00:00Z', 'v1', 'fingerprint', '[]')",
            [],
        )
        .unwrap();
        let (active, fallback_reason, labeled, training, validation, model_log_loss): (
            i64,
            Option<String>,
            i64,
            i64,
            i64,
            Option<f64>,
        ) = conn
            .query_row(
                "SELECT active, fallback_reason, labeled_approved + labeled_rejected,
                        training_approved + training_rejected,
                        validation_approved + validation_rejected, model_log_loss
                 FROM approval_models WHERE version = 'lr-v1-test'",
                [],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!((active, labeled, training, validation), (0, 0, 0, 0));
        assert_eq!(fallback_reason, None);
        assert_eq!(model_log_loss, None);

        // CHECK constraints guard the active flag and lifecycle labels.
        assert!(
            conn.execute(
                "INSERT INTO approval_models
                     (version, active, status, decision, trained_at, feature_version,
                      fingerprint, weights)
                 VALUES ('bad-active', 2, 'promoted', 'promoted',
                         '2026-01-01T00:00:00Z', 'v1', 'fp', '[]')",
                [],
            )
            .is_err()
        );
        assert!(
            conn.execute(
                "INSERT INTO approval_models
                     (version, status, decision, trained_at, feature_version,
                      fingerprint, weights)
                 VALUES ('bad-status', 'unknown', 'promoted',
                         '2026-01-01T00:00:00Z', 'v1', 'fp', '[]')",
                [],
            )
            .is_err()
        );
        let index_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_schema
                 WHERE type = 'index' AND name = 'idx_approval_models_active'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(index_count, 1);

        // Replaying migrate neither drops the table nor duplicates rows.
        assert_eq!(migrate(&mut conn).unwrap(), 49);
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM approval_models", [], |row| row.get(0))
            .unwrap();
        assert_eq!(rows, 1);
        let mut check = conn.prepare("PRAGMA foreign_key_check").unwrap();
        assert!(check.query([]).unwrap().next().unwrap().is_none());

        // The new table has no post FK: deleting a post leaves model history.
        conn.execute("DELETE FROM posts WHERE id = 1", []).unwrap();
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM approval_models", [], |row| row.get(0))
            .unwrap();
        assert_eq!(rows, 1);
    }

    #[test]
    fn preinstalled_approval_models_table_is_detected_at_v48() {
        let mut conn = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..48] {
            conn.execute_batch(sql).unwrap();
        }
        // Simulate a development archive that already created the table (and
        // index) under the next version number without bumping user_version.
        conn.execute_batch(MIGRATIONS[48]).unwrap();
        conn.pragma_update(None, "user_version", 48).unwrap();
        conn.execute(
            "INSERT INTO approval_models
                 (version, status, decision, trained_at, feature_version, fingerprint, weights)
             VALUES ('preinstalled', 'fallback', 'rejected',
                     '2026-01-01T00:00:00Z', 'v1', 'fp', '[]')",
            [],
        )
        .unwrap();

        assert_eq!(migrate(&mut conn).unwrap(), 49);
        assert_eq!(schema_version(&conn).unwrap(), 49);
        let version: String = conn
            .query_row("SELECT version FROM approval_models", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, "preinstalled");
        let index_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_schema
                 WHERE type = 'index' AND name = 'idx_approval_models_active'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(index_count, 1);
    }

    #[test]
    fn server_migration_lists_include_approval_models() {
        assert_eq!(MIGRATIONS.len(), 49);
        assert_eq!(POSTGRES_MIGRATIONS.len(), 19);
        assert_eq!(MYSQL_MIGRATIONS.len(), 19);
        assert!(POSTGRES_MIGRATIONS[18].contains("CREATE TABLE approval_models"));
        assert!(POSTGRES_MIGRATIONS[18].contains("idx_approval_models_active"));
        assert!(MYSQL_MIGRATIONS[18].contains("CREATE TABLE IF NOT EXISTS approval_models"));
        assert!(MYSQL_MIGRATIONS[18].contains("KEY idx_approval_models_active"));
        for column in [
            "weights",
            "version",
            "trained_at",
            "labeled_approved",
            "training_approved",
            "validation_approved",
            "model_log_loss",
            "model_auc",
            "model_brier",
            "heuristic_log_loss",
            "heuristic_auc",
            "heuristic_brier",
            "fallback_reason",
            "decision",
            "fingerprint",
        ] {
            assert!(
                POSTGRES_MIGRATIONS[18].contains(column),
                "postgres missing {column}"
            );
            assert!(
                MYSQL_MIGRATIONS[18].contains(column),
                "mysql missing {column}"
            );
        }
    }
}
