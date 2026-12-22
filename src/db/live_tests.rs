//! Live smoke tests for the PostgreSQL and MySQL backends.
//!
//! They are skipped unless the matching environment variable names a disposable
//! database (the schema is created there and test rows are left behind):
//!
//! ```bash
//! createdb nujijushi_test
//! NUJIJUSHI_TEST_POSTGRES_URL=postgres:///nujijushi_test cargo test --lib live_tests
//! mysql -e 'CREATE DATABASE nujijushi_test CHARACTER SET utf8mb4'
//! NUJIJUSHI_TEST_MYSQL_URL=mysql://root@127.0.0.1/nujijushi_test cargo test --lib live_tests
//! ```
//!
//! Set `NUJIJUSHI_REQUIRE_LIVE_DB` to a comma-separated list of backend names
//! (`postgres`, `mysql`) to fail instead of skipping when that backend's URL is
//! missing. CI sets it so a misconfigured live database job cannot pass empty.
//!
//! They are the only automated check that the dialect translator produces SQL a
//! real server accepts, so run them whenever a query changes.

use std::path::Path;
use std::sync::{Mutex, MutexGuard, mpsc};
use std::time::Duration;

use crate::config::{Config, DatabaseUrl};
use crate::db::sql::params;
use crate::db::{
    archive, artists, browse, channels, cleanup, duplicates, jobs, media_merges, migrate, mirrors,
    posts, prune, queue, queue_alerts, source_posts, sql, tag_suggestions, tags, usage, watches,
};
use crate::error::{Error, Result};
use crate::model::Channel;
use crate::source::{NormalizedPost, PostAuthor};

use super::Db;

static LIVE_DATABASE_TESTS: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    LIVE_DATABASE_TESTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn live_url(env: &str, backend: &str) -> Option<String> {
    let url = std::env::var(env)
        .ok()
        .map(|url| url.trim().to_string())
        .filter(|url| !url.is_empty());
    if url.is_none()
        && std::env::var("NUJIJUSHI_REQUIRE_LIVE_DB").is_ok_and(|required| {
            required
                .split(',')
                .any(|name| name.trim().eq_ignore_ascii_case(backend))
        })
    {
        panic!("{env} must be set when NUJIJUSHI_REQUIRE_LIVE_DB requires {backend}");
    }
    url
}

fn open_backend(url: &str) -> sql::Backend {
    let target = DatabaseUrl::parse(url, Path::new("/tmp")).expect("valid database URL");
    match target {
        DatabaseUrl::Postgres(url) => sql::Backend::postgres(&url),
        DatabaseUrl::MySql(url) => sql::Backend::mysql(&url),
        DatabaseUrl::Sqlite(_) => panic!("expected a server database URL"),
    }
    .expect("connect to the live test database")
}

fn disposable(env: &str, backend: &str) -> Option<Db> {
    let url = live_url(env, backend)?;
    let mut backend = open_backend(&url);
    migrate::tests::check_server_migrations(&mut backend).expect("upgrade the seeded baseline");
    let target = DatabaseUrl::parse(&url, Path::new("/tmp")).expect("valid database URL");
    Some(Db::from_backend(backend, target.label()).expect("open and migrate the test database"))
}

