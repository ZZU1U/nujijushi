//! Run image edits outside the request and commit only against their selected gallery.
use crate::db::sql::TransactionBehavior;

use crate::db::{
    jobs::Job,
    media_merges::{self, Intent, Rendition},
};
use crate::error::{Error, Result};
use crate::media::compress::Compression;
use crate::state::AppState;

use super::JobReport;

pub(super) async fn run(state: &AppState, job: &Job) -> Result<JobReport> {
    let _storage = state.storage_read().await?;
    let post_id = job
        .post_id
        .ok_or_else(|| Error::invalid("Missing merge post ID"))?;
    let job_id = job.id;
    let payload = job.payload.clone().unwrap_or_default();
    let (_, _, _, _, compression) = parse(&payload)?;
    let panels = state
        .db
        .call({
            let payload = payload.clone();
            move |conn| {
                let (first_id, last_id, version, selected, _) = parse(&payload)?;
                media_merges::panels(
                    conn,
                    &Intent {
                        post_id,
                        first_id,
                        last_id,
                        version,
                        selected: selected.as_deref(),
                    },
                )
            }
        })
        .await?;
    let paths = panels
        .iter()
        .map(|panel| state.blobs.path_for(&panel.blob_hash, &panel.ext))
        .collect::<Vec<_>>();
    let limit = state.cfg.max_upload_bytes;
    let db = state.db.clone();
    let total = job.total;
    let (bytes, thumbnail) = tokio::task::spawn_blocking(move || {
        let bytes = crate::media::merge::stitch(&paths, limit, compression, |count| {
            db.with(|conn| crate::db::jobs::progress(conn, job_id, count as i64, total))
        })?;
        with_thumbnail(bytes)
    })
    .await??;
    let store = state.blobs.clone();
    let message = state
        .db
        .call(move |conn| {
            let (first_id, last_id, version, selected, _) = parse(&payload)?;
            media_merges::finish(
                conn,
                &store,
                job_id,
                &Intent {
                    post_id,
                    first_id,
                    last_id,
                    version,
                    selected: selected.as_deref(),
                },
                Rendition {
                    bytes: &bytes,
                    ext: if compression.is_some() { "jpg" } else { "png" },
                    thumbnail: &thumbnail,
                },
            )
        })
        .await?;
    Ok(JobReport::Done {
        message,
        post_id: Some(post_id),
    })
}

pub(super) async fn compress(state: &AppState, job: &Job) -> Result<JobReport> {
    let invalid = || Error::invalid("Invalid image compression request");
    let post_id = job.post_id.ok_or_else(invalid)?;
    let payload = job.payload.as_deref().ok_or_else(invalid)?;
    let mut parts = payload.split(':');
    let selection = parts.next().ok_or_else(invalid)?;
    let version = parts
        .next()
        .filter(|part| part.len() == 64)
        .ok_or_else(invalid)?
        .to_owned();
    let settings = parse_compression(parts)?;
    if selection == "all" {
        return compress_all(state, job.id, post_id, version, settings).await;
    }
    let _storage = state.storage_read().await?;
    let media_id = selection.parse().map_err(|_| invalid())?;
    let input = state
        .db
        .call({
            let version = version.clone();
            move |conn| media_merges::compression_input(conn, post_id, media_id, &version)
        })
        .await?;
    let path = state.blobs.path_for(&input.blob_hash, &input.ext);
    let limit = state.cfg.max_upload_bytes;
    let (bytes, thumbnail) = tokio::task::spawn_blocking(move || {
        with_thumbnail(crate::media::compress::compress(&path, settings, limit)?)
    })
    .await??;
    let job_id = job.id;
    let store = state.blobs.clone();
    let message = state
        .db
        .call(move |conn| {
            media_merges::finish_compression(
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
                Rendition {
                    bytes: &bytes,
                    ext: "jpg",
                    thumbnail: &thumbnail,
                },
            )
        })
        .await?;
    Ok(JobReport::Done {
        message,
        post_id: Some(post_id),
    })
}

struct StagedRenditions(std::path::PathBuf);

