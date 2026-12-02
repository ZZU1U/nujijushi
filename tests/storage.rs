//! Storage sinks end to end: import -> mirror queue -> upload, plus proxy use.

use std::sync::{Arc, Mutex};

use nujijushi::config::Config;
use nujijushi::state::AppState;
use nujijushi::storage;
use nujijushi::tg::Transport;
use nujijushi::tg::mock::MockTransport;

struct Harness {
    _dir: tempfile::TempDir,
    state: AppState,
}

fn harness(config: &str) -> Harness {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("config.toml"), config).unwrap();
    let cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
    let transport: Arc<dyn Transport> = Arc::new(MockTransport::new());
    let state = AppState::open(cfg, Some(transport)).unwrap();
    Harness { _dir: dir, state }
}

/// A folder the local-dir importer can read: two images + a set sidecar.
fn fixture(dir: &std::path::Path) -> String {
    let set = dir.join("set-1");
    std::fs::create_dir_all(&set).unwrap();
    for name in ["a.png", "b.png"] {
        let img = image::RgbImage::from_pixel(8, 8, image::Rgb([9, 9, 9]));
        img.save(set.join(name)).unwrap();
    }
    std::fs::write(
        set.join("post.json"),
        serde_json::json!({
            "id": "set-1",
            "artist": "Nightjar",
            "caption": "two panels",
            "tags": ["original"],
            "source": "pixiv",
            "source_url": "https://www.pixiv.net/artworks/1"
        })
        .to_string(),
    )
    .unwrap();
    set.to_str().unwrap().to_string()
}

fn config_with_storage(drive: &std::path::Path, on_import: bool) -> String {
    format!(
        r#"
[storage]
on_import = {on_import}
root = "nujijushi"

[storage.local]
enabled = true
path = "{}"
"#,
        drive.display()
    )
}

#[tokio::test]
async fn import_queues_and_uploads_to_a_local_folder() {
    let storage_dir = tempfile::tempdir().unwrap();
    let drive = storage_dir.path().join("drive");
    let harness = harness(&config_with_storage(&drive, true));
    let source = fixture(harness._dir.path());

    let outcome = nujijushi::jobs::import_target(&harness.state, &source, None)
        .await
        .unwrap();
    assert_eq!(outcome.post_ids.len(), 1);

    // queued by the import, uploaded by the worker
    let pending = harness
        .state
        .db
        .call(|conn| nujijushi::db::mirrors::pending(conn, None, 10))
        .await
        .unwrap();
    assert_eq!(pending.len(), 1, "the import queued a mirror");
    assert_eq!(pending[0].sink, "local");

    let uploaded = storage::drain(&harness.state, 10).await.unwrap();
    assert_eq!(uploaded, 1);

    let post_dir = drive.join("nujijushi/pixiv/nightjar/set-1");
    assert!(post_dir.join("00.png").exists(), "media copied");
    assert!(post_dir.join("01.png").exists());
    let meta: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(post_dir.join("post.json")).unwrap())
            .unwrap();
    assert_eq!(meta["source_id"], "set-1");
    assert_eq!(meta["tags"][0], "original");

    // and the queue is empty afterwards
    let pending = harness
        .state
        .db
        .call(|conn| nujijushi::db::mirrors::pending(conn, None, 10))
        .await
        .unwrap();
    assert!(pending.is_empty());
}

