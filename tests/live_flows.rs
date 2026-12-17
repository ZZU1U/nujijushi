//! Live end-to-end flows against a disposable PostgreSQL or MySQL server.
//!
//! These tests are skipped unless the matching environment variable names a
//! disposable database. Set `NUJIJUSHI_REQUIRE_LIVE_DB` to `postgres`, `mysql`
//! or `postgres,mysql` to fail instead of skipping a missing backend URL:
//!
//! ```bash
//! NUJIJUSHI_TEST_POSTGRES_URL=postgres://nujijushi:secret@127.0.0.1:5432/nujijushi_test?sslmode=disable \
//!     cargo test --test live_flows -- --nocapture
//! NUJIJUSHI_TEST_MYSQL_URL=mysql://root@127.0.0.1:3306/nujijushi_test?sslmode=disable \
//!     cargo test --test live_flows -- --nocapture
//! ```

use std::sync::Arc;

use nujijushi::config::{Config, DatabaseUrl};
use nujijushi::db::Dialect;
use nujijushi::db::channels;
use nujijushi::db::jobs as job_db;
use nujijushi::db::posts;
use nujijushi::db::queue as queue_db;
use nujijushi::jobs;
use nujijushi::model::{Channel, NsfwPolicy, PostState, QueueState};
use nujijushi::queue::{self, EnqueueOutcome};
use nujijushi::state::AppState;
use nujijushi::tg::Transport;
use nujijushi::tg::mock::MockTransport;
use nujijushi::tg::publish::{PublishOutcome, publish_channel};

struct Harness {
    _dir: tempfile::TempDir,
    state: AppState,
    mock: Arc<MockTransport>,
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

fn harness(url: &str) -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
    cfg.database = DatabaseUrl::parse(url, dir.path()).expect("valid live database URL");
    let mock = Arc::new(MockTransport::new());
    let transport: Arc<dyn Transport> = mock.clone();
    let state = AppState::open(cfg, Some(transport)).expect("open the live database");
    Harness {
        _dir: dir,
        state,
        mock,
    }
}

async fn add_channel(state: &AppState, suffix: &str) -> Channel {
    let mut channel = Channel::new(
        format!("Live flow {suffix}"),
        format!("@live_flow_{suffix}"),
    );
    channel.nsfw_policy = NsfwPolicy::Allow;
    channel.interval_minutes = 30;
    channel.active_from = "00:00".into();
    channel.active_to = "23:59".into();
    channel.jitter_secs = 0;
    let insert = channel.clone();
    channel.id = state
        .db
        .call(move |conn| channels::insert(conn, &insert))
        .await
        .expect("insert the live test channel");
    channel
}

