//! Execute watched-source checks through the archive import flow.

use std::fs::File;
use std::path::Path;
use std::time::Duration;

use chrono::Utc;

#[cfg(test)]
use crate::db::posts;
use crate::db::{jobs, source_posts, watches};
use crate::error::{Error, Result};
use crate::source::{self, watch::Feed};
use crate::state::AppState;

use super::{JobReport, enqueue_import_mirrors, fit_imported_post, store_post};

#[cfg(test)]
#[path = "watch/pixiv_tests.rs"]
mod pixiv_tests;

#[cfg(test)]
#[path = "watch/pawchive_tests.rs"]
mod pawchive_tests;

pub async fn lock(state: &AppState, watch_id: i64) -> Result<Option<File>> {
    state
        .try_staging_lock(&format!("watch-{watch_id}.lock"))
        .await
}

pub async fn check(state: &AppState, watch_id: i64, job_id: i64) -> Result<JobReport> {
    check_with_space(state, watch_id, job_id, || {
        ensure_download_space(&state.cfg, crate::storage::stats::available_bytes)
    })
    .await
}

/// Leave room for SQLite/WAL, and protect split mounts too. This is a soft
/// preflight: quotas, large files and concurrent writes can still hit ENOSPC.
fn ensure_download_space(
    cfg: &crate::config::Config,
    available: impl Fn(&Path) -> Option<u64>,
) -> Result<()> {
    const HEADROOM: u64 = 64 * 1024 * 1024;
    for (name, path) in [
        ("the archive database", cfg.home.clone()),
        ("staged downloads", cfg.staging_dir()),
        ("archived media", cfg.blobs_dir()),
        ("thumbnails", cfg.thumbs_dir()),
    ] {
        if available(&path).is_some_and(|bytes| bytes < HEADROOM) {
            return Err(Error::LowStorage(name));
        }
    }
    Ok(())
}

async fn check_with_space(
    state: &AppState,
    watch_id: i64,
    job_id: i64,
    check_space: impl Fn() -> Result<()>,
) -> Result<JobReport> {
    let started = Utc::now();
    let watch = state
        .db
        .call(move |conn| watches::start_check(conn, watch_id, started))
        .await?;
    let feed = Feed::parse(&watch.url)?;
    let native_creator = feed.native_pixiv_creator(&state.cfg);
    let native_pawchive = feed.native_pawchive(&state.cfg);
    let native_pixiv = native_creator.is_some();
    let initial = usize::from(watch.initial_batch);
    // The discovery checkpoint can advance before the downloads complete.
    // Keep a large first import's retry capacity after interruption instead
    // of taking months to drain it at 25 items per daily check.
    let limit = i64::from(watch.initial_batch.max(25));
    let mut errors = Vec::new();
    if let Some((service, creator)) = native_pawchive {
        match source::pawchive::discover_watch(
            &state.cfg,
            &service,
            &creator,
            initial,
            watch.checkpoint,
        )
        .await
        {
            Ok(items) => {
                state
                    .db
                    .call(move |conn| watches::record_scan(conn, &watch, &items, started))
                    .await?
            }
            Err(err) => errors.push(err.to_string()),
        }
    } else if let Some(creator) = native_creator {
        let seen = if watch.pixiv_baselined {
            Some(
                state
                    .db
                    .call(move |conn| watches::pixiv_seen(conn, watch_id))
                    .await?,
            )
        } else {
            None
        };
        match source::pixiv::discover_watch(
            &state.cfg,
            creator,
            initial,
            watch.checkpoint,
            seen.as_ref(),
        )
        .await
        {
            Ok(scan) => {
                state
                    .db
                    .call(move |conn| {
                        watches::record_pixiv_scan(conn, &watch, &scan, seen.as_ref(), started)
                    })
                    .await?
            }
            Err(err) => errors.push(err.to_string()),
        }
    } else {
        match feed.discover(&state.cfg, initial, watch.checkpoint).await {
            Ok(items) => {
                state
                    .db
                    .call(move |conn| watches::record_scan(conn, &watch, &items, started))
                    .await?
            }
            Err(err) => errors.push(err.to_string()),
        }
    }

    let pending = state
        .db
        .call(move |conn| watches::pending(conn, watch_id, limit, native_pixiv))
        .await?;
    let total = pending.len() as i64;
    let mut added = 0;
    let mut skipped = 0;
    let mut failed = 0;
    state
        .db
        .call(move |conn| jobs::progress(conn, job_id, 0, total))
        .await?;
    let mut storage_stop = None;
    for (index, (id, url)) in pending.into_iter().enumerate() {
        if let Err(err) = check_space() {
            storage_stop = Some(err.to_string());
            break;
        }
        let outcome = import_one(state, feed.source(), &id, &url).await;
        let handled = outcome.is_ok();
        match outcome {
            Ok(true) => added += 1,
            Ok(false) => skipped += 1,
            Err(err) if err.is_storage_full() => {
                failed += 1;
                storage_stop = Some(format!("post {id}: {err}"));
                break;
            }
            Err(err) => {
                failed += 1;
                if errors.len() < 3 {
                    errors.push(format!("post {id}: {err}"));
                }
            }
        }
        state
            .db
            .call(move |conn| {
                crate::db::transaction(conn, |conn| {
                    watches::attempted(conn, watch_id, &id, job_id, handled)?;
                    jobs::progress(conn, job_id, index as i64 + 1, total)
                })
            })
            .await?;
    }

    let (remaining, deferred) = state
        .db
        .call(move |conn| {
            let deferred = if native_pixiv {
                watches::pixiv_deferred_count(conn, watch_id)?
            } else {
                0
            };
            Ok((watches::pending_count(conn, watch_id)? - deferred, deferred))
        })
        .await?;
    let mut summary = format!(
        "{added} added · {skipped} skipped (already archived) · {failed} failed · {remaining} pending"
    );
    if deferred > 0 {
        summary.push_str(&format!(" · {deferred} deferred"));
    }
    if let Some(reason) = storage_stop {
        return Err(Error::other(format!(
            "{summary}. Stopped for low storage ({reason}). Free space, then use Check now to retry pending posts."
        )));
    }
    if errors.is_empty() {
        Ok(JobReport::Batch {
            message: summary,
            attempted: total,
        })
    } else {
        Err(Error::other(format!("{summary}. {}", errors.join(" · "))))
    }
}