#[tokio::test]
async fn failures_are_recorded_and_retried() {
    let harness_dir = tempfile::tempdir().unwrap();
    // a regular file cannot become a directory: writes will fail
    let blocked = harness_dir.path().join("not-a-dir");
    std::fs::write(&blocked, b"x").unwrap();
    let config = config_with_storage(&blocked.join("nested"), true);
    let harness = harness(&config);
    let source = fixture(harness._dir.path());

    let outcome = nujijushi::jobs::import_target(&harness.state, &source, None)
        .await
        .unwrap();
    let uploaded = storage::drain(&harness.state, 10).await.unwrap();
    assert_eq!(uploaded, 0);

    let rows = harness
        .state
        .db
        .call({
            let post_id = outcome.post_ids[0];
            move |conn| nujijushi::db::mirrors::get(conn, post_id, "local")
        })
        .await
        .unwrap()
        .unwrap();
    assert_eq!(rows.state, "failed");
    assert!(rows.error.is_some(), "the reason is kept");
    assert_eq!(rows.attempts, 1);

    // a fresh failure waits for the retry delay, so a broken row cannot starve
    // the next drain batch
    let pending = harness
        .state
        .db
        .call(|conn| nujijushi::db::mirrors::pending(conn, None, 10))
        .await
        .unwrap();
    assert!(
        pending.is_empty(),
        "a fresh failure must not be retried immediately"
    );

    // once the backoff has passed it becomes eligible again
    harness
        .state
        .db
        .call({
            let post_id = outcome.post_ids[0];
            move |conn| {
                conn.execute(
                    "UPDATE mirrors SET updated_at = ?1 WHERE post_id = ?2 AND sink = 'local'",
                    rusqlite::params![
                        nujijushi::db::fmt_ts(
                            chrono::Utc::now()
                                - chrono::Duration::seconds(
                                    nujijushi::db::mirrors::FAILED_RETRY_SECS + 1
                                )
                        ),
                        post_id
                    ],
                )?;
                Ok(())
            }
        })
        .await
        .unwrap();
    let pending = harness
        .state
        .db
        .call(|conn| nujijushi::db::mirrors::pending(conn, None, 10))
        .await
        .unwrap();
    assert_eq!(pending.len(), 1, "the failure is retried after the delay");
}

#[tokio::test]
async fn sync_backfills_posts_imported_earlier() {
    let storage_dir = tempfile::tempdir().unwrap();
    let drive = storage_dir.path().join("drive");
    // on_import = false: nothing is queued at import time
    let harness = harness(&config_with_storage(&drive, false));
    let source = fixture(harness._dir.path());
    nujijushi::jobs::import_target(&harness.state, &source, None)
        .await
        .unwrap();

    let pending = harness
        .state
        .db
        .call(|conn| nujijushi::db::mirrors::pending(conn, None, 10))
        .await
        .unwrap();
    assert!(pending.is_empty());

    let summary = storage::sync(&harness.state, None, 50, false)
        .await
        .unwrap();
    assert!(summary.queued >= 1, "sync queued the missing mirror");
    assert!(summary.uploaded >= 1, "and uploaded it");
    assert!(drive.join("nujijushi/pixiv/nightjar/set-1/00.png").exists());
}

#[tokio::test]
async fn nothing_happens_without_a_sink() {
    let harness = harness("[telegram]\nbot_token = \"1:test\"\n");
    assert!(storage::sinks(&harness.state).is_empty());
    assert_eq!(storage::enqueue(&harness.state, &[1, 2]).await.unwrap(), 0);
    assert_eq!(storage::drain(&harness.state, 10).await.unwrap(), 0);
}