async fn archive_flow(url: &str, backend: &str, expected_dialect: Dialect) {
    let suffix = uuid::Uuid::new_v4().simple().to_string();
    let harness = harness(url);
    assert_eq!(harness.state.db.dialect(), expected_dialect);

    // Import through the recorded-job path used by the CLI: real AppState,
    // BlobStore, local source, Renderer, and the live metadata server.
    let folder = harness._dir.path().join(format!("import-{suffix}"));
    std::fs::create_dir_all(&folder).unwrap();
    for (name, color) in [
        ("left.png", image::Rgb([20, 40, 60])),
        ("right.png", image::Rgb([80, 100, 120])),
    ] {
        image::RgbImage::from_pixel(16, 16, color)
            .save(folder.join(name))
            .unwrap();
    }
    let artist = format!("Live Flow Artist {suffix}");
    std::fs::write(
        folder.join("post.json"),
        serde_json::json!({
            "id": format!("live-flow-{suffix}"),
            "artist": artist,
            "caption": "imported through a live server flow",
            "tags": ["live", "roundtrip"],
            "source": "pixiv",
            "source_url": "https://www.pixiv.net/artworks/9"
        })
        .to_string(),
    )
    .unwrap();

    let outcome = jobs::import_and_record(&harness.state, folder.to_str().unwrap())
        .await
        .expect("import into the live database");
    assert_eq!(outcome.created, 1, "{backend} created posts");
    assert_eq!(outcome.updated, 0, "{backend} updated posts");
    assert_eq!(outcome.files, 2, "{backend} imported files");
    assert_eq!(outcome.post_ids.len(), 1, "{backend} post ids");
    assert_eq!(outcome.source_post_ids.len(), 1, "{backend} source ids");
    let post_id = outcome.post_ids[0];
    let source_post_id = outcome.source_post_ids[0];

    let stored = harness
        .state
        .db
        .call(move |conn| posts::get(conn, post_id))
        .await
        .expect("read the imported post");
    assert_eq!(stored.id, post_id);
    assert_eq!(stored.state, PostState::Approved);
    assert_eq!(stored.media.len(), 2, "{backend} stored media");
    for media in &stored.media {
        assert!(
            harness
                .state
                .blobs
                .path_for(&media.blob_hash, &media.ext)
                .exists(),
            "{backend} missing blob for {}",
            media.blob_hash
        );
        assert!(
            harness.state.blobs.thumb_exists(&media.blob_hash),
            "{backend} missing thumbnail for {}",
            media.blob_hash
        );
    }

    let job_rows = harness
        .state
        .db
        .call(|conn| job_db::list(conn, 50))
        .await
        .expect("list jobs from the live database");
    let import_job = job_rows
        .iter()
        .find(|job| job.kind == jobs::KIND_IMPORT && job.post_id == Some(post_id))
        .expect("the import job is recorded");
    assert_eq!(import_job.state, "done");
    assert_eq!(import_job.source_post_id, Some(source_post_id));

    let channel = add_channel(&harness.state, &suffix).await;
    let enqueued = queue::enqueue_checked(&harness.state, &channel, post_id, 0)
        .await
        .expect("queue the imported post");
    let EnqueueOutcome::Queued(queue_id) = enqueued else {
        panic!("expected a queued post, got {enqueued:?}");
    };

    let published = publish_channel(&harness.state, &channel, false, true)
        .await
        .expect("publish through the mock Telegram transport");
    let PublishOutcome::Published {
        queue_id: sent_queue_id,
        post_id: sent_post_id,
        message_ids,
    } = published
    else {
        panic!("expected a published post, got {published:?}");
    };
    assert_eq!(sent_queue_id, queue_id);
    assert_eq!(sent_post_id, post_id);
    assert!(!message_ids.is_empty());

    let sends = harness.mock.sends();
    assert_eq!(sends.len(), 1);
    assert_eq!(sends[0].chat, format!("@live_flow_{suffix}"));
    assert_eq!(sends[0].media.len(), 2);
    let caption = sends[0].media[0]
        .caption
        .as_deref()
        .expect("first media item carries the caption");
    assert!(caption.contains(&artist), "caption: {caption}");
    assert!(
        caption.contains("imported through a live server flow"),
        "caption: {caption}"
    );
    assert!(caption.contains("#roundtrip"), "caption: {caption}");

    // Reopen the application state on a second connection and verify the post,
    // queue outcome, send log and job history survived.
    let reopened = AppState::open((*harness.state.cfg).clone(), Some(harness.mock.clone()))
        .expect("reopen the live database");
    assert_eq!(reopened.db.dialect(), expected_dialect);
    let stored_again = reopened
        .db
        .call(move |conn| posts::get(conn, post_id))
        .await
        .expect("read the persisted post");
    assert_eq!(stored_again.id, post_id);
    assert_eq!(stored_again.media.len(), 2);

    let channel_id = channel.id;
    let sent_row = reopened
        .db
        .call(move |conn| queue_db::list(conn, channel_id, &[QueueState::Sent], 10))
        .await
        .expect("read the sent queue row")
        .into_iter()
        .find(|item| item.id == queue_id)
        .expect("the queue row is persisted");
    assert_eq!(sent_row.post_id, post_id);
    assert_eq!(sent_row.state, QueueState::Sent);
    assert!(sent_row.tg_message_ids.is_some());

    let send_log = reopened
        .db
        .call(|conn| queue_db::recent_sends(conn, 50))
        .await
        .expect("read the send log");
    assert!(
        send_log
            .iter()
            .any(|send| send.ok && send.channel_id == channel_id && send.post_id == Some(post_id)),
        "{backend} send log entry persisted"
    );

    let persisted_jobs = reopened
        .db
        .call(|conn| job_db::list(conn, 100))
        .await
        .expect("read persisted jobs");
    assert!(persisted_jobs.iter().any(|job| {
        job.kind == jobs::KIND_IMPORT
            && job.state == "done"
            && job.post_id == Some(post_id)
            && job.source_post_id == Some(source_post_id)
    }));
}

#[tokio::test]
async fn postgres_archive_flow_round_trips_through_live_server() {
    let Some(url) = live_url("NUJIJUSHI_TEST_POSTGRES_URL", "postgres") else {
        eprintln!("skipping: set NUJIJUSHI_TEST_POSTGRES_URL to run the PostgreSQL flow");
        return;
    };
    archive_flow(&url, "postgres", Dialect::Postgres).await;
}

#[tokio::test]
async fn mysql_archive_flow_round_trips_through_live_server() {
    let Some(url) = live_url("NUJIJUSHI_TEST_MYSQL_URL", "mysql") else {
        eprintln!("skipping: set NUJIJUSHI_TEST_MYSQL_URL to run the MySQL flow");
        return;
    };
    archive_flow(&url, "mysql", Dialect::MySql).await;
}