fn assert_migrations_serialize(url: &str, head: i64) {
    let mut holder = open_backend(url);
    let mut contender = open_backend(url);
    let (held_tx, held_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let holder_thread = std::thread::spawn(move || {
        migrate::with_server_migration_lock_for_test(&mut holder, || {
            held_tx.send(()).unwrap();
            release_rx
                .recv_timeout(Duration::from_secs(15))
                .expect("release the test migration lock");
        })
    });
    held_rx
        .recv_timeout(Duration::from_secs(15))
        .expect("the first connection acquires the migration lock");

    let (started_tx, started_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    let contender_thread = std::thread::spawn(move || {
        started_tx.send(()).unwrap();
        let result = migrate::migrate_server(&mut contender);
        done_tx.send(result).unwrap();
    });
    started_rx
        .recv_timeout(Duration::from_secs(15))
        .expect("the contender thread starts");
    match done_rx.recv_timeout(Duration::from_millis(400)) {
        Err(mpsc::RecvTimeoutError::Timeout) => {}
        Ok(result) => {
            let _ = release_tx.send(());
            let _ = holder_thread.join();
            let _ = contender_thread.join();
            panic!("a concurrent migration bypassed the held schema lock: {result:?}");
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            let _ = release_tx.send(());
            let _ = holder_thread.join();
            panic!("the contender exited without reporting a migration result");
        }
    }
    release_tx.send(()).expect("release the migration lock");
    holder_thread
        .join()
        .expect("the holder thread did not panic")
        .expect("the holder releases the migration lock");
    let version = done_rx
        .recv_timeout(Duration::from_secs(15))
        .expect("the contender finishes after the lock is released")
        .expect("the contender migration succeeds");
    contender_thread
        .join()
        .expect("the contender thread did not panic");
    assert_eq!(version, head);
}

fn unique() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

fn smoke(db: &Db, backend: &str) {
    assert!(
        db.schema_version().unwrap() >= 18,
        "{backend} schema version"
    );

    // `settings.key` is a reserved word on MySQL: the helpers quote it.
    let setting = format!("test.setting.{}", unique());
    db.set_setting(&setting, "one").unwrap();
    db.set_setting(&setting, "two").unwrap();
    assert_eq!(db.setting(&setting).unwrap().as_deref(), Some("two"));

    let suffix = unique();
    let channel = Channel::new(format!("Db test {suffix}"), format!("@dbtest{suffix}"));
    let channel_id = db.with(|conn| channels::insert(conn, &channel)).unwrap();
    assert!(
        db.with(|conn| channels::list(conn))
            .unwrap()
            .iter()
            .any(|channel| channel.id == channel_id),
        "{backend} channel round trip"
    );

    // `usage` is a reserved word on MySQL; this also covers the upsert rewrite.
    db.with(|conn| usage::bump(conn, 9001, "import", 5))
        .unwrap();
    db.with(|conn| usage::refund(conn, 9001, "import")).unwrap();
    assert!(db.with(|conn| usage::count(conn, 9001, "import")).unwrap() <= 1);

    // `media.sensitive` is a reserved word on MySQL; the post upsert also reads
    // the new id back (RETURNING or LAST_INSERT_ID()).
    let mut post = NormalizedPost::new("local", format!("db-smoke-{suffix}"));
    post.title = Some("Smoke post".into());
    post.author = Some(PostAuthor {
        source_id: format!("author-{suffix}"),
        name: Some("Smoke".into()),
        handle: None,
        url: None,
    });
    let media = vec![posts::NewMedia {
        blob_hash: format!("db-smoke-{suffix}"),
        ext: "png".into(),
        mime: Some("image/png".into()),
        width: Some(4),
        height: Some(4),
        bytes: 12,
        is_video: false,
        poster_hash: None,
        sensitive: true,
        meta_json: None,
    }];
    let (post_id, created) = db.with(|conn| posts::upsert(conn, &post, &media)).unwrap();
    assert!(created, "{backend} first upsert creates the post");
    let stored = db.with(|conn| posts::get(conn, post_id)).unwrap();
    assert_eq!(stored.media.len(), 1);
    assert!(stored.media[0].sensitive, "{backend} sensitive column");

    // The two views use a surrogate `id` instead of SQLite's rowid, and
    // MAX(CASE …) instead of MAX(boolean).
    db.with(|conn| tags::add_manual(conn, post_id, &["smoke_tag".to_string()]))
        .unwrap();
    let provenance = db.with(|conn| tags::provenance(conn, post_id)).unwrap();
    assert!(
        provenance
            .iter()
            .any(|tag| tag.name == "smoke_tag" && tag.manual),
        "{backend} tag views"
    );
    db.with(|conn| {
        tags::replace_artist_tags(conn, post_id, "AI-generated")?;
        assert!(tags::provenance(conn, post_id)?.iter().any(|tag| {
            tag.name == tags::AI_GENERATED && tag.artist && !tag.manual && !tag.source
        }));
        assert!(browse::ai_generated(conn, &[post_id])?.contains(&post_id));
        assert_eq!(tags::card_tags(conn, &[post_id])?[0].1, tags::AI_GENERATED);
        let filter = posts::PostFilter {
            author_id: Some(stored.author.as_ref().expect("imported artist").id),
            ai_generated: Some(true),
            ..Default::default()
        };
        assert_eq!(posts::count_cards(conn, &filter)?, 1);
        tags::replace_artist_tags(conn, post_id, "")?;
        Ok(())
    })
    .unwrap();

    let outcome = db.with(|conn| -> Result<()> {
        queue::enqueue(conn, post_id, channel_id, 0)?;
        let candidates = queue::candidates(conn, channel_id)?;
        let item = candidates
            .first()
            .ok_or_else(|| Error::other("the queued post is not a candidate"))?;
        let keyed = queue::candidates_by_artist(conn, channel_id)?;
        assert_eq!(keyed[0].0.id, item.id);
        assert_eq!(keyed[0].1, stored.author.as_ref().map(|author| author.id));
        assert_eq!(queue::last_sent_artist(conn, channel_id)?, None);
        queue::log_send(
            conn,
            queue::SendRecord {
                channel_id,
                queue_id: item.id,
                post_id,
                ok: true,
                message_ids: Some("1"),
                caption: Some("smoke"),
                error: None,
                destination: Some(queue::DeliveryDestination {
                    target: "@dbtest",
                    chat_id: Some(1),
                    username: Some("dbtest"),
                }),
            },
        )?;
        // SUM(CASE WHEN …) over the audit log, with epoch comparison.
        let since = chrono::Utc::now() - chrono::Duration::days(1);
        let stats = queue::send_stats_since(conn, channel_id, since)?;
        assert_eq!(stats.sent, 1, "{backend} send stats");
        assert_eq!(stats.failed, 0);

        // COUNT(CASE WHEN …) used to be COUNT(*) FILTER (WHERE …).
        assert_progress(conn, backend)?;

        // `jobs::related` covers integer-like payloads, JSON payload fields,
        // placeholder lists and the timestamp comparisons.
        jobs::create(
            conn,
            crate::jobs::KIND_PUBLISH_CHANNEL,
            &channel_id.to_string(),
            0,
        )?;
        jobs::create(
            conn,
            crate::jobs::KIND_IMPORT_QUEUE,
            &format!("{{\"channel_id\": {channel_id}}}"),
            0,
        )?;
        jobs::create(
            conn,
            crate::jobs::KIND_IMPORT,
            "https://example.com/folder",
            0,
        )?;
        let jobs = jobs::list(conn, 10)?;
        let related = jobs::related(conn, &jobs)?;
        assert!(!related.is_empty(), "{backend} job relations");
        assert!(
            !jobs::channel_publish_activity(conn, channel_id)
                .expect("channel publish activity query")
                .is_empty()
        );
        assert!(
            !queue::delivery_links(conn, post_id)
                .expect("delivery links query")
                .is_empty()
        );

        // Post text edits: portable "did this change" test and title update.
        posts::edit_text(conn, post_id, Some("smoke post"), None)?;
        posts::upsert(conn, &post, &media)?;
        assert_eq!(
            posts::get(conn, post_id)?.title.as_deref(),
            Some("smoke post"),
            "{backend} case-only title edit survives re-import"
        );

        // Mirror bookkeeping: row-value ledger matches, IN lists, CTEs, scoped
        // LIMIT subqueries and the julianday rewrite.
        let sink = "local";
        let key = format!("keys/{suffix}.png");
        let hash = format!("db-smoke-{suffix}");
        assert!(mirrors::enqueue(conn, post_id, sink)?);
        mirrors::record_files(
            conn,
            post_id,
            sink,
            &[archive::PlannedFile {
                role: "published",
                blob_hash: &hash,
                object_key: &key,
                bytes: 12,
                uploaded: true,
            }],
        )?;
        assert_eq!(mirrors::summary(conn)?.len(), 1, "{backend} mirror summary");
        assert_eq!(
            mirrors::copies_of_hash(conn, &hash, &[sink])?.len(),
            1,
            "{backend} copies_of_hash"
        );
        assert!(
            mirrors::recorded_hashes(conn, &[&hash], &[sink])?.contains(&hash),
            "{backend} recorded_hashes"
        );
        assert!(!mirrors::pending_at(conn, None, 10, chrono::Utc::now())?.is_empty());
        assert!(!mirrors::pending_at(conn, Some(sink), 10, chrono::Utc::now())?.is_empty());
        conn.execute(
            "UPDATE mirrors SET state = 'done' WHERE post_id = ?1 AND sink = ?2",
            params![post_id, sink],
        )?;
        assert_eq!(
            mirrors::refresh_target_count(conn, Some(sink), None, 10)?,
            1,
            "{backend} refresh target count"
        );
        assert_eq!(
            mirrors::requeue_done_scoped(conn, Some(sink), None, 10)?,
            1,
            "{backend} scoped requeue"
        );
        mirrors::backfill_targets(conn, &[sink], &[sink], None, 10)?;
        mirrors::backfill_targets(conn, &[], &[], Some(post_id), 10)?;

        // Archive/reclaim paths: tuple IN lists, idempotent marks and the
        // lean batch loader's archive and per-sink ledger snapshots.
        let file = prune::FileKey {
            role: "published".to_string(),
            hash: hash.clone(),
            key: key.clone(),
        };
        assert_eq!(
            prune::mark_archived(conn, post_id, std::slice::from_ref(&file))?,
            1
        );
        assert_eq!(
            prune::mark_archived(conn, post_id, std::slice::from_ref(&file))?,
            0
        );
        let batch = super::prune_batch::load(conn, &[post_id])?;
        let input = &batch[&post_id];
        let post = media_merges::outgoing_post(conn, post_id)?;
        assert_eq!(input.archive, archive::blobs(conn, post_id, &post.media)?);
        let [(ledger_sink, row)] = input.ledgers.as_slice() else {
            panic!("expected one ledger row for {backend}");
        };
        assert_eq!(ledger_sink, sink);
        assert_eq!(row.object_key, key);
        assert!(row.archived_at.is_some());
        assert_eq!(prune::clear_archived(conn, post_id, &[file])?, 1);
        assert_eq!(
            prune::done_without_ledger(conn, &[post_id], &[sink.to_string()])?,
            0,
            "{backend} ledger coverage"
        );
        let cutoff = chrono::Utc::now() - chrono::Duration::days(30);
        prune::candidates(conn, cutoff, 10)?;
        cleanup::candidates(conn, cutoff)?;
        mirrors::remove_files(conn, sink, &[(post_id, "published", &hash, &key)])?;

        // Orphan scan uses `AND col NOT IN (…)` fragments and an empty list.
        media_merges::projected_orphan_blobs(conn, &[post_id])?;
        media_merges::projected_orphan_blobs(conn, &[])?;
        media_merges::orphan_blob_totals(conn)?;

        // Watches: UPDATE then SELECT (no UPDATE … RETURNING on MySQL).
        let watch_url = format!("https://example.com/watch/{suffix}");
        assert!(watches::create(conn, "Smoke watch", &watch_url, 3)?);
        let watch = watches::list(conn)?
            .into_iter()
            .find(|watch| watch.url == watch_url)
            .ok_or_else(|| Error::other("watch missing from list"))?;
        watches::start_check(conn, watch.id, chrono::Utc::now())?;

        // Character cache: conditional upsert (SQLite/PostgreSQL) and the
        // read-then-write branch (MySQL).
        tag_suggestions::cache_character_id(conn, "smoke_character", Some(42))?;
        tag_suggestions::cache_character_id(conn, "smoke_character", None)?;

        // Alert claim: SELECT then conditional UPDATE, no UPDATE … RETURNING.
        let queue_id: i64 = {
            let item = queue::candidates(conn, channel_id)?
                .into_iter()
                .next()
                .ok_or_else(|| Error::other("queued item disappeared"))?;
            queue::mark_uncertain(conn, item.id, "smoke uncertainty", None, None)?;
            item.id
        };
        assert!(
            queue_alerts::pending(conn)?
                .iter()
                .any(|candidate| matches!(
                    candidate,
                    queue_alerts::Candidate::Unconfirmed(id) if *id == queue_id
                )),
            "{backend} unconfirmed alert candidate"
        );
        assert!(
            queue_alerts::claim(conn, queue_alerts::Candidate::Unconfirmed(queue_id))?.is_some(),
            "{backend} alert claim"
        );

        // An empty exclusion set protects every reference, while a pruned
        // post's own blob is only protected if another post references it.
        let hash = format!("db-smoke-{suffix}");
        assert!(
            prune::protected_hashes(conn, &[])?.contains(&hash),
            "{backend} empty exclusion list"
        );
        assert!(
            !prune::protected_hashes(conn, &[post_id])?.contains(&hash),
            "{backend} pruned post excluded"
        );
        let duplicate = NormalizedPost::new("local", format!("second-{suffix}"));
        let (duplicate_id, _) = posts::upsert(conn, &duplicate, &media)?;
        assert!(duplicates::pairs(conn, 0)?.contains(&(post_id, duplicate_id)));
        assert!(duplicates::evidence(conn, post_id, duplicate_id)?[0].exact);
        assert!(duplicates::dismiss(conn, post_id, duplicate_id)?);
        assert!(!duplicates::dismiss(conn, post_id, duplicate_id)?);
        Ok(())
    });
    outcome.unwrap();

    let home = tempfile::tempdir().unwrap();
    let mut cfg = Config::load_from_home(home.path().into()).unwrap();
    db.with(|conn| assert_source_archiving(conn, &mut cfg, &suffix, media[0].clone()))
        .unwrap();
    db.with(|conn| assert_artist_archive(conn, &mut cfg, post_id, &suffix))
        .unwrap();
}

fn assert_artist_archive(
    conn: &mut sql::Connection<'_>,
    cfg: &mut Config,
    saved_id: i64,
    suffix: &str,
) -> Result<()> {
    let author = posts::get(conn, saved_id)?.author.expect("imported artist");
    let artist = artists::get(conn, author.id)?;
    assert_eq!(artist.source_id, author.source_id);
    let linked_id = source_posts::for_saved_post(conn, saved_id)?[0];

    cfg.create_saved_post = false;
    let mut independent = NormalizedPost::new("local", format!("artist-source-{suffix}"));
    independent.author = Some(PostAuthor {
        source_id: artist.source_id.clone(),
        name: artist.name.clone(),
        handle: None,
        url: None,
    });
    let standalone_id = posts::store_import(conn, &independent, &[], None, false, cfg)?
        .source_post_id
        .expect("standalone source ID");
    for (variant, source, source_id) in [
        ("source-case", "LOCAL", artist.source_id.clone()),
        (
            "author-case",
            "local",
            artist.source_id.to_ascii_uppercase(),
        ),
        ("platform", "twitter", artist.source_id.clone()),
    ] {
        independent.source = source.into();
        independent.source_id = format!("unrelated-{variant}-{suffix}");
        independent.author.as_mut().unwrap().source_id = source_id;
        posts::store_import(conn, &independent, &[], None, false, cfg)?;
    }

    let accounts = artists::accounts(conn, &artist)?;
    assert_eq!(accounts.len(), 1, "standalone account list");
    let first = artists::sources_in(conn, &accounts, None, 1)?;
    assert_eq!(first[0].id, standalone_id);
    assert_eq!(first[0].source, artist.source);
    assert_eq!(first[0].saved_post_id, None);
    let remaining = artists::sources_in(conn, &accounts, Some(first[0].id), 2)?;
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].id, linked_id);
    assert_eq!(remaining[0].saved_post_id, Some(saved_id));
    let filter = posts::PostFilter {
        author_id: Some(artist.id),
        limit: 2,
        ..Default::default()
    };
    let cards = posts::cards_before(conn, &filter, None)?;
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].id, saved_id);

    // A second account on another platform joins the group, contributes its
    // saved post and source record, and leaves cleanly on unlink.
    let mut second = NormalizedPost::new("twitter", format!("artist-second-{suffix}"));
    let second_name = format!("Smoke Second {suffix}");
    second.author = Some(PostAuthor {
        source_id: format!("artist-second-{suffix}"),
        name: Some(second_name.clone()),
        handle: None,
        url: None,
    });
    let (second_post, _) = posts::upsert(conn, &second, &[])?;
    let second_author = posts::get(conn, second_post)?
        .author
        .expect("second artist");
    assert_eq!(
        artists::search_accounts(conn, &artist, &second_name)?.len(),
        1
    );
    tags::replace_artist_tags_for_author(conn, artist.id, "shared, inks")?;
    tags::replace_artist_tags(conn, second_post, "paint, shared")?;
    artists::link_account(conn, artist.id, second_author.id)?;
    let mut inherited = tags::for_post(conn, second_post)?;
    inherited.sort();
    assert_eq!(inherited, ["inks", "paint", "shared"]);
    assert_eq!(tags::for_artist(conn, artist.id)?, inherited);
    let combined = artists::accounts(conn, &artist)?;
    assert_eq!(combined.len(), 2, "linked accounts");
    let grouped_saved = artists::saved(conn, &combined, None, 10)?;
    assert_eq!(grouped_saved.len(), 2);
    let grouped_sources = artists::sources_in(conn, &combined, None, 10)?;
    assert_eq!(
        grouped_sources.len(),
        3,
        "grouped records: primary linked + standalone + second account"
    );
    tags::replace_artist_tags(conn, second_post, "palette")?;
    artists::unlink_account(conn, artist.id, second_author.id)?;
    assert_eq!(tags::for_artist(conn, artist.id)?, ["palette"]);
    assert_eq!(tags::for_artist(conn, second_author.id)?, ["palette"]);
    assert_eq!(artists::accounts(conn, &artist)?.len(), 1);
    assert_eq!(artists::saved(conn, &accounts, None, 10)?.len(), 1);
    let left = conn.query_row("SELECT COUNT(*) FROM artist_groups", [], |row| {
        row.get::<_, i64>(0)
    })?;
    assert_eq!(left, 0, "the dissolved group is removed");

    // A watch owned by the artist account pages the index, pauses as a set,
    // and detaches without touching the feed itself.
    let watch_url = format!("https://x.com/smoke-artist-{suffix}/media");
    assert!(watches::create_with_author(
        conn,
        "Smoke artist watch",
        &watch_url,
        10,
        Some(artist.id)
    )?);
    let owned = watches::list(conn)?
        .into_iter()
        .find(|watch| watch.url == watch_url)
        .expect("stored watch");
    assert_eq!(owned.author_id, Some(artist.id));
    let smoke = || artists::ArtistIndexFilter {
        search: "Smoke".into(),
        ..Default::default()
    };
    let indexed = |conn: &sql::Connection<'_>| -> Result<_> {
        Ok(artists::index(conn, &smoke(), None, 60)?
            .into_iter()
            .find(|row| row.id == artist.id)
            .expect("indexed artist"))
    };
    let row = indexed(conn)?;
    assert_eq!(row.saved, 1);
    assert_eq!(row.source_records, 2);
    assert_eq!(row.watches, 1);
    assert_eq!(row.watch_state, "active");
    assert_eq!(
        watches::set_enabled_for_authors(conn, &[artist.id], false)?,
        1
    );
    assert_eq!(indexed(conn)?.watch_state, "paused");

    // The index cursor pages accounts newest first. The fixture seeds several
    // other "Smoke"-named accounts (the exact-identity variants), so the row
    // after the cursor only has to be strictly older than the cursor.
    let newest = artists::index(conn, &smoke(), None, 1)?;
    assert_eq!(newest[0].id, second_author.id);
    let older = artists::index(conn, &smoke(), Some(second_author.id), 1)?;
    assert!(!older.is_empty(), "a page remains after the newest account");
    assert!(
        older[0].id < second_author.id,
        "cursor pages older accounts"
    );

    watches::set_author(conn, owned.id, None)?;
    conn.execute(
        "INSERT INTO watched_sources (name, url, initial_batch)
         VALUES (?1, ?2, 10)",
        params![
            format!("Unassigned watch {suffix}"),
            format!("https://x.com/unassigned-{suffix}/media")
        ],
    )?;
    let unassigned = watches::unassigned(conn)?;
    assert!(unassigned.iter().any(|watch| watch.id == owned.id));
    assert!(
        unassigned
            .iter()
            .any(|watch| watch.url.ends_with(&format!("unassigned-{suffix}/media")))
    );
    let row = indexed(conn)?;
    assert_eq!(row.watches, 0);
    assert_eq!(row.watch_state, "none");
    Ok(())
}

