//! Explicit sync backfill and remote-only re-upload guards.
//!
//! Self-contained (the main storage suite is owned elsewhere): these tests
//! drive a local sink only, so they need no network.

use std::path::{Path, PathBuf};
use std::sync::Arc;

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

fn config_with_storage(drive: &Path) -> String {
    format!(
        r#"
[storage]
on_import = false
root = "nujijushi"

[storage.local]
enabled = true
path = "{}"
"#,
        drive.display()
    )
}

/// A folder with two distinct images and a set sidecar.
fn fixture(dir: &Path, set: &str, tone: u8) -> String {
    let source = dir.join(set);
    std::fs::create_dir_all(&source).unwrap();
    let images = [
        ("00.png", [tone, 20, 200]),
        ("01.png", [20, 220 - tone, tone.max(40)]),
    ];
    for (name, rgb) in images {
        image::RgbImage::from_pixel(8, 8, image::Rgb(rgb))
            .save(source.join(name))
            .unwrap();
    }
    std::fs::write(
        source.join("post.json"),
        serde_json::json!({
            "id": set,
            "artist": "Nightjar",
            "caption": "two panels",
            "tags": ["original"],
            "source": "pixiv",
            "source_url": format!("https://www.pixiv.net/artworks/{set}")
        })
        .to_string(),
    )
    .unwrap();
    source.to_str().unwrap().to_string()
}

async fn import(harness: &Harness, source: &str) -> i64 {
    let outcome = nujijushi::jobs::import_target(&harness.state, source, None)
        .await
        .unwrap();
    outcome.post_ids[0]
}

async fn mirror_state(state: &AppState, post_id: i64) -> Option<String> {
    state
        .db
        .call(move |conn| nujijushi::db::mirrors::get(conn, post_id, "local"))
        .await
        .unwrap()
        .map(|row| row.state)
}

async fn ledger_len(state: &AppState, post_id: i64) -> usize {
    state
        .db
        .call(move |conn| nujijushi::db::mirrors::files(conn, post_id, "local"))
        .await
        .unwrap()
        .len()
}

/// `(ordinal, blob hash, blob path)` of the post's media, in gallery order.
async fn media_blobs(state: &AppState, post_id: i64) -> Vec<(i64, String, PathBuf)> {
    let rows: Vec<(i64, String, String)> = state
        .db
        .call(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT m.ordinal, m.blob_hash, b.ext FROM media m
                  JOIN blobs b ON b.hash = m.blob_hash
                  WHERE m.post_id = ?1 ORDER BY m.ordinal",
            )?;
            let rows =
                stmt.query_map([post_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
            rows.collect::<nujijushi::error::Result<Vec<_>>>()
        })
        .await
        .unwrap();
    rows.into_iter()
        .map(|(ordinal, hash, ext)| {
            let path = state.blobs.path_for(&hash, &ext);
            (ordinal, hash, path)
        })
        .collect()
}

async fn mark_ledger_archived(state: &AppState, post_id: i64) {
    state
        .db
        .call(move |conn| {
            conn.execute(
                "UPDATE mirror_files SET archived_at = ?1
                  WHERE post_id = ?2 AND sink = 'local'",
                nujijushi::params![nujijushi::db::fmt_ts(chrono::Utc::now()), post_id],
            )?;
            Ok(())
        })
        .await
        .unwrap();
}

