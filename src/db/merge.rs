//! Merging a progress bundle from another nujijushi instance.
//!
//! `export --progress` writes a full database snapshot next to (optional) media
//! files. This module absorbs such a bundle into a *live* archive without
//! clobbering anything it already has: rows are matched by natural identity
//! (posts by source and source id, channels by `tg_id`, users by `tg_id`,
//! watches by URL, blobs and tags by content), so a merge is a set union and
//! the same bundle can be carried between machines repeatedly.
//!
//! Merge rules, briefly:
//!
//! * rows new to the target are inserted; rows the target already has keep the
//!   target's copy (local edits and settings always win),
//! * channel and watch *run state* (`last_sent_at`, checkpoints, `enabled`)
//!   follows whichever copy ran more recently,
//! * `usage` counters keep the higher value, and reputation events are
//!   appended as a ledger with balances recomputed,
//! * `jobs`, fingerprints, and tag-suggestion scratch are machine-local and
//!   never merged.
//!
//! Each bundle carries a random id; a bundle that was already merged into an
//! archive is refused, so double-applying a bundle cannot duplicate sends or
//! reputation points.

use std::path::Path;

use rusqlite::Connection;

use crate::error::{Error, Result};

/// Rows newly taken from the bundle, per area.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct MergeReport {
    pub authors: usize,
    pub posts: usize,
    pub media: usize,
    pub source_posts: usize,
    pub source_media: usize,
    pub saved_post_sources: usize,
    pub tags: usize,
    pub channels: usize,
    pub queue: usize,
    pub sends: usize,
    pub mirrors: usize,
    pub watches: usize,
    pub watched_items: usize,
    pub users: usize,
    pub usage_rows: usize,
    pub reputation_events: usize,
    pub reputation_subjects: usize,
    pub gallery_rows: usize,
    pub dismissals: usize,
}

/// Blob hashes and extensions the snapshot references, for the caller to
/// copy from the bundle's `blobs/` directory.
pub fn referenced_blobs(conn: &Connection) -> Result<Vec<(String, String)>> {
    let mut stmt = conn.prepare(
        "SELECT b.hash, b.ext FROM blobs b WHERE b.hash IN (
            SELECT blob_hash FROM media
            UNION SELECT poster_hash FROM media WHERE poster_hash IS NOT NULL
            UNION SELECT blob_hash FROM media_merge_sources
            UNION SELECT poster_hash FROM media_merge_sources WHERE poster_hash IS NOT NULL
            UNION SELECT blob_hash FROM source_media
            UNION SELECT poster_hash FROM source_media WHERE poster_hash IS NOT NULL
            UNION SELECT blob_hash FROM media_merges
            UNION SELECT blob_hash FROM media_compressions
            UNION SELECT poster_hash FROM media_compressions WHERE poster_hash IS NOT NULL
            UNION SELECT blob_hash FROM media_gallery_order
            UNION SELECT blob_hash FROM media_hidden_sources
         ) ORDER BY b.hash",
    )?;
    Ok(stmt
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?)
}