fn assert_source_archiving(
    conn: &mut sql::Connection<'_>,
    cfg: &mut Config,
    suffix: &str,
    mut media: posts::NewMedia,
) -> Result<()> {
    media.blob_hash = format!("source-original-{suffix}");
    let mut post = NormalizedPost::new("local", format!("source-archive-{suffix}"));
    post.title = Some("Saved title".into());
    let saved = posts::store_import(conn, &post, std::slice::from_ref(&media), None, false, cfg)?;
    let saved_id = saved.post_id.expect("default import creates a saved post");
    let source_id = saved.source_post_id.expect("default import links a source");
    assert_eq!(source_posts::for_saved_post(conn, saved_id)?, [source_id]);
    let details = source_posts::details(conn, source_id)?.expect("linked source details");
    let json = serde_json::to_value(details)?;
    assert_eq!(json["media"][0]["hash"], media.blob_hash);
    assert_eq!(json["independent_media"], false);

    cfg.create_saved_post = false;
    post.title = Some("Latest at source".into());
    media.blob_hash = format!("source-snapshot-{suffix}");
    let archived =
        posts::store_import(conn, &post, std::slice::from_ref(&media), None, false, cfg)?;
    assert_eq!(archived.source_post_id, Some(source_id));
    assert!(archived.post_id.is_none());
    assert_eq!(
        posts::get(conn, saved_id)?.title.as_deref(),
        Some("Saved title")
    );
    assert!(prune::protected_hashes(conn, &[saved_id])?.contains(&media.blob_hash));
    assert_eq!(source_posts::list(conn, None, 1)?[0].id(), source_id);
    assert!(source_posts::list(conn, Some(source_id), 1)?[0].id() < source_id);

    let job = jobs::create(
        conn,
        crate::jobs::KIND_IMPORT,
        "https://example.com/archive",
        0,
    )?;
    jobs::attach_source(conn, job, source_id)?;
    assert_eq!(
        jobs::get(conn, job)?.unwrap().source_post_id,
        Some(source_id)
    );
    assert!(posts::delete(conn, saved_id)?);
    let details = source_posts::details(conn, source_id)?.expect("snapshot survived post deletion");
    let json = serde_json::to_value(details)?;
    assert_eq!(json["title"], "Latest at source");
    assert_eq!(json["archive_only"], true);
    assert_eq!(json["media"][0]["hash"], media.blob_hash);

    cfg.create_saved_post = true;
    let compatibility = NormalizedPost::new("local", format!("saved-only-{suffix}"));
    let (id, _) = posts::upsert(conn, &compatibility, &[])?;
    let linked = source_posts::for_saved_post(conn, id)?[0];
    assert!(posts::delete(conn, id)?);
    assert!(source_posts::details(conn, linked)?.is_none());
    Ok(())
}