#[tokio::test]
async fn uploads_go_through_the_configured_proxy() {
    use axum::Router;
    use axum::http::StatusCode;

    // a fake HTTP proxy: records the absolute-form request and accepts it
    let seen: Arc<std::sync::Mutex<Vec<String>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let recorder = seen.clone();
    let app: Router = Router::new().fallback(move |uri: axum::http::Uri| {
        let recorder = recorder.clone();
        async move {
            recorder.lock().unwrap().push(uri.to_string());
            StatusCode::CREATED
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    // the webdav base url cannot resolve: only the proxy can make this work
    let config = format!(
        r#"
[storage]
on_import = true

[storage.webdav]
enabled = true
url = "http://webdav.invalid/dav/art"
username = "me"
password = "secret"

[proxy]
url = "http://{proxy_addr}"
"#
    );
    let harness = harness(&config);
    let source = fixture(harness._dir.path());
    nujijushi::jobs::import_target(&harness.state, &source, None)
        .await
        .unwrap();

    let uploaded = storage::drain(&harness.state, 10).await.unwrap();
    assert_eq!(uploaded, 1, "the upload went through the proxy");

    let requests = seen.lock().unwrap().clone();
    assert!(!requests.is_empty(), "the proxy saw the requests");
    assert!(
        requests
            .iter()
            .any(|uri| uri.starts_with("http://webdav.invalid/dav/art/pixiv/nightjar/set-1/")),
        "absolute-form URIs reached the proxy: {requests:?}"
    );
}

#[tokio::test]
async fn a_partial_telegram_backup_is_blocked_instead_of_retried() {
    use nujijushi::db::posts::NewMedia;
    use nujijushi::source::NormalizedPost;
    use nujijushi::tg::TgError;

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("config.toml"),
        r#"
[telegram]
bot_token = "1:test"

[storage.telegram]
enabled = true
chat_id = "-100123"
"#,
    )
    .unwrap();
    let cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
    // A photo and a video are two messages: the second one fails.
    let mock = Arc::new(MockTransport::with_script(vec![
        None,
        Some(TgError::Permanent("file is too big".into())),
    ]));
    let transport: Arc<dyn Transport> = mock.clone();
    let state = AppState::open(cfg, Some(transport)).unwrap();
    // Telegram preflight checks real local files before it sends any group.
    let photo = state.blobs.ingest_bytes(b"a", "png").unwrap();
    let video = state.blobs.ingest_bytes(b"b", "mp4").unwrap();
    let post_id = state
        .db
        .call(move |conn| {
            let post = NormalizedPost::new("pixiv", "backup-1");
            let media = vec![
                NewMedia {
                    blob_hash: photo.hash,
                    ext: "png".into(),
                    mime: None,
                    width: Some(8),
                    height: Some(8),
                    bytes: 1,
                    is_video: false,
                    poster_hash: None,
                    sensitive: false,
                    meta_json: None,
                },
                NewMedia {
                    blob_hash: video.hash,
                    ext: "mp4".into(),
                    mime: None,
                    width: None,
                    height: None,
                    bytes: 1,
                    is_video: true,
                    poster_hash: None,
                    sensitive: false,
                    meta_json: None,
                },
            ];
            let (id, _) = nujijushi::db::posts::upsert(conn, &post, &media)?;
            Ok(id)
        })
        .await
        .unwrap();
    nujijushi::storage::enqueue(&state, &[post_id])
        .await
        .unwrap();
    assert_eq!(storage::drain(&state, 10).await.unwrap(), 0);

    let mirror = state
        .db
        .call(move |conn| nujijushi::db::mirrors::get(conn, post_id, "telegram"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(mirror.state, "blocked");
    assert!(
        mirror.error.as_deref().unwrap().contains("partial"),
        "got {:?}",
        mirror.error
    );

    let calls = mock.send_calls();
    assert_eq!(storage::drain(&state, 10).await.unwrap(), 0);
    assert_eq!(
        mock.send_calls(),
        calls,
        "a partially uploaded backup is not retried automatically"
    );

    let saved = mirror.external_id.clone().expect("resume checkpoint");
    assert!(
        saved.contains("\"groups\":1"),
        "the first group is checkpointed: {saved}"
    );

    // After the operator verifies the channel, a retry resumes at group two.
    mock.append_script(vec![None]);
    state
        .db
        .call(move |conn| nujijushi::db::mirrors::enqueue(conn, post_id, "telegram"))
        .await
        .unwrap();
    assert_eq!(storage::drain(&state, 10).await.unwrap(), 1);
    let done = state
        .db
        .call(move |conn| nujijushi::db::mirrors::get(conn, post_id, "telegram"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(done.state, "done");
    assert_eq!(
        done.external_id.as_deref().unwrap().split(',').count(),
        2,
        "both groups are recorded"
    );
    assert_eq!(
        mock.send_calls(),
        calls + 1,
        "only the missing group was sent on retry"
    );
}

#[tokio::test]
async fn import_uploads_to_a_s3_compatible_bucket() {
    use axum::Router;
    use axum::body::Bytes;
    use axum::extract::State;
    use axum::http::{HeaderMap, Method, StatusCode};
    use axum::response::IntoResponse;
    use std::collections::HashMap;

    // a fake S3: accepts signed PUTs, serves them back, deletes on request
    type Store = Arc<Mutex<HashMap<String, Vec<u8>>>>;
    let objects: Store = Arc::new(Mutex::new(HashMap::new()));
    let sink = objects.clone();
    let app: Router = Router::new()
        .fallback(
            move |State(_): State<Store>, method: Method, uri: axum::http::Uri, headers: HeaderMap, body: Bytes| {
                let sink = sink.clone();
                async move {
                    let authed = headers
                        .get("authorization")
                        .and_then(|value| value.to_str().ok())
                        .is_some_and(|value| value.starts_with("AWS4-HMAC-SHA256"));
                    if !authed {
                        return (
                            StatusCode::FORBIDDEN,
                            "<?xml version=\"1.0\"?><Error><Code>AccessDenied</Code><Message>unsigned</Message></Error>",
                        )
                            .into_response();
                    }
                    let key = uri.path().to_string();
                    match method.as_str() {
                        "PUT" => {
                            sink.lock().unwrap().insert(key, body.to_vec());
                            StatusCode::OK.into_response()
                        }
                        "GET" => match sink.lock().unwrap().get(&key) {
                            Some(bytes) => (StatusCode::OK, bytes.clone()).into_response(),
                            None => StatusCode::NOT_FOUND.into_response(),
                        },
                        "DELETE" => {
                            sink.lock().unwrap().remove(&key);
                            StatusCode::NO_CONTENT.into_response()
                        }
                        _ => StatusCode::METHOD_NOT_ALLOWED.into_response(),
                    }
                }
            },
        )
        .with_state(objects.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let harness = harness(&format!(
        r#"
[storage]
on_import = true
root = "nujijushi"

[storage.s3]
enabled = true
bucket = "art"
endpoint = "http://{addr}"
region = "us-east-1"
access_key = "AKIAIOSFODNN7EXAMPLE"
secret_key = "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY"
"#
    ));
    let source = fixture(harness._dir.path());
    let outcome = nujijushi::jobs::import_target(&harness.state, &source, None)
        .await
        .unwrap();
    assert_eq!(outcome.post_ids.len(), 1);

    let uploaded = storage::drain(&harness.state, 10).await.unwrap();
    assert_eq!(uploaded, 1);

    let prefix = "/art/nujijushi/pixiv/nightjar/set-1";
    // read the fake bucket without holding the lock across an await
    let (png, meta) = {
        let objects = objects.lock().unwrap();
        let png = objects[&format!("{prefix}/00.png")].clone();
        let meta = objects[&format!("{prefix}/post.json")].clone();
        assert!(objects.contains_key(&format!("{prefix}/01.png")));
        (png, meta)
    };
    assert_eq!(
        png,
        std::fs::read(
            harness
                .state
                .blobs
                .path_for(&object_blob(&harness.state, 0), "png")
        )
        .unwrap()
    );
    let meta: serde_json::Value =
        serde_json::from_str(std::str::from_utf8(&meta).unwrap()).unwrap();
    assert_eq!(meta["schema"], 2);
    assert_eq!(meta["source_id"], "set-1");
    // the manifest lists every archived file with its role
    assert_eq!(meta["archive"].as_array().unwrap().len(), 2);
    assert_eq!(meta["archive"][0]["role"], "published");

    // the mirror row is done and the ledger recorded both published files
    let (mirror, ledger) = harness
        .state
        .db
        .call(move |conn| {
            let mirror = nujijushi::db::mirrors::get(conn, outcome.post_ids[0], "s3")?.unwrap();
            let ledger = nujijushi::db::mirrors::files(conn, outcome.post_ids[0], "s3")?;
            Ok((mirror, ledger))
        })
        .await
        .unwrap();
    assert_eq!(mirror.state, "done");
    assert_eq!(
        mirror.external_id.as_deref(),
        Some("s3://art/nujijushi/pixiv/nightjar/set-1")
    );
    assert_eq!(ledger.len(), 2, "one row per media file");
    assert!(
        ledger
            .iter()
            .all(|row| row.role == "published" && row.archived_at.is_none())
    );
    assert!(
        ledger
            .iter()
            .any(|row| row.object_key == "pixiv/nightjar/set-1/00.png")
    );

    // a second drain has nothing left to do
    assert_eq!(storage::drain(&harness.state, 10).await.unwrap(), 0);
}

/// The blob hash of one media item of the imported fixture post.
fn object_blob(state: &AppState, ordinal: usize) -> String {
    state
        .db
        .with(|conn| {
            let hash: String = conn.query_row(
                "SELECT m.blob_hash FROM media m JOIN posts p ON p.id = m.post_id
                 ORDER BY p.id DESC, m.ordinal LIMIT 1 OFFSET ?1",
                [ordinal as i64],
                |row| row.get(0),
            )?;
            Ok(hash)
        })
        .unwrap()
}

/// Confirm a delivery long ago, as the retention rule needs it to be.
async fn confirm_old_send(state: &AppState, post_id: i64, channel_id: i64, days_ago: i64) {
    use nujijushi::db::fmt_ts;
    state
        .db
        .call(move |conn| {
            conn.execute(
                "INSERT OR IGNORE INTO channels (id, title, tg_id, created_at)
                 VALUES (?1, 'test channel', '-100test', '2026-01-01')",
                [channel_id],
            )?;
            let at = fmt_ts(chrono::Utc::now() - chrono::Duration::days(days_ago));
            conn.execute(
                "UPDATE posts SET imported_at = ?2 WHERE id = ?1",
                rusqlite::params![post_id, at],
            )?;
            conn.execute(
                "INSERT INTO queue (post_id, channel_id, state, sent_at, added_at)
                 VALUES (?1, ?2, 'sent', ?3, ?3)",
                rusqlite::params![post_id, channel_id, at],
            )?;
            Ok(())
        })
        .await
        .unwrap();
}

/// The blob paths of every media item of a post.
async fn post_blobs(state: &AppState, post_id: i64) -> Vec<(String, String, std::path::PathBuf)> {
    state
        .db
        .call(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT m.blob_hash, b.ext FROM media m
                 JOIN blobs b ON b.hash = m.blob_hash
                 WHERE m.post_id = ?1 ORDER BY m.ordinal",
            )?;
            let rows = stmt
                .query_map([post_id], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        })
        .await
        .unwrap()
        .into_iter()
        .map(|(hash, ext)| {
            let path = state.blobs.path_for(&hash, &ext);
            (hash, ext, path)
        })
        .collect()
}

#[tokio::test]
async fn sent_posts_lose_their_local_copy_once_every_sink_holds_it() {
    let storage_dir = tempfile::tempdir().unwrap();
    let drive = storage_dir.path().join("drive");
    let harness = harness(&config_with_storage(&drive, true));
    let source = fixture(harness._dir.path());
    let outcome = nujijushi::jobs::import_target(&harness.state, &source, None)
        .await
        .unwrap();
    let post_id = outcome.post_ids[0];
    confirm_old_send(&harness.state, post_id, 1, 5).await;

    let uploaded = storage::drain(&harness.state, 10).await.unwrap();
    assert_eq!(uploaded, 1);
    let blobs = post_blobs(&harness.state, post_id).await;
    assert_eq!(blobs.len(), 2);
    assert!(blobs.iter().all(|(_, _, path)| path.is_file()));

    // preview describes exactly what would go
    let preview = storage::prune::preview(&harness.state, 1, 50)
        .await
        .unwrap();
    // the fixture's two identical images are one content-addressed blob
    assert_eq!(preview.files, 1, "{}", preview.describe());
    assert_eq!(preview.posts, 1);
    assert!(preview.bytes > 0);
    // the preview removed nothing
    assert!(blobs.iter().all(|(_, _, path)| path.is_file()));

    // the real pass reclaims the local copies and marks the ledger
    let report = storage::prune::run(&harness.state, 1, 50).await.unwrap();
    assert_eq!(report.files, 1, "{}", report.describe());
    for (_, _, path) in &blobs {
        assert!(!path.is_file(), "the local copy {} is gone", path.display());
    }
    // the sink folder keeps the files
    let remote = drive.join("nujijushi/pixiv/nightjar/set-1");
    assert!(remote.join("00.png").is_file());
    assert!(remote.join("01.png").is_file());
    let rows = harness
        .state
        .db
        .call(move |conn| nujijushi::db::mirrors::files(conn, post_id, "local"))
        .await
        .unwrap();
    assert!(rows.iter().all(|row| row.archived_at.is_some()));

    // an idempotent second pass has nothing new to do
    let again = storage::prune::run(&harness.state, 1, 50).await.unwrap();
    assert_eq!(again.files, 0, "{}", again.describe());

    // restore brings the files back, hash-verified, and keeps them local
    let (sink, report) = storage::prune::restore(&harness.state, post_id, None, None, 14)
        .await
        .unwrap();
    assert_eq!(sink, "local", "the only restorable sink");
    assert_eq!(report.restored, 2, "{}", report.describe());
    for (_, _, path) in &blobs {
        assert!(path.is_file(), "the local copy {} is back", path.display());
    }
    let rows = harness
        .state
        .db
        .call(move |conn| nujijushi::db::mirrors::files(conn, post_id, "local"))
        .await
        .unwrap();
    assert!(rows.iter().all(|row| row.archived_at.is_none()));
    let kept: Option<String> = harness
        .state
        .db
        .call(move |conn| {
            let value: Option<String> = conn.query_row(
                "SELECT keep_local_until FROM posts WHERE id = ?1",
                [post_id],
                |row| row.get(0),
            )?;
            Ok(value)
        })
        .await
        .unwrap();
    assert!(kept.is_some(), "the restore set a keep window");

    // the keep window holds the sweep back
    let preview = storage::prune::preview(&harness.state, 1, 50)
        .await
        .unwrap();
    assert_eq!(preview.files, 0, "{}", preview.describe());
}

/// A fixture importing the same images under a different post id, so the two
/// posts share blob hashes.
fn second_fixture(dir: &std::path::Path) -> String {
    let set = dir.join("set-2");
    std::fs::create_dir_all(&set).unwrap();
    for name in ["a.png", "b.png"] {
        let img = image::RgbImage::from_pixel(8, 8, image::Rgb([9, 9, 9]));
        img.save(set.join(name)).unwrap();
    }
    std::fs::write(
        set.join("post.json"),
        serde_json::json!({
            "id": "set-2",
            "artist": "Nightjar",
            "caption": "two panels",
            "tags": ["original"],
            "source": "pixiv",
            "source_url": "https://www.pixiv.net/artworks/2"
        })
        .to_string(),
    )
    .unwrap();
    set.to_str().unwrap().to_string()
}

#[tokio::test]
async fn a_blob_shared_with_an_unsent_post_stays_local() {
    let storage_dir = tempfile::tempdir().unwrap();
    let drive = storage_dir.path().join("drive");
    let harness = harness(&config_with_storage(&drive, true));
    let source_a = fixture(harness._dir.path());
    let source_b = second_fixture(harness._dir.path());

    // both posts import; both are mirrored to the sink
    let mut ids = Vec::new();
    for source in [source_a, source_b] {
        let outcome = nujijushi::jobs::import_target(&harness.state, &source, None)
            .await
            .unwrap();
        ids.push(outcome.post_ids[0]);
    }
    confirm_old_send(&harness.state, ids[0], 1, 5).await;
    assert_eq!(storage::drain(&harness.state, 10).await.unwrap(), 2);

    // the two posts share the same content-addressed blobs
    let blobs_a = post_blobs(&harness.state, ids[0]).await;
    let blobs_b = post_blobs(&harness.state, ids[1]).await;
    assert_eq!(
        blobs_a[0].0, blobs_b[0].0,
        "the fixtures stage identical bytes"
    );

    // only the sent post is a candidate, so the shared files must stay
    let report = storage::prune::run(&harness.state, 1, 50).await.unwrap();
    assert_eq!(report.kept_shared, 2, "{}", report.describe());
    assert_eq!(report.files, 0);
    assert!(blobs_a.iter().all(|(_, _, path)| path.is_file()));

    // once the second post is sent too, the copies can go
    confirm_old_send(&harness.state, ids[1], 1, 5).await;
    let report = storage::prune::run(&harness.state, 1, 50).await.unwrap();
    assert_eq!(report.files, 1, "{}", report.describe());
    assert!(
        blobs_a.iter().all(|(_, _, path)| !path.is_file()),
        "the only copies are in the sink folder now"
    );
    assert!(
        drive
            .join("nujijushi/pixiv/nightjar/set-1/00.png")
            .is_file()
    );
    assert!(
        drive
            .join("nujijushi/pixiv/nightjar/set-2/00.png")
            .is_file()
    );
}

#[tokio::test]
async fn a_post_without_every_sink_copy_is_not_pruned() {
    let storage_dir = tempfile::tempdir().unwrap();
    let drive = storage_dir.path().join("drive");
    // two sinks are enabled, but only the local one will ever upload
    let config = format!(
        r#"
[storage]
on_import = true
root = "nujijushi"

[storage.local]
enabled = true
path = "{}"

[storage.s3]
enabled = true
bucket = "art"
endpoint = "http://127.0.0.1:9"
access_key = "k"
secret_key = "s"
"#,
        drive.display()
    );
    let harness = harness(&config);
    let source = fixture(harness._dir.path());
    let outcome = nujijushi::jobs::import_target(&harness.state, &source, None)
        .await
        .unwrap();
    let post_id = outcome.post_ids[0];
    confirm_old_send(&harness.state, post_id, 1, 5).await;

    // the s3 drain fails (nothing listens there), so the ledger for s3 is
    // incomplete and nothing may be reclaimed
    let uploaded = storage::drain(&harness.state, 10).await.unwrap();
    assert_eq!(uploaded, 1, "the local upload still succeeds");
    let blobs = post_blobs(&harness.state, post_id).await;
    let report = storage::prune::run(&harness.state, 1, 50).await.unwrap();
    assert_eq!(report.files, 0, "{}", report.describe());
    assert_eq!(report.kept_mirroring, 2);
    assert!(blobs.iter().all(|(_, _, path)| path.is_file()));
}

#[tokio::test]
async fn remote_rm_deletes_one_role_from_one_sink_only() {
    use axum::Router;
    use axum::body::Bytes;
    use axum::extract::State;
    use axum::http::{HeaderMap, Method, StatusCode};
    use axum::response::IntoResponse;
    use std::collections::HashMap;

    // a fake S3 that keeps objects so the deletion is observable
    type Store = Arc<Mutex<HashMap<String, Vec<u8>>>>;
    let objects: Store = Arc::new(Mutex::new(HashMap::new()));
    let sink = objects.clone();
    let app: Router = Router::new()
        .fallback(
            move |State(_): State<Store>,
                  method: Method,
                  uri: axum::http::Uri,
                  headers: HeaderMap,
                  body: Bytes| {
                let sink = sink.clone();
                async move {
                    let authed = headers
                        .get("authorization")
                        .and_then(|value| value.to_str().ok())
                        .is_some_and(|value| value.starts_with("AWS4-HMAC-SHA256"));
                    if !authed {
                        return StatusCode::FORBIDDEN.into_response();
                    }
                    let key = uri.path().to_string();
                    match method.as_str() {
                        "PUT" => {
                            sink.lock().unwrap().insert(key, body.to_vec());
                            StatusCode::OK.into_response()
                        }
                        "GET" => match sink.lock().unwrap().get(&key) {
                            Some(bytes) => (StatusCode::OK, bytes.clone()).into_response(),
                            None => StatusCode::NOT_FOUND.into_response(),
                        },
                        "DELETE" => {
                            sink.lock().unwrap().remove(&key);
                            StatusCode::NO_CONTENT.into_response()
                        }
                        _ => StatusCode::METHOD_NOT_ALLOWED.into_response(),
                    }
                }
            },
        )
        .with_state(objects.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let harness = harness(&format!(
        r#"
[storage]
on_import = true
root = "nujijushi"

[storage.s3]
enabled = true
bucket = "art"
endpoint = "http://{addr}"
access_key = "k"
secret_key = "s"
"#
    ));
    let source = fixture(harness._dir.path());
    let outcome = nujijushi::jobs::import_target(&harness.state, &source, None)
        .await
        .unwrap();
    let post_id = outcome.post_ids[0];
    assert_eq!(storage::drain(&harness.state, 10).await.unwrap(), 1);

    // no originals were ever recorded for this plain import
    let (location, targets, preview) =
        storage::remote::targets(&harness.state, "s3", "originals", None, false)
            .await
            .unwrap();
    assert!(targets.is_empty());
    assert_eq!(preview.objects, 0);
    assert!(location.contains("s3"));

    // the published role is not a valid cleanup target
    let error = storage::remote::targets(&harness.state, "s3", "published", None, false)
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("role must be"), "{error}");
    // and neither is combining --include-published with originals
    let error = storage::remote::targets(&harness.state, "s3", "originals", None, true)
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("--include-published"), "{error}");

    // emulate a gallery edit: a compression derivative whose output is the
    // published item at ordinal 1, plus a stray edits-role copy
    let published_hash: String = harness
        .state
        .db
        .call(move |conn| {
            let hash: String = conn.query_row(
                "SELECT blob_hash FROM media WHERE post_id = ?1 AND ordinal = 1",
                [post_id],
                |row| row.get(0),
            )?;
            Ok(hash)
        })
        .await
        .unwrap();
    let edits_key = format!(
        "/art/nujijushi/pixiv/nightjar/set-1/edits/{}.png",
        "ab".repeat(32)
    );
    harness
        .state
        .db
        .call({
            let key = edits_key.clone();
            let published_hash = published_hash.clone();
            move |conn| {
                let hash = "ab".repeat(32);
                conn.execute(
                    "INSERT OR IGNORE INTO blobs (hash, ext, bytes, created_at) VALUES (?1, 'png', 3, '2026-01-01')",
                    rusqlite::params![hash],
                )?;
                // the compressed rendition replaced the published panel
                conn.execute(
                    "INSERT INTO media_compressions (post_id, first_ordinal, blob_hash, width, height)
                     VALUES (?1, 1, ?2, 8, 8)",
                    rusqlite::params![post_id, published_hash],
                )?;
                conn.execute(
                    "INSERT INTO mirror_files (post_id, sink, role, blob_hash, object_key, bytes)
                     VALUES (?1, 's3', 'edits', ?2, ?3, 3)",
                    rusqlite::params![post_id, hash, key.trim_start_matches("/art/nujijushi/")],
                )?;
                Ok(())
            }
        })
        .await
        .unwrap();
    // the fake bucket holds the object
    objects
        .lock()
        .unwrap()
        .insert(edits_key.clone(), b"edit".to_vec());

    // the edits cleanup sees it and warns when it is the last copy
    let (_, targets, preview) =
        storage::remote::targets(&harness.state, "s3", "edits", Some(post_id), false)
            .await
            .unwrap();
    assert_eq!(targets.len(), 1);
    assert_eq!(preview.objects, 1);
    assert_eq!(preview.last_copies, 1, "no other sink holds the file");

    let removal = storage::remote::remove(&harness.state, "s3", &targets)
        .await
        .unwrap();
    assert_eq!(removal.removed, 1);
    assert!(!objects.lock().unwrap().contains_key(&edits_key));
    // the ledger forgot the file, so a later prune will not trust it
    let rows = harness
        .state
        .db
        .call(move |conn| nujijushi::db::mirrors::files(conn, post_id, "s3"))
        .await
        .unwrap();
    assert!(
        !rows
            .iter()
            .any(|row| row.object_key.ends_with("edits/abab.png")),
        "the deleted object is no longer claimed: {rows:?}"
    );

    // the published objects are untouched
    assert!(
        objects
            .lock()
            .unwrap()
            .contains_key("/art/nujijushi/pixiv/nightjar/set-1/00.png")
    );
    assert!(
        objects
            .lock()
            .unwrap()
            .contains_key("/art/nujijushi/pixiv/nightjar/set-1/post.json")
    );

    // --include-published with role edits also targets the published files
    // that are compression derivatives. The fixture's two images are one
    // deduplicated blob, so both ordinals are derivatives of it.
    let (_, targets, preview) =
        storage::remote::targets(&harness.state, "s3", "edits", Some(post_id), true)
            .await
            .unwrap();
    assert_eq!(targets.len(), 2, "the published derivatives are included");
    // their local copies are still on disk, so deleting them is not final
    assert!(targets.iter().all(|target| !target.last_copy));
    assert!(targets.iter().any(|target| target.key.ends_with("/00.png")));
    assert!(targets.iter().any(|target| target.key.ends_with("/01.png")));
    assert_eq!(preview.kept_copies, 2);
}