/// No more downloads happen while the database is out of room. Keep the
/// watch lock and retry just the final status, so the active-job constraint
/// doesn't leave a dead job preventing Check now after space is freed.
pub(super) async fn finish(
    state: &AppState,
    job_id: i64,
    result: &Result<JobReport>,
) -> Result<()> {
    let (status, message, done) = match result {
        Ok(report) => (
            "done",
            report.message(),
            match report {
                JobReport::Batch { attempted, .. } => Some(*attempted),
                _ => None,
            },
        ),
        Err(err) => ("failed", err.to_string(), None),
    };
    retry_status(job_id, || {
        let message = message.clone();
        state.db.call(move |conn| {
            crate::db::transaction(conn, |conn| {
                if let Some(done) = done {
                    jobs::progress(conn, job_id, done, done)?;
                }
                jobs::set_state(conn, job_id, status, Some(&message))
            })
        })
    })
    .await
}

async fn retry_status<F: std::future::Future<Output = Result<()>>>(
    job_id: i64,
    mut write: impl FnMut() -> F,
) -> Result<()> {
    let mut warned = false;
    loop {
        match write().await {
            Err(err) if err.is_storage_full() => {
                if !warned {
                    tracing::warn!(job = job_id, %err, "waiting for disk space to save watch result");
                    warned = true;
                }
                tokio::time::sleep(Duration::from_secs(10)).await;
            }
            result => return result,
        }
    }
}

async fn import_one(state: &AppState, source: &'static str, id: &str, url: &str) -> Result<bool> {
    let source_id = id.to_string();
    if state
        .db
        .call(move |conn| source_posts::find(conn, source, &source_id))
        .await?
        .is_some()
    {
        return Ok(false);
    }

    let downloaded = source::fetch_watched(&state.cfg, url).await?;
    let result = match downloaded.as_slice() {
        [post] if post.source == source && post.source_id == id && !post.files.is_empty() => {
            store_post(state, post, None, true).await
        }
        _ => Err(Error::other("download did not return the expected post")),
    };
    source::cleanup_staging(&state.cfg, &downloaded);
    let stored = result?;
    if stored.created
        && let Some(post_id) = stored.post_id
    {
        fit_imported_post(state, &stored).await;
        enqueue_import_mirrors(state, &[post_id]).await;
    }
    Ok(stored.created)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[tokio::test(start_paused = true)]
    async fn watch_final_status_retries_full_disk_but_not_other_errors() {
        let mut writes = 0;
        let start = tokio::time::Instant::now();
        retry_status(1, || {
            writes += 1;
            std::future::ready(if writes == 1 {
                Err(Error::Io(std::io::ErrorKind::StorageFull.into()))
            } else {
                Ok(())
            })
        })
        .await
        .unwrap();
        assert_eq!(writes, 2);
        assert_eq!(start.elapsed(), Duration::from_secs(10));
        let error = retry_status(1, || std::future::ready(Err(Error::other("stopped"))))
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "stopped");
        assert_eq!(start.elapsed(), Duration::from_secs(10));
    }

    #[tokio::test]
    async fn reconciliation_respects_a_live_watch_and_preserves_pending_jobs() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
        let state = AppState::open(cfg.clone(), None).unwrap();
        let other = AppState::open(cfg, None).unwrap();
        state
            .db
            .with(|conn| {
                watches::create(conn, "One", "https://www.pixiv.net/users/1/artworks", 10)?;
                watches::create(conn, "Two", "https://www.pixiv.net/users/2/artworks", 10)?;
                Ok(())
            })
            .unwrap();
        let (first, second) = tokio::join!(
            crate::jobs::create_watch_check_job(&state, 1),
            crate::jobs::create_watch_check_job(&other, 1),
        );
        let (id, created) = first.unwrap();
        let (other_id, other_created) = second.unwrap();
        assert_eq!(id, other_id);
        assert_ne!(created, other_created);

        let (pending, _) = crate::jobs::create_watch_check_job(&state, 2)
            .await
            .unwrap();
        state
            .db
            .with(|conn| jobs::set_state(conn, id, "running", None))
            .unwrap();
        let held = lock(&state, 1).await.unwrap().unwrap();
        assert_eq!(crate::jobs::worker::reconcile(&other).await.unwrap(), 0);
        drop(held);
        assert_eq!(crate::jobs::worker::reconcile(&other).await.unwrap(), 1);
        state
            .db
            .with(|conn| {
                assert_eq!(jobs::get(conn, id)?.unwrap().state, "failed");
                assert_eq!(jobs::get(conn, pending)?.unwrap().state, "pending");
                Ok(())
            })
            .unwrap();
        assert!(
            crate::jobs::create_watch_check_job(&other, 1)
                .await
                .unwrap()
                .1
        );
    }
}