fn assert_progress(conn: &mut sql::Connection<'_>, backend: &str) -> Result<()> {
    let progress = duplicates::progress(conn)?;
    assert!(
        progress.pending >= 0 && progress.failed >= 0,
        "{backend} duplicate progress"
    );
    Ok(())
}

#[test]
fn postgres_backend_round_trips_the_schema() {
    let _serial = serial();
    let Some(db) = disposable("NUJIJUSHI_TEST_POSTGRES_URL", "postgres") else {
        eprintln!("skipping: set NUJIJUSHI_TEST_POSTGRES_URL to run the PostgreSQL smoke test");
        return;
    };
    assert_eq!(db.dialect(), crate::db::Dialect::Postgres);
    smoke(&db, "postgres");
}

#[test]
fn mysql_backend_round_trips_the_schema() {
    let _serial = serial();
    let Some(db) = disposable("NUJIJUSHI_TEST_MYSQL_URL", "mysql") else {
        eprintln!("skipping: set NUJIJUSHI_TEST_MYSQL_URL to run the MySQL smoke test");
        return;
    };
    assert_eq!(db.dialect(), crate::db::Dialect::MySql);
    smoke(&db, "mysql");
}

#[test]
fn postgres_migration_lock_serializes_concurrent_openers() {
    let _serial = serial();
    let Some(url) = live_url("NUJIJUSHI_TEST_POSTGRES_URL", "postgres") else {
        eprintln!("skipping: set NUJIJUSHI_TEST_POSTGRES_URL to run the PostgreSQL lock test");
        return;
    };
    let Some(db) = disposable("NUJIJUSHI_TEST_POSTGRES_URL", "postgres") else {
        unreachable!("the PostgreSQL URL was present")
    };
    let head = db.schema_version().unwrap();
    drop(db);
    assert_migrations_serialize(&url, head);
}