pub(crate) fn post_counts(conn: &Connection) -> Result<(i64, i64)> {
    Ok(conn.query_row(
        "SELECT (SELECT COUNT(*) FROM posts), (SELECT COUNT(*) FROM source_posts)",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?)
}

/// Absorb `bundle` (a `progress.sqlite`) into the archive on `conn`.
///
/// When `dry_run` is set the merge runs inside a transaction that is rolled
/// back at the end, so the report shows what would happen without writing.
pub fn merge_progress(conn: &mut Connection, bundle: &Path, dry_run: bool) -> Result<MergeReport> {
    let path = bundle
        .to_str()
        .ok_or_else(|| Error::invalid("the bundle path is not valid UTF-8"))?
        .to_owned();
    if !bundle.is_file() {
        return Err(Error::invalid(format!(
            "no progress bundle at {}",
            bundle.display()
        )));
    }
    conn.execute("ATTACH DATABASE ?1 AS src", [&path])?;
    let result = merge_attached(conn, dry_run);
    let _ = conn.execute("DETACH DATABASE src", []);
    result
}

fn merge_attached(conn: &mut Connection, dry_run: bool) -> Result<MergeReport> {
    let bundle_id: String = conn
        .query_row(
            "SELECT value FROM src.settings WHERE key = 'bundle.id'",
            [],
            |row| row.get(0),
        )
        .map_err(|_| {
            Error::invalid("this file is not a nujijushi progress bundle (missing bundle.id)")
        })?;
    let main_version: i64 = conn.query_row("PRAGMA main.user_version", [], |r| r.get(0))?;
    let src_version: i64 = conn.query_row("PRAGMA src.user_version", [], |r| r.get(0))?;
    if src_version != main_version {
        return Err(Error::invalid(format!(
            "the bundle's schema (v{src_version}) does not match this archive (v{main_version}); \
             run the same nujijushi release on both machines and export again"
        )));
    }

    let marker = format!("merged_bundle:{bundle_id}");
    if let Ok(merged_on) = conn.query_row(
        "SELECT value FROM main.settings WHERE key = ?1",
        [&marker],
        |row| row.get::<_, String>(0),
    ) {
        return Err(Error::invalid(format!(
            "this bundle was already merged on {merged_on}"
        )));
    }

    let tx = conn.transaction()?;
    tx.execute_batch(
        "DROP TABLE IF EXISTS temp.map_author;
         DROP TABLE IF EXISTS temp.map_post;
         DROP TABLE IF EXISTS temp.map_source;
         DROP TABLE IF EXISTS temp.map_tag;
         DROP TABLE IF EXISTS temp.map_channel;
         DROP TABLE IF EXISTS temp.map_watch;
         DROP TABLE IF EXISTS temp.map_merge;
         DROP TABLE IF EXISTS temp.map_subject;
         DROP TABLE IF EXISTS temp.source_media_targets;
         CREATE TEMP TABLE map_author (old INTEGER PRIMARY KEY, new INTEGER NOT NULL);
         CREATE TEMP TABLE map_post   (old INTEGER PRIMARY KEY, new INTEGER NOT NULL);
         CREATE TEMP TABLE map_source (old INTEGER PRIMARY KEY, new INTEGER NOT NULL);
         CREATE TEMP TABLE map_tag    (old INTEGER PRIMARY KEY, new INTEGER NOT NULL);
         CREATE TEMP TABLE map_channel(old INTEGER PRIMARY KEY, new INTEGER NOT NULL);
         CREATE TEMP TABLE map_watch  (old INTEGER PRIMARY KEY, new INTEGER NOT NULL);
         CREATE TEMP TABLE map_merge  (old INTEGER PRIMARY KEY, new INTEGER NOT NULL);
         CREATE TEMP TABLE map_subject(old INTEGER PRIMARY KEY, new INTEGER NOT NULL);",
    )?;
    let report = merge_tables(&tx)?;
    if !dry_run {
        let now = chrono::Utc::now().to_rfc3339();
        tx.execute(
            "INSERT OR REPLACE INTO main.settings (key, value) VALUES (?1, ?2)",
            [&marker, &now],
        )?;
    }
    if dry_run {
        tx.rollback()?;
    } else {
        tx.commit()?;
    }
    Ok(report)
}

/// Run one merge statement, naming the statement in any error so a failed
/// merge says which step broke instead of a bare constraint code.
fn step(tx: &Connection, sql: &str) -> Result<usize> {
    let name = sql
        .split_once("INTO main.")
        .map(|(_, rest)| rest.split(['(', ' ']).next().unwrap_or("main").to_owned())
        .unwrap_or_else(|| {
            sql.split_once("main.")
                .map(|(_, rest)| rest.split_whitespace().next().unwrap_or("?").to_owned())
                .unwrap_or_else(|| "step".to_owned())
        });
    tx.execute(sql, [])
        .map_err(|err| Error::other(format!("merge into {name} failed: {err}")))
}

/// One statement per table group; `INSERT OR IGNORE` keeps the target's copy,
/// and rusqlite's changed-row count reports only the rows actually inserted.
fn merge_tables(tx: &Connection) -> Result<MergeReport> {
    let mut report = MergeReport::default();

    // Blobs are content-addressed and machine-independent: same hash, same
    // file. The caller copies any missing files from the bundle afterwards.
    step(
        tx,
        "INSERT OR IGNORE INTO main.blobs
             (hash, ext, bytes, created_at)
         SELECT hash, ext, bytes, created_at FROM src.blobs",
    )?;

    report.authors += step(
        tx,
        "INSERT OR IGNORE INTO main.authors
             (source, source_id, name, handle, url, blocked, created_at)
         SELECT source, source_id, name, handle, url, blocked, created_at FROM src.authors",
    )?;
    tx.execute_batch(
        "INSERT INTO temp.map_author
         SELECT s.id, m.id FROM src.authors s
         JOIN main.authors m ON m.source = s.source AND m.source_id = s.source_id;",
    )?;

    report.posts += step(
        tx,
        "INSERT OR IGNORE INTO main.posts
             (source, source_id, url, author_id, title, description, rating, posted_at,
              imported_at, updated_at, nsfw_override, state, notes, raw_json,
              operator_import, title_edited, description_edited, caption_url, submitted_by)
         SELECT s.source, s.source_id, s.url,
                (SELECT new FROM temp.map_author WHERE old = s.author_id),
                s.title, s.description, s.rating, s.posted_at,
                s.imported_at, s.updated_at, s.nsfw_override, s.state, s.notes, s.raw_json,
                s.operator_import, s.title_edited, s.description_edited, s.caption_url,
                s.submitted_by
         FROM src.posts s",
    )?;
    tx.execute_batch(
        "INSERT INTO temp.map_post
         SELECT s.id, m.id FROM src.posts s
         JOIN main.posts m ON m.source = s.source AND m.source_id = s.source_id;",
    )?;

    // Source snapshots are keyed by the artwork they describe, not by a saved
    // post: an archive-only capture has no `posts` row at all.
    report.source_posts += step(
        tx,
        "INSERT OR IGNORE INTO main.source_posts
             (source, source_id, url, caption_url, title, description, rating, posted_at,
              tags_json, author_source_id, author_name, author_handle, author_url, raw_json,
              notes, submitted_by, imported_at, updated_at, metadata_legacy, owns_media)
         SELECT source, source_id, url, caption_url, title, description, rating, posted_at,
                tags_json, author_source_id, author_name, author_handle, author_url, raw_json,
                notes, submitted_by, imported_at, updated_at, metadata_legacy, owns_media
         FROM src.source_posts",
    )?;
    tx.execute_batch(
        "INSERT INTO temp.map_source
         SELECT s.id, m.id FROM src.source_posts s
         JOIN main.source_posts m ON m.source = s.source AND m.source_id = s.source_id;",
    )?;
    // The target only kept the compatibility copy (`owns_media = 0`, media in
    // the saved post's archive) while the bundle captured the source
    // independently. Local values always win; blank fields are filled from the
    // snapshot and the row adopts the independent ownership so the capture
    // survives deletion of its saved post.
    step(
        tx,
        "UPDATE main.source_posts AS m SET
             url = COALESCE(m.url, s.url),
             caption_url = COALESCE(m.caption_url, s.caption_url),
             title = COALESCE(m.title, s.title),
             description = COALESCE(m.description, s.description),
             posted_at = COALESCE(m.posted_at, s.posted_at),
             tags_json = CASE WHEN m.tags_json = '[]' THEN s.tags_json ELSE m.tags_json END,
             author_source_id = COALESCE(m.author_source_id, s.author_source_id),
             author_name = COALESCE(m.author_name, s.author_name),
             author_handle = COALESCE(m.author_handle, s.author_handle),
             author_url = COALESCE(m.author_url, s.author_url),
             raw_json = COALESCE(m.raw_json, s.raw_json),
             notes = COALESCE(m.notes, s.notes),
             submitted_by = COALESCE(m.submitted_by, s.submitted_by),
             owns_media = 1
         FROM src.source_posts s
         JOIN temp.map_source ms ON ms.old = s.id
         WHERE m.id = ms.new AND m.owns_media = 0 AND s.owns_media = 1",
    )?;
    // Only fill a source whose local snapshot has no media yet. An independent
    // source that already holds local media keeps it untouched (local wins).
    tx.execute_batch(
        "CREATE TEMP TABLE source_media_targets (source_post_id INTEGER PRIMARY KEY);
         INSERT INTO source_media_targets
         SELECT ms.new FROM temp.map_source ms
         JOIN main.source_posts m ON m.id = ms.new AND m.owns_media = 1
         WHERE NOT EXISTS (SELECT 1 FROM main.source_media sm
                            WHERE sm.source_post_id = ms.new);",
    )?;
    report.source_media += step(
        tx,
        "INSERT OR IGNORE INTO main.source_media
             (source_post_id, ordinal, blob_hash, mime, width, height, is_video,
              poster_hash, sensitive, meta_json)
         SELECT ms.new, s.ordinal, s.blob_hash, s.mime, s.width, s.height, s.is_video,
                s.poster_hash, s.sensitive, s.meta_json
         FROM src.source_media s
         JOIN temp.map_source ms ON ms.old = s.source_post_id
         JOIN temp.source_media_targets t ON t.source_post_id = ms.new",
    )?;
    report.saved_post_sources += step(
        tx,
        "INSERT OR IGNORE INTO main.saved_post_sources (post_id, source_post_id)
         SELECT pm.new, ms.new
         FROM src.saved_post_sources s
         JOIN temp.map_post pm ON pm.old = s.post_id
         JOIN temp.map_source ms ON ms.old = s.source_post_id",
    )?;

    report.tags += step(
        tx,
        "INSERT OR IGNORE INTO main.tags (name, display)
         SELECT name, display FROM src.tags",
    )?;
    tx.execute_batch(
        "INSERT INTO temp.map_tag
         SELECT s.id, m.id FROM src.tags s JOIN main.tags m ON m.name = s.name;",
    )?;
    step(
        tx,
        "INSERT OR IGNORE INTO main.artist_tags (author_id, tag_id)
         SELECT am.new, tm.new FROM src.artist_tags s
         JOIN temp.map_author am ON am.old = s.author_id
         JOIN temp.map_tag tm ON tm.old = s.tag_id",
    )?;
    step(
        tx,
        "INSERT OR IGNORE INTO main.post_tags (post_id, tag_id, origin)
         SELECT pm.new, tm.new, s.origin
         FROM src.post_tags s
         JOIN temp.map_post pm ON pm.old = s.post_id
         JOIN temp.map_tag tm ON tm.old = s.tag_id",
    )?;
    step(
        tx,
        "INSERT OR IGNORE INTO main.post_tag_removals (post_id, tag_id)
         SELECT pm.new, tm.new
         FROM src.post_tag_removals s
         JOIN temp.map_post pm ON pm.old = s.post_id
         JOIN temp.map_tag tm ON tm.old = s.tag_id",
    )?;

    report.media += step(tx,
        "INSERT OR IGNORE INTO main.media
             (post_id, ordinal, blob_hash, mime, width, height, is_video, poster_hash,
              sensitive, duplicate_indexed, meta_json)
         SELECT pm.new, s.ordinal, s.blob_hash, s.mime, s.width, s.height, s.is_video, s.poster_hash,
                s.sensitive, s.duplicate_indexed, s.meta_json
         FROM src.media s JOIN temp.map_post pm ON pm.old = s.post_id"
    )?;

    report.gallery_rows += step(tx,
        "INSERT OR IGNORE INTO main.media_merge_sources
             (post_id, ordinal, blob_hash, mime, width, height, is_video, poster_hash, sensitive, meta_json)
         SELECT pm.new, s.ordinal, s.blob_hash, s.mime, s.width, s.height, s.is_video, s.poster_hash,
                s.sensitive, s.meta_json
         FROM src.media_merge_sources s JOIN temp.map_post pm ON pm.old = s.post_id"
    )?;
    report.gallery_rows += step(
        tx,
        "INSERT OR IGNORE INTO main.media_merges
             (post_id, first_ordinal, last_ordinal, blob_hash, width, height)
         SELECT pm.new, s.first_ordinal, s.last_ordinal, s.blob_hash, s.width, s.height
         FROM src.media_merges s JOIN temp.map_post pm ON pm.old = s.post_id",
    )?;
    tx.execute_batch(
        "INSERT INTO temp.map_merge
         SELECT s.id, m.id FROM src.media_merges s
         JOIN temp.map_post sp ON sp.old = s.post_id
         JOIN main.media_merges m ON m.post_id = sp.new AND m.first_ordinal = s.first_ordinal;",
    )?;
    report.gallery_rows += step(
        tx,
        "INSERT OR IGNORE INTO main.media_merge_members (merge_id, source_ordinal)
         SELECT mm.new, s.source_ordinal
         FROM src.media_merge_members s JOIN temp.map_merge mm ON mm.old = s.merge_id",
    )?;
    report.gallery_rows += step(
        tx,
        "INSERT OR IGNORE INTO main.media_compressions
             (post_id, first_ordinal, blob_hash, width, height, poster_hash)
         SELECT pm.new, s.first_ordinal, s.blob_hash, s.width, s.height, s.poster_hash
         FROM src.media_compressions s JOIN temp.map_post pm ON pm.old = s.post_id",
    )?;
    report.gallery_rows += step(
        tx,
        "INSERT OR IGNORE INTO main.media_gallery_order
             (post_id, position, blob_hash, occurrence)
         SELECT pm.new, s.position, s.blob_hash, s.occurrence
         FROM src.media_gallery_order s JOIN temp.map_post pm ON pm.old = s.post_id",
    )?;
    report.gallery_rows += step(
        tx,
        "INSERT OR IGNORE INTO main.media_hidden_sources
             (post_id, blob_hash, occurrence)
         SELECT pm.new, s.blob_hash, s.occurrence
         FROM src.media_hidden_sources s JOIN temp.map_post pm ON pm.old = s.post_id",
    )?;

    // Content rules and the tagger catalog are machine settings, not history:
    // new rows arrive, existing ones keep the local copy.
    step(
        tx,
        "INSERT OR IGNORE INTO main.tag_aliases (from_tag, to_tag)
         SELECT from_tag, to_tag FROM src.tag_aliases",
    )?;
    step(
        tx,
        "INSERT OR IGNORE INTO main.tag_rules (tag, action, note)
         SELECT tag, action, note FROM src.tag_rules",
    )?;
    step(
        tx,
        "INSERT OR IGNORE INTO main.tag_character_names (name, character_tag_id, checked_at)
         SELECT name, character_tag_id, checked_at FROM src.tag_character_names",
    )?;
    step(
        tx,
        "INSERT OR IGNORE INTO main.tag_franchise_associations
             (character_tag_id, origin, franchise, wiki_title, checked_at)
         SELECT character_tag_id, origin, franchise, wiki_title, checked_at
         FROM src.tag_franchise_associations",
    )?;

    report.channels += step(tx,
        "INSERT OR IGNORE INTO main.channels
             (title, tg_id, enabled, paused, interval_minutes, posts_per_slot, active_from, active_to,
              tz, daily_cap, jitter_secs, artist_cooldown, nsfw_policy, min_media, blocked_tags,
              required_tags, parse_mode, template_name, template, attribution, tag_style, max_tags,
              silent, protect, include_source_tag, last_sent_at, next_due_at, consecutive_failures,
               created_at, alias, discovered, empty_alert_handled, shuffle_queue, adaptive_pacing)
         SELECT title, tg_id, enabled, paused, interval_minutes, posts_per_slot, active_from, active_to,
                tz, daily_cap, jitter_secs, artist_cooldown, nsfw_policy, min_media, blocked_tags,
                required_tags, parse_mode, template_name, template, attribution, tag_style, max_tags,
                silent, protect, include_source_tag, last_sent_at, next_due_at, consecutive_failures,
                 created_at, alias, discovered, empty_alert_handled, shuffle_queue, adaptive_pacing
         FROM src.channels"
    )?;
    // The channel is the same Telegram chat on both machines, so schedule state
    // follows whichever copy sent more recently.
    step(
        tx,
        "UPDATE main.channels AS m
         SET last_sent_at = s.last_sent_at, next_due_at = s.next_due_at,
             consecutive_failures = s.consecutive_failures
         FROM src.channels s
         WHERE m.tg_id = s.tg_id
           AND (m.last_sent_at IS NULL
                OR (s.last_sent_at IS NOT NULL AND s.last_sent_at > m.last_sent_at))",
    )?;
    tx.execute_batch(
        "INSERT INTO temp.map_channel
         SELECT s.id, m.id FROM src.channels s JOIN main.channels m ON m.tg_id = s.tg_id;",
    )?;

    report.queue += step(tx,
        "INSERT OR IGNORE INTO main.queue
             (post_id, channel_id, state, priority, pinned, attempts, last_error, sent_at,
              tg_message_ids, added_at, delivery_target, delivery_chat_id, delivery_username,
              unconfirmed_alert_handled)
         SELECT pm.new, cm.new,
                CASE s.state WHEN 'sending' THEN 'unknown' ELSE s.state END,
                s.priority, s.pinned, s.attempts, s.last_error, s.sent_at,
                s.tg_message_ids, s.added_at, s.delivery_target, s.delivery_chat_id, s.delivery_username,
                s.unconfirmed_alert_handled
         FROM src.queue s
         JOIN temp.map_post pm ON pm.old = s.post_id
         JOIN temp.map_channel cm ON cm.old = s.channel_id"
    )?;
    // A queue row already on the target keeps the target's state; only a stale
    // lease from the other machine is never worth keeping.
    step(
        tx,
        "UPDATE main.queue AS q SET lease_token = NULL, lease_at = NULL
         WHERE q.lease_token IS NOT NULL
           AND EXISTS (
             SELECT 1 FROM src.queue s
             JOIN temp.map_post pm ON pm.old = s.post_id
             JOIN temp.map_channel cm ON cm.old = s.channel_id
             WHERE q.post_id = pm.new AND q.channel_id = cm.new
               AND (s.state = 'sent' OR q.state = 'sent'))",
    )?;

    report.sends += step(
        tx,
        "INSERT INTO main.sends
             (channel_id, queue_id, post_id, sent_at, ok, tg_message_ids, caption, error,
              delivery_target, delivery_chat_id, delivery_username)
         SELECT cm.new,
                (SELECT q.id FROM main.queue q
                 WHERE q.post_id = pm.new AND q.channel_id = cm.new),
                pm.new, s.sent_at, s.ok, s.tg_message_ids, s.caption, s.error,
                s.delivery_target, s.delivery_chat_id, s.delivery_username
         FROM src.sends s
         JOIN temp.map_post pm ON pm.old = s.post_id
         JOIN temp.map_channel cm ON cm.old = s.channel_id
         WHERE s.post_id IS NOT NULL
           AND NOT EXISTS (
             SELECT 1 FROM main.sends m
             WHERE m.channel_id = cm.new AND m.post_id = pm.new AND m.sent_at = s.sent_at)",
    )?;

    report.mirrors += step(
        tx,
        "INSERT OR IGNORE INTO main.mirrors
             (post_id, sink, state, external_id, bytes, attempts, error, updated_at)
         SELECT pm.new, s.sink, s.state, s.external_id, s.bytes, s.attempts, s.error, s.updated_at
         FROM src.mirrors s JOIN temp.map_post pm ON pm.old = s.post_id",
    )?;

    report.dismissals += step(
        tx,
        "INSERT OR IGNORE INTO main.duplicate_dismissals (left_post_id, right_post_id)
         SELECT MIN(pm.new, pm2.new), MAX(pm.new, pm2.new)
         FROM src.duplicate_dismissals s
         JOIN temp.map_post pm ON pm.old = s.left_post_id
         JOIN temp.map_post pm2 ON pm2.old = s.right_post_id
         WHERE pm.new <> pm2.new",
    )?;

    report.watches += step(
        tx,
        "INSERT OR IGNORE INTO main.watched_sources
             (name, url, initial_batch, checkpoint, enabled, last_run_at, pixiv_baselined)
         SELECT name, url, initial_batch, checkpoint, enabled, last_run_at, pixiv_baselined
         FROM src.watched_sources",
    )?;
    // Watch state follows the copy that ran the watch most recently.
    step(
        tx,
        "UPDATE main.watched_sources AS m
         SET checkpoint = s.checkpoint, last_run_at = s.last_run_at, enabled = s.enabled,
             pixiv_baselined = MAX(m.pixiv_baselined, s.pixiv_baselined)
         FROM src.watched_sources s
         WHERE m.url = s.url
           AND (m.last_run_at IS NULL
                OR (s.last_run_at IS NOT NULL AND s.last_run_at > m.last_run_at))",
    )?;
    tx.execute_batch(
        "INSERT INTO temp.map_watch
         SELECT s.id, m.id FROM src.watched_sources s
         JOIN main.watched_sources m ON m.url = s.url;",
    )?;
    report.watched_items += step(
        tx,
        "INSERT OR IGNORE INTO main.watched_items
             (watch_id, source_id, url, published_at, handled, pixiv_missing_scans)
         SELECT wm.new, s.source_id, s.url, s.published_at, s.handled, s.pixiv_missing_scans
         FROM src.watched_items s JOIN temp.map_watch wm ON wm.old = s.watch_id",
    )?;
    step(
        tx,
        "UPDATE main.watched_items AS m SET handled = 1
         WHERE m.handled = 0
           AND EXISTS (
             SELECT 1 FROM src.watched_items s
             JOIN temp.map_watch wm ON wm.old = s.watch_id
             WHERE m.watch_id = wm.new AND m.source_id = s.source_id AND s.handled = 1)",
    )?;
    step(
        tx,
        "INSERT OR IGNORE INTO main.watched_pixiv_seen (watch_id, source_id)
         SELECT wm.new, s.source_id
         FROM src.watched_pixiv_seen s JOIN temp.map_watch wm ON wm.old = s.watch_id",
    )?;

    report.users += step(
        tx,
        "INSERT OR IGNORE INTO main.users
             (tg_id, username, first_name, role, perms, note, created_at, last_seen_at)
         SELECT tg_id, username, first_name, role, perms, note, created_at, last_seen_at
         FROM src.users",
    )?;
    report.usage_rows += step(
        tx,
        "INSERT INTO main.usage (tg_id, day, kind, count)
         SELECT tg_id, day, kind, count FROM src.usage
         WHERE true
         ON CONFLICT (tg_id, day, kind) DO UPDATE
         SET count = excluded.count WHERE excluded.count > main.usage.count",
    )?;

    merge_reputation(tx, &mut report)?;

    Ok(report)
}

/// Reputation subjects are per-post review decisions: copy them only for posts
/// the target has not already reviewed, then append the source's event ledger
/// and recompute balances from the running sum.
fn merge_reputation(tx: &Connection, report: &mut MergeReport) -> Result<()> {
    let candidates: Vec<(i64, i64)> = {
        let mut stmt = tx.prepare(
            "SELECT DISTINCT s.id, sp.post_id
             FROM src.reputation_subjects s
             JOIN src.reputation_posts sp ON sp.subject_id = s.id
             WHERE NOT EXISTS (
               SELECT 1 FROM main.reputation_posts mp
               JOIN temp.map_post pm ON pm.old = sp.post_id
               WHERE mp.post_id = pm.new)",
        )?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect::<std::result::Result<Vec<_>, _>>()?
    };
    for (subject, _post) in &candidates {
        tx.execute(
            "INSERT INTO main.reputation_subjects (reviewable, verdict_points, rediscovered)
             SELECT reviewable, verdict_points, rediscovered
             FROM src.reputation_subjects WHERE id = ?1",
            [subject],
        )?;
        tx.execute(
            "INSERT INTO temp.map_subject (old, new) VALUES (?1, last_insert_rowid())",
            [subject],
        )?;
    }
    report.reputation_subjects += candidates.len();

    step(
        tx,
        "INSERT OR IGNORE INTO main.reputation_posts (post_id, subject_id)
         SELECT pm.new, sm.new
         FROM src.reputation_posts sp
         JOIN temp.map_post pm ON pm.old = sp.post_id
         JOIN temp.map_subject sm ON sm.old = sp.subject_id",
    )?;
    step(
        tx,
        "INSERT OR IGNORE INTO main.reputation_keys (kind, identity, subject_id)
         SELECT k.kind, k.identity, sm.new
         FROM src.reputation_keys k JOIN temp.map_subject sm ON sm.old = k.subject_id",
    )?;
    step(
        tx,
        "INSERT OR IGNORE INTO main.reputation_suggestions (subject_id, user_id, review_member)
         SELECT sm.new, s.user_id, s.review_member
         FROM src.reputation_suggestions s JOIN temp.map_subject sm ON sm.old = s.subject_id",
    )?;
    step(
        tx,
        "INSERT INTO main.reputation_publications
             (subject_id, target, chat_id, username, message_id)
         SELECT sm.new, s.target, s.chat_id, s.username, s.message_id
         FROM src.reputation_publications s JOIN temp.map_subject sm ON sm.old = s.subject_id",
    )?;

    report.reputation_events += step(tx,
        "INSERT INTO main.reputation_events (user_id, delta, balance, reason, message_url, notification_claimed)
         SELECT s.user_id, s.delta, 0, s.reason, s.message_url, 1
         FROM src.reputation_events s"
    )?;
    // The balance column is a running sum per user; rewrite it for the users
    // the bundle touched so appended events continue the ledger.
    step(
        tx,
        "UPDATE main.reputation_events AS e
         SET balance = COALESCE((
             SELECT SUM(e2.delta) FROM main.reputation_events e2
             WHERE e2.user_id = e.user_id AND e2.id <= e.id), 0)
         WHERE e.user_id IN (SELECT DISTINCT user_id FROM src.reputation_events)",
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::migrate::migrate;

    fn conn() -> Connection {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        migrate(&mut conn).unwrap();
        conn
    }

    fn text(conn: &Connection, sql: &str) -> String {
        conn.query_row(sql, [], |row| row.get::<_, String>(0))
            .unwrap()
    }

    fn count(conn: &Connection, sql: &str) -> i64 {
        conn.query_row(sql, [], |row| row.get(0)).unwrap()
    }

    fn count_of(conn: &Connection, sql: &str, param: i64) -> i64 {
        conn.query_row(sql, [param], |row| row.get(0)).unwrap()
    }

    /// A minimal source archive: one overlapping post, one new post, a sent
    /// queue row, a watch, a user with reputation, and a usage counter.
    fn seed(conn: &Connection) {
        conn.execute_batch(
            "INSERT INTO blobs (hash, ext, bytes, created_at) VALUES
                ('aa11', 'png', 10, '2026-11-01T00:00:00Z'),
                ('bb22', 'png', 20, '2026-11-01T00:00:00Z');
             INSERT INTO authors (id, source, source_id, name, created_at) VALUES
                (1, 'pixiv', 'artist', 'Artist', '2026-11-01T00:00:00Z');
             INSERT INTO posts (id, source, source_id, author_id, title, state, imported_at, updated_at)
                VALUES (1, 'pixiv', '1', 1, 'Overlap', 'approved', '2026-11-01T00:00:00Z', '2026-11-01T00:00:00Z'),
                       (2, 'pixiv', '2', 1, 'New', 'approved', '2026-11-02T00:00:00Z', '2026-11-02T00:00:00Z');
             INSERT INTO media (post_id, ordinal, blob_hash, is_video) VALUES
                (1, 0, 'aa11', 0), (2, 0, 'bb22', 0);
             INSERT INTO tags (id, name) VALUES (1, 'overlap'), (2, 'fresh');
             INSERT INTO post_tags (post_id, tag_id, origin) VALUES (1, 1, 'source'), (2, 2, 'source');
             INSERT INTO channels (id, title, tg_id, created_at, last_sent_at)
                VALUES (7, 'Art', '-100123', '2026-11-01T00:00:00Z', '2026-11-05T10:00:00Z');
             INSERT INTO queue (id, post_id, channel_id, state, sent_at, added_at)
                VALUES (3, 1, 7, 'sent', '2026-11-05T10:00:00Z', '2026-11-03T00:00:00Z');
             INSERT INTO sends (channel_id, post_id, sent_at, ok, tg_message_ids)
                VALUES (7, 1, '2026-11-05T10:00:00Z', 1, '[41]');
             INSERT INTO watched_sources (id, name, url, initial_batch, checkpoint, last_run_at)
                VALUES (4, 'creator', 'https://www.pixiv.net/users/1', 10, '2026-11-05', '2026-11-06T00:00:00Z');
             INSERT INTO watched_items (watch_id, source_id, url, published_at, handled)
                VALUES (4, '99', 'https://www.pixiv.net/artworks/99', '2026-11-05T00:00:00Z', 1);
             INSERT INTO users (tg_id, username, role, created_at) VALUES (55, 'guest', 'guest', '2026-11-01T00:00:00Z');
             INSERT INTO usage (tg_id, day, kind, count) VALUES (55, '2026-11-05', 'import', 4);
             INSERT INTO reputation_subjects (id, reviewable, verdict_points) VALUES (9, 1, 10);
             INSERT INTO reputation_posts (post_id, subject_id) VALUES (2, 9);
             INSERT INTO reputation_suggestions (subject_id, user_id, review_member) VALUES (9, 55, 1);
             INSERT INTO reputation_events (user_id, delta, balance, reason)
                VALUES (55, 10, 10, 'approved suggestion');",
        )
        .unwrap();
    }

    /// The target archive: the overlapping post with a local edit, its own
    /// channel and user history, and a stale watch copy.
    fn seed_target(conn: &Connection) {
        conn.execute_batch(
            "INSERT INTO blobs (hash, ext, bytes, created_at) VALUES ('aa11', 'png', 10, '2026-10-01T00:00:00Z');
             INSERT INTO authors (id, source, source_id, name, created_at) VALUES (5, 'pixiv', 'artist', 'Artist', '2026-10-01T00:00:00Z');
             INSERT INTO posts (id, source, source_id, author_id, title, state, imported_at, updated_at)
                VALUES (100, 'pixiv', '1', 5, 'Overlap (edited)', 'approved', '2026-10-01T00:00:00Z', '2026-11-10T00:00:00Z');
             INSERT INTO media (post_id, ordinal, blob_hash, is_video) VALUES (100, 0, 'aa11', 0);
             INSERT INTO channels (id, title, tg_id, created_at, last_sent_at)
                VALUES (1, 'Art', '-100123', '2026-10-01T00:00:00Z', '2026-11-01T00:00:00Z');
             INSERT INTO watched_sources (id, name, url, initial_batch, checkpoint, last_run_at)
                VALUES (2, 'creator', 'https://www.pixiv.net/users/1', 10, '2026-10-01', '2026-11-01T00:00:00Z');
             INSERT INTO watched_items (watch_id, source_id, url, published_at, handled)
                VALUES (2, '99', 'https://www.pixiv.net/artworks/99', '2026-11-05T00:00:00Z', 0);
             INSERT INTO users (tg_id, username, role, created_at) VALUES (55, 'guest', 'guest', '2026-10-01T00:00:00Z');
             INSERT INTO usage (tg_id, day, kind, count) VALUES (55, '2026-11-05', 'import', 2);
             INSERT INTO reputation_events (user_id, delta, balance, reason)
                VALUES (55, 5, 5, 'approved suggestion');",
        )
        .unwrap();
    }

    #[test]
    fn artist_tags_follow_mapped_identity_on_progress_merge() {
        use crate::db::tags;

        let tmp = tempfile::tempdir().unwrap();
        let mut source = conn();
        seed(&source);
        crate::db::with_conn(&mut source, |conn| {
            tags::replace_artist_tags(conn, 1, "AI-generated")
        })
        .unwrap();
        let path = bundle(&mut source, tmp.path(), "artist-tags");

        let mut target = conn();
        seed_target(&target);
        crate::db::with_conn(&mut target, |conn| {
            tags::replace_artist_tags(conn, 100, "favorite")
        })
        .unwrap();
        merge_progress(&mut target, &path, false).unwrap();
        crate::db::with_conn(&mut target, |conn| {
            assert_eq!(tags::for_artist(conn, 5)?, ["ai_generated", "favorite"]);
            assert!(tags::for_post(conn, 100)?.contains(&tags::AI_GENERATED.into()));
            Ok(())
        })
        .unwrap();
    }

    /// Snapshot `source` into a bundle file with the markers the exporter
    /// writes, and return its path.
    fn bundle(source: &mut Connection, dir: &std::path::Path, id: &str) -> std::path::PathBuf {
        let path = dir.join("progress.sqlite");
        source
            .execute("VACUUM INTO ?1", [path.display().to_string()])
            .unwrap();
        let bundle = Connection::open(&path).unwrap();
        bundle.execute("DELETE FROM settings", []).unwrap();
        bundle
            .execute(
                "INSERT INTO settings (key, value) VALUES ('bundle.id', ?1), ('bundle.created_at', '2026-11-20T00:00:00Z')",
                [id],
            )
            .unwrap();
        drop(bundle);
        path
    }

    #[test]
    fn progress_bundles_keep_video_compression_posters() {
        let tmp = tempfile::tempdir().unwrap();
        let mut source = conn();
        seed(&source);
        source
            .execute_batch(
                "INSERT INTO blobs (hash, ext, bytes, created_at) VALUES
                     ('fitted-video', 'mp4', 12, '2026-11-01T00:00:00Z'),
                     ('video-poster', 'jpg', 4, '2026-11-01T00:00:00Z');
                 UPDATE media SET blob_hash = 'fitted-video', is_video = 1,
                     poster_hash = 'video-poster' WHERE post_id = 2;
                 INSERT INTO media_compressions
                     (post_id, first_ordinal, blob_hash, width, height, poster_hash)
                 VALUES (2, 0, 'fitted-video', 1280, 720, 'video-poster');",
            )
            .unwrap();
        let path = bundle(&mut source, tmp.path(), "video-poster-bundle");
        let mut target = conn();
        seed_target(&target);
        merge_progress(&mut target, &path, false).unwrap();
        assert_eq!(
            text(
                &target,
                "SELECT c.poster_hash FROM media_compressions c
                 JOIN posts p ON p.id = c.post_id WHERE p.source_id = '2'"
            ),
            "video-poster"
        );
        assert_eq!(
            text(&target, "SELECT ext FROM blobs WHERE hash = 'fitted-video'"),
            "mp4"
        );
        assert_eq!(
            count(
                &target,
                "SELECT COUNT(*) FROM blobs WHERE hash = 'video-poster'"
            ),
            1
        );
    }

    #[test]
    fn merges_new_rows_and_keeps_local_edits() {
        let tmp = tempfile::tempdir().unwrap();
        let mut source = conn();
        seed(&source);
        let path = bundle(&mut source, tmp.path(), "pr-test-1");

        let mut target = conn();
        seed_target(&target);
        let report = merge_progress(&mut target, &path, false).unwrap();

        assert_eq!(report.posts, 1, "the overlapping post is not re-inserted");
        assert_eq!(report.channels, 0);
        // The bundle's sent queue row arrives for the remapped pair.
        assert_eq!(report.queue, 1);
        assert_eq!(report.watches, 0);
        assert_eq!(report.users, 0);

        // The overlapping post keeps its local edit and id; the new post
        // arrives with remapped author and media.
        assert_eq!(
            text(&target, "SELECT title FROM posts WHERE source_id = '1'"),
            "Overlap (edited)"
        );
        let new_id: i64 = target
            .query_row("SELECT id FROM posts WHERE source_id = '2'", [], |r| {
                r.get(0)
            })
            .unwrap();
        let author_id: i64 = target
            .query_row("SELECT author_id FROM posts WHERE id = ?1", [new_id], |r| {
                r.get(0)
            })
            .unwrap();
        let author_name = text(
            &target,
            &format!("SELECT name FROM authors WHERE id = {author_id}"),
        );
        assert_eq!(author_name, "Artist");
        assert_eq!(
            count_of(
                &target,
                "SELECT COUNT(*) FROM media WHERE post_id = ?1 AND blob_hash = 'bb22'",
                new_id
            ),
            1
        );
        assert_eq!(
            count_of(
                &target,
                "SELECT COUNT(*) FROM post_tags pt JOIN tags t ON t.id = pt.tag_id WHERE pt.post_id = ?1 AND t.name = 'fresh'",
                new_id
            ),
            1
        );

        // The send history and the sent queue row survive the id remap.
        assert_eq!(
            count(
                &target,
                "SELECT COUNT(*) FROM sends s JOIN posts p ON p.id = s.post_id
                 JOIN channels c ON c.id = s.channel_id
                 WHERE p.source_id = '1' AND c.tg_id = '-100123' AND s.tg_message_ids = '[41]'"
            ),
            1
        );
        assert_eq!(
            count(
                &target,
                "SELECT COUNT(*) FROM queue q JOIN posts p ON p.id = q.post_id
                 JOIN channels c ON c.id = q.channel_id
                 WHERE p.source_id = '1' AND c.tg_id = '-100123' AND q.state = 'sent'"
            ),
            1
        );

        // Watch state follows the copy that ran more recently; the handled
        // item stays handled.
        assert_eq!(
            text(
                &target,
                "SELECT checkpoint FROM watched_sources WHERE url = 'https://www.pixiv.net/users/1'"
            ),
            "2026-11-05"
        );
        assert_eq!(
            text(
                &target,
                "SELECT CAST(handled AS TEXT) FROM watched_items wi
                 JOIN watched_sources w ON w.id = wi.watch_id
                 WHERE w.url = 'https://www.pixiv.net/users/1' AND wi.source_id = '99'"
            ),
            "1"
        );

        // Usage keeps the higher counter; reputation continues the ledger.
        assert_eq!(
            count(
                &target,
                "SELECT count FROM usage WHERE tg_id = 55 AND day = '2026-11-05' AND kind = 'import'"
            ),
            4
        );
        assert_eq!(
            count(
                &target,
                "SELECT balance FROM reputation_events WHERE user_id = 55 ORDER BY id DESC LIMIT 1"
            ),
            15
        );
        // The reviewed post carried its subject over; the appended events do
        // not re-notify the guest.
        assert_eq!(
            count(
                &target,
                "SELECT COUNT(*) FROM reputation_posts mp JOIN posts p ON p.id = mp.post_id WHERE p.source_id = '2'"
            ),
            1
        );
        assert_eq!(
            text(
                &target,
                "SELECT CAST(notification_claimed AS TEXT) FROM reputation_events WHERE user_id = 55 ORDER BY id DESC LIMIT 1"
            ),
            "1"
        );

        // Channel send state follows the newer copy.
        assert_eq!(
            text(
                &target,
                "SELECT last_sent_at FROM channels WHERE tg_id = '-100123'"
            ),
            "2026-11-05T10:00:00Z"
        );

        // Merging the same bundle again is refused, and nothing changed.
        let err = merge_progress(&mut target, &path, false).unwrap_err();
        assert!(err.to_string().contains("already merged"), "{err}");
    }

    #[test]
    fn merges_source_snapshots_and_their_links() {
        let tmp = tempfile::tempdir().unwrap();
        let mut source = conn();
        seed(&source);
        source
            .execute_batch(
                "INSERT INTO blobs (hash, ext, bytes, created_at) VALUES
                     ('source-video', 'mp4', 42, '2026-11-01T00:00:00Z'),
                     ('source-poster', 'jpg', 7, '2026-11-01T00:00:00Z');
                 INSERT INTO source_posts
                     (id, source, source_id, url, rating, title, description, tags_json, notes,
                      imported_at, updated_at, owns_media)
                 VALUES (70, 'pixiv', '99', 'https://www.pixiv.net/artworks/99', 'nsfw',
                         'Archive only', 'raw capture', '[\"solo\"]', 'raw note',
                         '2026-11-01T00:00:00Z', '2026-11-01T00:00:00Z', 1);
                 INSERT INTO source_media
                     (source_post_id, ordinal, blob_hash, is_video, poster_hash, sensitive)
                 VALUES (70, 0, 'source-video', 1, 'source-poster', 0);
                 INSERT INTO saved_post_sources (post_id, source_post_id) VALUES (2, 70);",
            )
            .unwrap();
        let path = bundle(&mut source, tmp.path(), "pr-source");

        let mut target = conn();
        seed_target(&target);
        let report = merge_progress(&mut target, &path, false).unwrap();
        assert_eq!(report.source_posts, 1);
        assert_eq!(report.source_media, 1);
        assert_eq!(report.saved_post_sources, 1);

        let source_id: i64 = target
            .query_row(
                "SELECT id FROM source_posts WHERE source = 'pixiv' AND source_id = '99'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            text(
                &target,
                "SELECT title FROM source_posts WHERE source_id = '99'"
            ),
            "Archive only"
        );
        assert_eq!(
            text(
                &target,
                &format!(
                    "SELECT CAST(owns_media AS TEXT) FROM source_posts WHERE id = {source_id}"
                )
            ),
            "1"
        );
        assert_eq!(
            count_of(
                &target,
                "SELECT COUNT(*) FROM source_media
                 WHERE source_post_id = ?1 AND blob_hash = 'source-video' AND poster_hash = 'source-poster'",
                source_id
            ),
            1
        );
        // The link is remapped from the bundle's post id to the target's saved
        // post, and the snapshot's media is known to the media export.
        assert_eq!(
            count_of(
                &target,
                "SELECT COUNT(*) FROM saved_post_sources l
                 JOIN posts p ON p.id = l.post_id
                 WHERE l.source_post_id = ?1 AND p.source_id = '2'",
                source_id
            ),
            1
        );
        let referenced = referenced_blobs(&target).unwrap();
        assert!(referenced.contains(&("source-video".to_owned(), "mp4".to_owned())));
        assert!(referenced.contains(&("source-poster".to_owned(), "jpg".to_owned())));
    }

    #[test]
    fn supplements_a_legacy_source_with_an_independent_snapshot() {
        let tmp = tempfile::tempdir().unwrap();
        let mut source = conn();
        seed(&source);
        source
            .execute_batch(
                "INSERT INTO blobs (hash, ext, bytes, created_at)
                     VALUES ('snap', 'png', 7, '2026-11-01T00:00:00Z');
                 INSERT INTO source_posts
                     (id, source, source_id, rating, title, notes, tags_json,
                      imported_at, updated_at, owns_media)
                 VALUES (71, 'pixiv', '1', 'nsfw', 'Bundle title', 'bundle note', '[\"bundle\"]',
                         '2026-11-01T00:00:00Z', '2026-11-01T00:00:00Z', 1);
                 INSERT INTO source_media (source_post_id, ordinal, blob_hash, is_video, sensitive)
                 VALUES (71, 0, 'snap', 0, 0);
                 INSERT INTO saved_post_sources (post_id, source_post_id) VALUES (1, 71);",
            )
            .unwrap();
        let path = bundle(&mut source, tmp.path(), "pr-source-supplement");

        // The target only has the compatibility copy: no independent media,
        // metadata flagged as migrated, and a local title edit.
        let mut target = conn();
        seed_target(&target);
        target
            .execute_batch(
                "INSERT INTO source_posts
                     (id, source, source_id, rating, title, tags_json, metadata_legacy,
                      imported_at, updated_at, owns_media)
                 VALUES (40, 'pixiv', '1', 'sfw', 'Local title', '[\"local\"]', 1,
                         '2026-10-01T00:00:00Z', '2026-11-10T00:00:00Z', 0);
                 INSERT INTO saved_post_sources (post_id, source_post_id) VALUES (100, 40);",
            )
            .unwrap();
        let report = merge_progress(&mut target, &path, false).unwrap();
        assert_eq!(report.source_posts, 0, "the source matches by natural key");
        assert_eq!(report.source_media, 1);
        assert_eq!(report.saved_post_sources, 0, "the link already exists");

        assert_eq!(
            text(&target, "SELECT title FROM source_posts WHERE id = 40"),
            "Local title",
            "local metadata wins"
        );
        assert_eq!(
            text(&target, "SELECT tags_json FROM source_posts WHERE id = 40"),
            "[\"local\"]"
        );
        assert_eq!(
            text(&target, "SELECT notes FROM source_posts WHERE id = 40"),
            "bundle note",
            "a blank local field is filled from the snapshot"
        );
        assert_eq!(
            text(
                &target,
                "SELECT CAST(owns_media AS TEXT) FROM source_posts WHERE id = 40"
            ),
            "1",
            "the supplemented source now owns its independent capture"
        );
        assert_eq!(
            text(
                &target,
                "SELECT CAST(metadata_legacy AS TEXT) FROM source_posts WHERE id = 40"
            ),
            "1",
            "local provenance is not rewritten by a merge"
        );
        assert_eq!(
            count_of(
                &target,
                "SELECT COUNT(*) FROM source_media WHERE source_post_id = ?1 AND blob_hash = 'snap'",
                40
            ),
            1
        );
    }

    #[test]
    fn dry_run_reports_without_writing() {
        let tmp = tempfile::tempdir().unwrap();
        let mut source = conn();
        seed(&source);
        let path = bundle(&mut source, tmp.path(), "pr-test-dry");

        let mut target = conn();
        seed_target(&target);
        let before = count(&target, "SELECT COUNT(*) FROM posts");
        let report = merge_progress(&mut target, &path, true).unwrap();
        assert_eq!(report.posts, 1);
        assert_eq!(
            count(&target, "SELECT COUNT(*) FROM posts"),
            before,
            "a dry run must not write"
        );
        // The refusal marker is not recorded either, so a real merge after a
        // dry run still works.
        merge_progress(&mut target, &path, false).unwrap();
    }

    #[test]
    fn refuses_mismatched_schemas_and_non_bundles() {
        let tmp = tempfile::tempdir().unwrap();
        let mut source = conn();
        seed(&source);
        let path = bundle(&mut source, tmp.path(), "pr-test-schema");
        {
            let raw = Connection::open(&path).unwrap();
            raw.pragma_update(None, "user_version", 1).unwrap();
        }

        let mut target = conn();
        let err = merge_progress(&mut target, &path, false).unwrap_err();
        assert!(err.to_string().contains("schema"), "{err}");

        let empty = tmp.path().join("empty.sqlite");
        Connection::open(&empty).unwrap();
        let err = merge_progress(&mut target, &empty, false).unwrap_err();
        assert!(err.to_string().contains("progress bundle"), "{err}");
    }

    #[test]
    fn stale_leases_never_survive_a_merge() {
        let tmp = tempfile::tempdir().unwrap();
        let mut source = conn();
        seed(&source);
        source
            .execute(
                "UPDATE queue SET state = 'sending', lease_token = 'tok', lease_at = '2026-11-05T10:00:00Z'",
                [],
            )
            .unwrap();
        let path = bundle(&mut source, tmp.path(), "pr-test-lease");

        let mut target = conn();
        let report = merge_progress(&mut target, &path, false).unwrap();
        assert_eq!(report.queue, 1);
        let state = text(
            &target,
            "SELECT q.state FROM queue q JOIN posts p ON p.id = q.post_id WHERE p.source_id = '1'",
        );
        assert_eq!(state, "unknown");
        assert_eq!(
            count(
                &target,
                "SELECT COUNT(*) FROM queue WHERE lease_token IS NOT NULL"
            ),
            0,
            "a lease from another machine is meaningless here"
        );
    }
}
