//! Prepare a publishing MP4 without replacing the archived original video.

use std::path::PathBuf;

use crate::db::jobs::Job;
use crate::db::media_merges::{self, Intent, VideoRendition};
use crate::error::{Error, Result};
use crate::state::AppState;

use super::JobReport;

struct WorkingDir(PathBuf);

impl Drop for WorkingDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(super) async fn run(state: &AppState, job: &Job) -> Result<JobReport> {
    let invalid = || Error::invalid("Invalid video compression request");
    let post_id = job.post_id.ok_or_else(invalid)?;
    let payload = job.payload.as_deref().ok_or_else(invalid)?;
    let mut parts = payload.split(':');
    let media_id = parts
        .next()
        .and_then(|part| part.parse::<i64>().ok())
        .filter(|id| *id > 0)
        .ok_or_else(invalid)?;
    let version = parts
        .next()
        .filter(|part| part.len() == 64 && part.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .ok_or_else(invalid)?
        .to_owned();
    if parts.next().is_some() {
        return Err(invalid());
    }

    let storage = state.storage_read().await?;
    let input = state
        .db
        .call({
            let version = version.clone();
            move |conn| media_merges::video_compression_input(conn, post_id, media_id, &version)
        })
        .await?;
    let input_path = state.blobs.path_for(&input.blob_hash, &input.ext);
    if !input_path.is_file() {
        return Err(Error::invalid(format!(
            "The original video is not on this machine. Restore it first: nujijushi storage restore --post {post_id}"
        )));
    }

    let dir = state
        .cfg
        .staging_dir()
        .join(format!("fit-video-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&dir)?;
    let working = WorkingDir(dir);
    let output = working.0.join("fitted.mp4");
    // A manually fitted copy remains cloud-compatible even when a local Bot
    // API server permits sending the much larger original without conversion.
    let limit = state.cfg.max_upload_bytes.min(50_000_000);
    let info =
        crate::media::video_compress::compress(&state.cfg, &input_path, &output, limit).await?;
    let store = state.blobs.clone();
    let job_id = job.id;
    let message = state
        .db
        .call(move |conn| {
            // Keep the staging directory and storage lease alive until the
            // blocking transaction really finishes, even if its await is cancelled.
            let _working = working;
            let _storage = storage;
            media_merges::finish_video_compression(
                conn,
                &store,
                job_id,
                &Intent {
                    post_id,
                    first_id: media_id,
                    last_id: media_id,
                    version: &version,
                    selected: None,
                },
                VideoRendition {
                    path: &output,
                    width: info.width,
                    height: info.height,
                    poster_hash: None,
                },
            )
        })
        .await?;
    Ok(JobReport::Done {
        message,
        post_id: Some(post_id),
    })
}