#[test]
fn mysql_migration_lock_serializes_concurrent_openers() {
    let _serial = serial();
    let Some(url) = live_url("NUJIJUSHI_TEST_MYSQL_URL", "mysql") else {
        eprintln!("skipping: set NUJIJUSHI_TEST_MYSQL_URL to run the MySQL lock test");
        return;
    };
    let Some(db) = disposable("NUJIJUSHI_TEST_MYSQL_URL", "mysql") else {
        unreachable!("the MySQL URL was present")
    };
    let head = db.schema_version().unwrap();
    drop(db);
    assert_migrations_serialize(&url, head);
}

#[test]
fn mysql_migration_replay_is_safe_after_committed_ddl() {
    let _serial = serial();
    let Some(url) = live_url("NUJIJUSHI_TEST_MYSQL_URL", "mysql") else {
        eprintln!("skipping: set NUJIJUSHI_TEST_MYSQL_URL to run the MySQL replay test");
        return;
    };
    let Some(db) = disposable("NUJIJUSHI_TEST_MYSQL_URL", "mysql") else {
        unreachable!("the MySQL URL was present")
    };
    let head = db.schema_version().unwrap();
    drop(db);

    let mut backend = open_backend(&url);
    let backfill_before: i64 = {
        let conn = backend.conn();
        conn.query_row(
            "SELECT COUNT(*) FROM post_review_decisions WHERE origin = 'backfill'",
            [],
            |row| row.get(0),
        )
        .unwrap()
    };
    backend
        .execute_batch("DELETE FROM schema_migrations WHERE version >= 2")
        .unwrap();
    assert_eq!(migrate::migrate_server(&mut backend).unwrap(), head);
    assert_eq!(
        migrate::server_schema_version(&mut backend.conn()).unwrap(),
        head
    );
    let backfill_after: i64 = {
        let conn = backend.conn();
        conn.query_row(
            "SELECT COUNT(*) FROM post_review_decisions WHERE origin = 'backfill'",
            [],
            |row| row.get(0),
        )
        .unwrap()
    };
    assert_eq!(
        backfill_after, backfill_before,
        "replaying committed DDL must not repeat the review decision backfill"
    );
}