async fn requeue_mirror(state: &AppState, post_id: i64) {
    state
        .db
        .call(move |conn| nujijushi::db::mirrors::requeue_post(conn, post_id))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_small_sync_limit_reaches_the_oldest_missing_post_not_the_newest() {
    let storage_dir = tempfile::tempdir().unwrap();
    let drive = storage_dir.path().join("drive");
    let harness = harness(&config_with_storage(&drive));
    let dir = harness._dir.path();
    let oldest = import(&harness, &fixture(dir, "set-oldest", 60)).await;
    let middle = import(&harness, &fixture(dir, "set-middle", 120)).await;
    let newest = import(&harness, &fixture(dir, "set-newest", 180)).await;

    // mirror only the newest post, as an archive that enabled storage recently
    assert_eq!(
        storage::enqueue(&harness.state, &[newest]).await.unwrap(),
        1
    );
    assert_eq!(storage::drain(&harness.state, 10).await.unwrap(), 1);
    assert_eq!(
        mirror_state(&harness.state, newest).await.as_deref(),
        Some("done")
    );
    assert_eq!(mirror_state(&harness.state, oldest).await, None);
    assert_eq!(mirror_state(&harness.state, middle).await, None);

    // a one-post sync must not look at the newest post again: it reaches the
    // oldest missing one, then (on the next call) the next one.
    let first = storage::sync_scoped(&harness.state, None, None, 1, false)
        .await
        .unwrap();
    assert_eq!(first.considered, 1);
    assert_eq!(first.uploaded, 1, "{}", first.queued);
    assert_eq!(
        mirror_state(&harness.state, oldest).await.as_deref(),
        Some("done")
    );
    assert_eq!(mirror_state(&harness.state, middle).await, None);
    assert!(
        drive
            .join("nujijushi/pixiv/nightjar/set-oldest/00.png")
            .is_file(),
        "the old post's files were uploaded"
    );

    let second = storage::sync_scoped(&harness.state, None, None, 1, false)
        .await
        .unwrap();
    assert_eq!(second.considered, 1);
    assert_eq!(second.uploaded, 1);
    assert_eq!(
        mirror_state(&harness.state, middle).await.as_deref(),
        Some("done")
    );
}

#[tokio::test]
async fn a_completed_mirror_without_a_ledger_is_rebuilt_only_by_an_explicit_sync() {
    let storage_dir = tempfile::tempdir().unwrap();
    let drive = storage_dir.path().join("drive");
    let harness = harness(&config_with_storage(&drive));
    let dir = harness._dir.path();
    let first = import(&harness, &fixture(dir, "set-one", 80)).await;
    let second = import(&harness, &fixture(dir, "set-two", 140)).await;
    assert_eq!(
        storage::enqueue(&harness.state, &[first, second])
            .await
            .unwrap(),
        2
    );
    assert_eq!(storage::drain(&harness.state, 10).await.unwrap(), 2);
    assert_eq!(ledger_len(&harness.state, first).await, 2);
    assert_eq!(ledger_len(&harness.state, second).await, 2);

    // simulate archives uploaded before `mirror_files` existed
    harness
        .state
        .db
        .call(|conn| {
            conn.execute("DELETE FROM mirror_files", [])?;
            Ok(())
        })
        .await
        .unwrap();

    // the background drain never re-opens a done row: no silent re-upload
    assert_eq!(storage::drain(&harness.state, 10).await.unwrap(), 0);
    assert_eq!(ledger_len(&harness.state, first).await, 0);

    // an explicit, post-scoped sync rebuilds just that post's ledger
    let summary = storage::sync_scoped(&harness.state, None, Some(first), 10, false)
        .await
        .unwrap();
    assert_eq!(summary.uploaded, 1);
    assert_eq!(ledger_len(&harness.state, first).await, 2);
    assert_eq!(
        ledger_len(&harness.state, second).await,
        0,
        "--post scope must not re-upload the other post"
    );

    // and an unscoped sync reaches the remaining one
    let summary = storage::sync_scoped(&harness.state, None, None, 10, false)
        .await
        .unwrap();
    assert_eq!(summary.uploaded, 1);
    assert_eq!(ledger_len(&harness.state, second).await, 2);
}

#[tokio::test]
async fn an_unchanged_remote_only_plan_is_safe_but_a_changed_one_is_never_put() {
    let storage_dir = tempfile::tempdir().unwrap();
    let drive = storage_dir.path().join("drive");
    let harness = harness(&config_with_storage(&drive));
    let source = fixture(harness._dir.path(), "set-guard", 90);
    let post_id = import(&harness, &source).await;
    assert_eq!(
        storage::enqueue(&harness.state, &[post_id]).await.unwrap(),
        1
    );
    assert_eq!(storage::drain(&harness.state, 10).await.unwrap(), 1);

    let post_dir = drive.join("nujijushi/pixiv/nightjar/set-guard");
    let original_00 = std::fs::read(post_dir.join("00.png")).unwrap();
    let original_01 = std::fs::read(post_dir.join("01.png")).unwrap();
    let original_meta = std::fs::read(post_dir.join("post.json")).unwrap();

    // prune both local blobs by hand: the sink now holds the only copies
    let media = media_blobs(&harness.state, post_id).await;
    assert_eq!(media.len(), 2);
    let saved: Vec<(String, Vec<u8>)> = media
        .iter()
        .map(|(_, hash, path)| (hash.clone(), std::fs::read(path).unwrap()))
        .collect();
    for (_, _, path) in &media {
        std::fs::remove_file(path).unwrap();
    }
    mark_ledger_archived(&harness.state, post_id).await;
    requeue_mirror(&harness.state, post_id).await;

    // the plan is unchanged: every missing file has an exact ledger row, so the
    // manifest refresh is allowed and nothing is overwritten.
    assert_eq!(storage::drain(&harness.state, 10).await.unwrap(), 1);
    assert_eq!(
        mirror_state(&harness.state, post_id).await.as_deref(),
        Some("done")
    );
    assert_eq!(ledger_len(&harness.state, post_id).await, 2);
    assert_eq!(std::fs::read(post_dir.join("00.png")).unwrap(), original_00);
    assert_eq!(std::fs::read(post_dir.join("01.png")).unwrap(), original_01);

    // restore one blob locally (as `storage restore` would) and reorder the
    // gallery: the restored file would now be written over the archived key of
    // the other blob. The guard must reject this before any PUT.
    let restored = saved
        .iter()
        .find(|(hash, _)| *hash == media[1].1)
        .map(|(_, bytes)| bytes.clone())
        .unwrap();
    std::fs::write(&media[1].2, restored).unwrap();
    harness
        .state
        .db
        .call(move |conn| {
            conn.execute(
                "UPDATE media SET ordinal = 100 WHERE post_id = ?1 AND ordinal = 0",
                [post_id],
            )?;
            conn.execute(
                "UPDATE media SET ordinal = 0 WHERE post_id = ?1 AND ordinal = 1",
                [post_id],
            )?;
            conn.execute(
                "UPDATE media SET ordinal = 1 WHERE post_id = ?1 AND ordinal = 100",
                [post_id],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    requeue_mirror(&harness.state, post_id).await;

    assert_eq!(
        storage::drain(&harness.state, 10).await.unwrap(),
        0,
        "the blocked mirror is not a success"
    );
    let row = harness
        .state
        .db
        .call(move |conn| nujijushi::db::mirrors::get(conn, post_id, "local"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.state, "blocked");
    let error = row.error.unwrap_or_default();
    assert!(
        error.contains("overwrite") || error.contains("restore"),
        "actionable reason: {error}"
    );
    // no PUT happened: the old objects and the manifest are untouched, and the
    // archived ledger rows still point at them.
    assert_eq!(std::fs::read(post_dir.join("00.png")).unwrap(), original_00);
    assert_eq!(std::fs::read(post_dir.join("01.png")).unwrap(), original_01);
    assert_eq!(
        std::fs::read(post_dir.join("post.json")).unwrap(),
        original_meta
    );
    assert_eq!(ledger_len(&harness.state, post_id).await, 2);
}

#[tokio::test]
async fn gc_keeps_the_catalogue_behind_a_remote_only_ledger_row() {
    let storage_dir = tempfile::tempdir().unwrap();
    let drive = storage_dir.path().join("drive");
    let harness = harness(&config_with_storage(&drive));
    let source = fixture(harness._dir.path(), "set-gc", 110);
    let post_id = import(&harness, &source).await;
    assert_eq!(
        storage::enqueue(&harness.state, &[post_id]).await.unwrap(),
        1
    );
    assert_eq!(storage::drain(&harness.state, 10).await.unwrap(), 1);

    // The sink is the only copy. Drop both the local file and the content
    // references, as undo-history compaction can do.
    let media = media_blobs(&harness.state, post_id).await;
    assert_eq!(media.len(), 2);
    let hashes: Vec<String> = media.iter().map(|(_, hash, _)| hash.clone()).collect();
    for (_, _, path) in &media {
        let _ = std::fs::remove_file(path);
    }
    mark_ledger_archived(&harness.state, post_id).await;
    harness
        .state
        .db
        .call(move |conn| {
            conn.execute("DELETE FROM media WHERE post_id = ?1", [post_id])?;
            Ok(())
        })
        .await
        .unwrap();

    let _ = harness
        .state
        .db
        .with(|conn| harness.state.blobs.gc(conn))
        .unwrap();
    let (blob_rows, ledger_rows): (i64, i64) = hashes
        .first()
        .map(|hash| {
            let hash = hash.clone();
            harness
                .state
                .db
                .with(move |conn| {
                    let blobs: i64 = conn.query_row(
                        "SELECT COUNT(*) FROM blobs WHERE hash = ?1",
                        [&hash],
                        |row| row.get(0),
                    )?;
                    let ledger: i64 = conn.query_row(
                        "SELECT COUNT(*) FROM mirror_files WHERE blob_hash = ?1",
                        [&hash],
                        |row| row.get(0),
                    )?;
                    Ok((blobs, ledger))
                })
                .unwrap()
        })
        .unwrap();
    assert_eq!(
        blob_rows, 1,
        "the restore pointer survives garbage collection"
    );
    assert!(ledger_rows > 0);

    let (_, restored) = storage::prune::restore(&harness.state, post_id, None, None, 14)
        .await
        .unwrap();
    assert!(restored.restored > 0, "{}", restored.describe());
}