impl Drop for StagedRenditions {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn compress_all(
    state: &AppState,
    job_id: i64,
    post_id: i64,
    version: String,
    settings: Compression,
) -> Result<JobReport> {
    let storage = state.storage_read().await?;
    let input_version = version.clone();
    let inputs = state
        .db
        .call(move |conn| media_merges::batch_compression_input(conn, post_id, &input_version))
        .await?;
    let store = state.blobs.clone();
    let db = state.db.clone();
    let limit = state.cfg.max_upload_bytes;
    let dir = state
        .cfg
        .staging_dir()
        .join(format!("compress-{}", uuid::Uuid::new_v4()));
    let message = tokio::task::spawn_blocking(move || {
        let _storage = storage;
        std::fs::create_dir(&dir)?;
        let staged = StagedRenditions(dir);
        let total = inputs.len() as i64;
        let mut outputs = Vec::with_capacity(inputs.len());
        for (index, input) in inputs.into_iter().enumerate() {
            let position = index + 1;
            let stage_image = || -> Result<_> {
                let Some(input) = input else { return Ok(None) };
                let path = store.path_for(&input.blob_hash, &input.ext);
                let Some(jpeg) = crate::media::compress::compress_still(&path, settings, limit)?
                else {
                    return Ok(None);
                };
                let (jpeg, thumb) = with_thumbnail(jpeg)?;
                let path = staged.0.join(format!("{position}.jpg"));
                let thumb_path = staged.0.join(format!("{position}.webp"));
                std::fs::write(&path, jpeg)?;
                std::fs::write(&thumb_path, thumb)?;
                Ok(Some((path, thumb_path)))
            };
            outputs.push(
                stage_image()
                    .map_err(|error| Error::other(format!("Image {position}: {error}")))?,
            );
            db.with(|conn| crate::db::jobs::progress(conn, job_id, position as i64, total))?;
        }
        db.with(|conn| {
            media_merges::finish_batch_compression(
                conn, &store, job_id, post_id, &version, &outputs,
            )
        })
    })
    .await??;
    Ok(JobReport::Done {
        message,
        post_id: Some(post_id),
    })
}

/// Fit imported still images for Telegram, keeping the originals. Returns the
/// number of derivatives actually stored.
pub(super) async fn auto_fit(state: &AppState, post_id: i64) -> Result<usize> {
    let limit = state.cfg.max_upload_bytes;
    let photo_limit = crate::media::compress::photo_limit(limit);
    let (version, inputs, needed) = state
        .db
        .call(move |conn| {
            let post = crate::db::posts::get(conn, post_id)?;
            let version = media_merges::edit_version(conn, post_id, &post.media)?;
            let inputs = media_merges::batch_compression_input(conn, post_id, &version)?;
            if inputs.len() != post.media.len() {
                return Err(Error::invalid("Invalid gallery layout"));
            }
            let needed = post
                .media
                .iter()
                .map(|media| {
                    !media.is_video
                        && (media.bytes.max(0) as u64 > photo_limit
                            || media
                                .width
                                .zip(media.height)
                                .is_some_and(|(width, height)| {
                                    crate::media::compress::geometry_error(width, height).is_some()
                                }))
                })
                .collect::<Vec<_>>();
            Ok((version, inputs, needed))
        })
        .await?;
    if !needed.iter().any(|needed| *needed) {
        return Ok(0);
    }

    let storage = state.storage_read().await?;
    let store = state.blobs.clone();
    let db = state.db.clone();
    let dir = state
        .cfg
        .staging_dir()
        .join(format!("auto-fit-{}", uuid::Uuid::new_v4()));
    let settings = Compression::new(85, true)?;
    tokio::task::spawn_blocking(move || {
        let _storage = storage;
        std::fs::create_dir(&dir)?;
        let staged = StagedRenditions(dir);
        let mut outputs = Vec::with_capacity(inputs.len());
        for (index, input) in inputs.into_iter().enumerate() {
            if !needed[index] {
                outputs.push(None);
                continue;
            }
            let Some(input) = input else {
                outputs.push(None);
                continue;
            };
            let path = store.path_for(&input.blob_hash, &input.ext);
            let position = index + 1;
            let rendition = crate::media::compress::compress_still(&path, settings, limit)
                .and_then(|jpeg| jpeg.map(with_thumbnail).transpose());
            let (jpeg, thumb) = match rendition {
                Ok(Some(rendition)) => rendition,
                Ok(None) => {
                    outputs.push(None);
                    continue;
                }
                Err(err) => {
                    tracing::warn!(
                        post = post_id,
                        position,
                        "auto-fit for Telegram failed: {err}"
                    );
                    outputs.push(None);
                    continue;
                }
            };
            let path = staged.0.join(format!("{position}.jpg"));
            let thumb_path = staged.0.join(format!("{position}.webp"));
            std::fs::write(&path, jpeg)?;
            std::fs::write(&thumb_path, thumb)?;
            outputs.push(Some((path, thumb_path)));
        }
        if outputs.iter().all(Option::is_none) {
            return Ok(0);
        }
        db.with(|conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let saved =
                media_merges::apply_batch_compression(&tx, &store, post_id, &version, &outputs)?;
            tx.commit()?;
            Ok(saved)
        })
    })
    .await?
}

fn with_thumbnail(bytes: Vec<u8>) -> Result<(Vec<u8>, Vec<u8>)> {
    let thumbnail = crate::blob::encode_thumbnail(&bytes, 512)?
        .ok_or_else(|| Error::other("Could not generate a thumbnail for the edited image"))?;
    Ok((bytes, thumbnail))
}

type ParsedMerge<'a> = (i64, i64, &'a str, Option<Vec<i64>>, Option<Compression>);

fn parse(payload: &str) -> Result<ParsedMerge<'_>> {
    let invalid = || Error::invalid("Invalid media merge request");
    let mut parts = payload.split(':').peekable();
    let selection = parts.next().ok_or_else(invalid)?;
    let (first_id, last_id, selected) = if selection.contains(',') {
        let ids = selection
            .split(',')
            .map(str::parse::<i64>)
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|_| invalid())?;
        (0, 0, Some(ids))
    } else {
        (
            selection.parse().map_err(|_| invalid())?,
            parts
                .next()
                .and_then(|part| part.parse().ok())
                .ok_or_else(invalid)?,
            None,
        )
    };
    let version = parts
        .next()
        .filter(|part| part.len() == 64)
        .ok_or_else(invalid)?;
    let compression = parts
        .peek()
        .is_some()
        .then(|| parse_compression(parts))
        .transpose()?;
    Ok((first_id, last_id, version, selected, compression))
}

fn parse_compression<'a>(mut parts: impl Iterator<Item = &'a str>) -> Result<Compression> {
    let parsed = (parts.next(), parts.next(), parts.next());
    match parsed {
        (Some(quality), Some(fit), None) => {
            let quality = quality
                .parse()
                .map_err(|_| Error::invalid("Invalid JPEG quality"))?;
            let fit = fit
                .parse()
                .map_err(|_| Error::invalid("Invalid compression mode"))?;
            Compression::new(quality, fit)
        }
        _ => Err(Error::invalid("Invalid image compression request")),
    }
}
