//! Mirror imported posts to external storage: a local folder, a WebDAV drive,
//! an S3-compatible bucket, or a Telegram channel used as a backup drive.
//!
//! Every restorable sink receives the same [`MirrorPost`]: the outgoing media
//! files with a stable relative path plus a `post.json` sidecar, so the export
//! stays portable whichever sink you pick. The full archive of a post also
//! carries its `originals/` (imported files that are no longer published) and
//! `edits/` (merge and compression outputs), and [`db::archive`] classifies
//! which blob plays which role. The Telegram sink mirrors the published
//! gallery only.
use crate::db::sql::TransactionBehavior;

pub mod cleanup;
pub mod local;
pub mod prune;
pub mod remote;
pub mod s3;
pub mod stats;
pub mod telegram;
pub mod webdav;

use std::path::PathBuf;

use async_trait::async_trait;

use crate::db::archive::{ArchivedBlob, PUBLISHED};
use crate::db::mirrors as mirror_db;
use crate::error::{Error, Result};
use crate::model::{Post, path_slug};
use crate::state::AppState;

#[derive(Debug, Clone)]
pub struct MirrorFile {
    /// Absolute path of the blob on disk. The file may be gone when the local
    /// copy was reclaimed; such files are skipped and never claimed in the
    /// mirror ledger.
    pub path: PathBuf,
    /// Path inside the sink, e.g. `pixiv/nightjar/123456/00.png`.
    pub relative: String,
    /// BLAKE3 hash of the blob, as the mirror ledger records it.
    pub hash: String,
    /// `published`, `originals` or `edits` (see [`crate::db::archive`]).
    pub role: &'static str,
    pub is_video: bool,
    pub bytes: i64,
    /// Set at plan time when the local blob file is missing.
    pub missing: bool,
}

#[derive(Debug, Clone)]
pub struct MirrorPost {
    pub post: Post,
    /// Directory of this post inside the sink: `<source>/<artist>/<source_id>`.
    pub dir: String,
    pub files: Vec<MirrorFile>,
    /// `post.json` contents.
    pub meta: String,
}

impl MirrorPost {
    pub fn total_bytes(&self) -> i64 {
        self.files.iter().map(|file| file.bytes).sum()
    }

    pub fn meta_name(&self) -> String {
        format!("{}/post.json", self.dir)
    }
}

/// Where one post goes: shared by every sink so exports look identical.
///
/// The plan covers the full archive of the post - the outgoing gallery at the
/// `NN.ext` keys plus the `originals/` and `edits/` role folders - and the
/// manifest lists every file with its role and hash.
pub async fn plan(state: &AppState, post: &Post) -> Result<MirrorPost> {
    let post_id = post.id;
    let outgoing = post.media.clone();
    let archive = state
        .db
        .call(move |conn| crate::db::archive::blobs(conn, post_id, &outgoing))
        .await?;
    plan_with_archive(state, post, &archive)
}

/// Shared by uploads and reclamation so both use the same ledger keys.
fn archive_dir(post: &Post) -> String {
    let artist = post
        .author
        .as_ref()
        .map(|author| author.display())
        .unwrap_or_else(|| "unknown".to_string());
    format!(
        "{}/{}/{}",
        path_slug(&post.source),
        path_slug(&artist),
        path_slug(&post.source_id)
    )
}

fn archive_key(dir: &str, blob: &ArchivedBlob) -> String {
    format!("{}/{}", dir, blob.file_name())
}

/// Build the mirror payload from an already classified archive. The plan is
/// deterministic, so a re-upload overwrites the same keys with the same
/// content.
pub fn plan_with_archive(
    state: &AppState,
    post: &Post,
    archive: &[ArchivedBlob],
) -> Result<MirrorPost> {
    if post.media.is_empty() {
        return Err(Error::invalid(format!("post #{} has no media", post.id)));
    }
    let dir = archive_dir(post);
    let mut files = Vec::with_capacity(archive.len());
    for blob in archive {
        let path = state.blobs.path_for(&blob.hash, &blob.ext);
        let missing = !path.is_file();
        files.push(MirrorFile {
            path,
            relative: archive_key(&dir, blob),
            hash: blob.hash.clone(),
            role: blob.role,
            is_video: crate::blob::is_video_ext(&blob.ext),
            bytes: blob.bytes,
            missing,
        });
    }

    let meta = serde_json::json!({
        "schema": 2,
        "id": post.id,
        "source": post.source,
        "source_id": post.source_id,
        "url": post.url,
        "title": post.title,
        "description": post.description,
        "tags": post.tags,
        "rating": post.rating.as_str(),
        "nsfw": post.rating.is_nsfw(),
        "artist": {
            "name": post.author.as_ref().and_then(|a| a.name.clone()),
            "handle": post.author.as_ref().and_then(|a| a.handle.clone()),
            "url": post.author.as_ref().and_then(|a| a.url.clone()),
        },
        "imported_at": post.imported_at.to_rfc3339(),
        "posted_at": post.posted_at.map(|at| at.to_rfc3339()),
        // the published gallery, for readers predating schema 2
        "files": files
            .iter()
            .filter(|file| file.role == PUBLISHED)
            .map(|file| file.relative.clone())
            .collect::<Vec<_>>(),
        // every archived file with the role it is stored under
        "archive": files.iter().map(|file| serde_json::json!({
            "role": file.role,
            "path": file.relative,
            "hash": file.hash,
            "bytes": file.bytes,
        })).collect::<Vec<_>>(),
    })
    .to_string();

    Ok(MirrorPost {
        post: post.clone(),
        dir,
        files,
        meta,
    })
}

/// Copy the outgoing gallery into a newly created directory using the mirror layout.
pub async fn share(state: &AppState, dir: &std::path::Path) -> Result<(usize, usize)> {
    let _storage = state.storage_read().await?;
    std::fs::create_dir(dir)?;
    let ids = state.db.call(|conn| crate::db::posts::ids(conn)).await?;
    let mut written = 0;
    let mut skipped = 0;
    for id in ids {
        let post = state
            .db
            .call(move |conn| crate::db::media_merges::outgoing_post(conn, id))
            .await?;
        if post.media.is_empty() {
            skipped += 1;
            continue;
        }
        let item = plan(state, &post).await?;
        std::fs::create_dir_all(dir.join(&item.dir))?;
        for file in &item.files {
            if file.missing {
                continue;
            }
            let dest = dir.join(&file.relative);
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::copy(&file.path, &dest)?;
        }
        std::fs::write(dir.join(item.meta_name()), &item.meta)?;
        written += 1;
    }
    Ok((written, skipped))
}

/// Durable checkpoint a sink may write after an independently delivered chunk.
pub type Progress<'a> = &'a mut (dyn FnMut(&str) + Send);

#[async_trait]
pub trait Sink: Send + Sync {
    fn name(&self) -> &'static str;
    /// One line for `storage ls` / `doctor`.
    fn describe(&self) -> String;
    /// Upload the post, returning an external id (path, URL or message ids).
    async fn put(&self, item: &MirrorPost) -> Result<String>;
    /// Upload with resumability. `resume_from` is the last checkpoint written
    /// for this mirror; `progress` persists a new one after each sent chunk.
    /// Sinks without chunk-level progress keep the default (no checkpoint).
    async fn put_resumable(
        &self,
        item: &MirrorPost,
        resume_from: Option<&str>,
        progress: Progress<'_>,
    ) -> Result<String> {
        let _ = (resume_from, progress);
        self.put(item).await
    }
    /// Whether a copy can be fetched back from this sink. Restorable sinks
    /// get mirror ledger rows; Telegram messages cannot be re-assembled into
    /// files, so it is not restorable and never blocks local reclamation.
    fn restorable(&self) -> bool {
        false
    }
    /// Fetch one file back from the sink, given the plan's relative path.
    /// Only restorable sinks implement it.
    async fn fetch(&self, relative: &str) -> Result<Vec<u8>> {
        let _ = relative;
        Err(Error::invalid(format!(
            "the {} sink cannot restore files",
            self.name()
        )))
    }
    /// Remove one file from this sink only (`storage remote rm`). The other
    /// sinks' copies and the local blob stay.
    async fn delete(&self, relative: &str) -> Result<()> {
        let _ = relative;
        Err(Error::invalid(format!(
            "the {} sink cannot delete files",
            self.name()
        )))
    }
    /// How many bytes of the plan this sink stores, for the mirror row.
    fn mirror_bytes(&self, item: &MirrorPost) -> i64 {
        item.files
            .iter()
            .filter(|file| !file.missing)
            .map(|file| file.bytes)
            .sum()
    }
    /// Best-effort connectivity check.
    async fn check(&self) -> Result<String> {
        Ok(self.describe())
    }
}

/// The sinks enabled in the config, in a stable order.
pub fn sinks(state: &AppState) -> Vec<Box<dyn Sink>> {
    let mut out: Vec<Box<dyn Sink>> = Vec::new();
    if let Some(local_cfg) = &state.cfg.storage.local {
        out.push(Box::new(local::LocalSink::new(
            local_cfg.path.clone(),
            state.cfg.storage_root(),
        )));
    }
    if let Some(webdav_cfg) = &state.cfg.storage.webdav {
        match crate::http::client(&state.cfg) {
            Ok(client) => out.push(Box::new(webdav::WebdavSink::new(
                client,
                webdav_cfg.clone(),
                state.cfg.storage_root(),
            ))),
            Err(err) => tracing::error!("webdav sink disabled: {err}"),
        }
    }
    if let Some(s3_cfg) = &state.cfg.storage.s3 {
        // S3 redirects would strip the request of the host-bound SigV4
        // signature, so this sink never follows them.
        match crate::http::client_with_redirects(&state.cfg, reqwest::redirect::Policy::none()) {
            Ok(client) => out.push(Box::new(s3::S3Sink::new(
                client,
                s3_cfg.clone(),
                state.cfg.storage_root(),
            ))),
            Err(err) => tracing::error!("s3 sink disabled: {err}"),
        }
    }
    if let Some(telegram_cfg) = &state.cfg.storage.telegram {
        match &state.transport {
            Some(transport) => out.push(Box::new(
                telegram::TelegramSink::new(transport.clone(), telegram_cfg.chat_id.clone())
                    .with_upload_limit(state.cfg.telegram_upload_limit()),
            )),
            None => tracing::warn!(
                "telegram storage sink needs a bot token; it is disabled for this run"
            ),
        }
    }
    out
}

/// Queue a post for every enabled sink.
pub async fn enqueue(state: &AppState, post_ids: &[i64]) -> Result<usize> {
    let sinks = sinks(state);
    if sinks.is_empty() || post_ids.is_empty() {
        return Ok(0);
    }
    let names: Vec<&'static str> = sinks.iter().map(|sink| sink.name()).collect();
    let ids = post_ids.to_vec();
    state
        .db
        .call(move |conn| {
            let mut queued = 0;
            for post_id in &ids {
                for sink in &names {
                    if mirror_db::enqueue(conn, *post_id, sink)? {
                        queued += 1;
                    }
                }
            }
            Ok(queued)
        })
        .await
}

/// Upload what is pending. Returns how many (post, sink) pairs succeeded.
pub async fn drain(state: &AppState, limit: i64) -> Result<usize> {
    drain_scoped(state, None, limit).await
}

/// [`drain`] for one sink, used by an explicit `storage sync --sink`.
pub async fn drain_scoped(
    state: &AppState,
    sink_filter: Option<&str>,
    limit: i64,
) -> Result<usize> {
    let sinks: Vec<Box<dyn Sink>> = match sink_filter {
        Some(name) => sinks(state)
            .into_iter()
            .filter(|sink| sink.name() == name)
            .collect(),
        None => sinks(state),
    };
    if sinks.is_empty() {
        return Ok(0);
    }
    let _storage = state.storage_read().await?;
    let pending_sink = sink_filter.map(str::to_string);
    let batch = state
        .db
        .call(move |conn| mirror_db::pending(conn, pending_sink.as_deref(), limit))
        .await?;

    let mut done = 0;
    for mirror in batch {
        let Some(sink) = sinks.iter().find(|sink| sink.name() == mirror.sink) else {
            let reason = "sink is no longer enabled";
            state
                .db
                .call({
                    let sink_name = mirror.sink.clone();
                    let post_id = mirror.post_id;
                    move |conn| mirror_db::mark_blocked(conn, post_id, &sink_name, reason)
                })
                .await?;
            continue;
        };
        let post_id = mirror.post_id;
        let sink_name = mirror.sink.clone();
        let post = state
            .db
            .call(move |conn| {
                let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
                let post = crate::db::media_merges::outgoing_post(&tx, post_id)?;
                if post.media.is_empty() {
                    mirror_db::block_empty(&tx, post_id, &sink_name)?;
                }
                tx.commit()?;
                Ok(post)
            })
            .await;
        let post = match post {
            Ok(post) => post,
            Err(crate::error::Error::NotFound(_)) => continue,
            Err(err) => return Err(err),
        };
        if post.media.is_empty() {
            continue;
        }

        // A chunked sink (Telegram) persists progress here, so a retry after a
        // crash or a partial failure resumes at the next group.
        let progress_state = state.clone();
        let progress_sink = sink.name().to_string();
        let mut progress = move |value: &str| {
            if let Err(err) = progress_state
                .db
                .with(|conn| mirror_db::set_external_id(conn, post_id, &progress_sink, value))
            {
                tracing::warn!(post = post_id, "cannot record mirror progress: {err}");
            }
        };

        match plan(state, &post).await {
            Ok(item) => {
                // A plan whose local bytes are gone may only be re-sent when
                // the sink already records every such file at the exact key,
                // and no write replaces an archived object with other content.
                if sink.restorable() {
                    let guard_files: Vec<(String, String, String, bool)> = item
                        .files
                        .iter()
                        .map(|file| {
                            (
                                file.role.to_string(),
                                file.hash.clone(),
                                file.relative.clone(),
                                !file.missing,
                            )
                        })
                        .collect();
                    let conflict = state
                        .db
                        .call({
                            let sink_name = sink.name().to_string();
                            move |conn| {
                                let planned: Vec<crate::db::archive::PlannedFile<'_>> = guard_files
                                    .iter()
                                    .map(|(role, hash, key, uploaded)| {
                                        crate::db::archive::PlannedFile {
                                            role,
                                            blob_hash: hash,
                                            object_key: key,
                                            bytes: 0,
                                            uploaded: *uploaded,
                                        }
                                    })
                                    .collect();
                                mirror_db::upload_conflict(conn, post_id, &sink_name, &planned)
                            }
                        })
                        .await?;
                    if let Some(conflict) = conflict {
                        let reason = conflict.detail.clone();
                        tracing::warn!(
                            post = post_id,
                            sink = sink.name(),
                            key = %conflict.object_key,
                            "mirror blocked: {reason}"
                        );
                        let sink_name = sink.name().to_string();
                        state
                            .db
                            .call(move |conn| {
                                mirror_db::mark_blocked(conn, post_id, &sink_name, &reason)
                            })
                            .await?;
                        continue;
                    }
                }
                match sink
                    .put_resumable(&item, mirror.external_id.as_deref(), &mut progress)
                    .await
                {
                    Ok(external_id) => {
                        let sink_name = sink.name().to_string();
                        let bytes = sink.mirror_bytes(&item);
                        let restorable = sink.restorable();
                        let plan_files = item.files.clone();
                        let recorded = state
                            .db
                            .call(move |conn| {
                                if restorable {
                                    let plan: Vec<crate::db::archive::PlannedFile<'_>> = plan_files
                                        .iter()
                                        .map(|file| crate::db::archive::PlannedFile {
                                            role: file.role,
                                            blob_hash: file.hash.as_str(),
                                            object_key: file.relative.as_str(),
                                            bytes: file.bytes,
                                            uploaded: !file.missing,
                                        })
                                        .collect();
                                    mirror_db::complete_upload(
                                        conn,
                                        post_id,
                                        &sink_name,
                                        Some(&external_id),
                                        bytes,
                                        &plan,
                                    )
                                } else {
                                    mirror_db::mark_done(
                                        conn,
                                        post_id,
                                        &sink_name,
                                        Some(&external_id),
                                        bytes,
                                    )
                                }
                            })
                            .await;
                        match recorded {
                            Ok(()) => {
                                tracing::info!(post = post_id, sink = sink.name(), "mirrored");
                                done += 1;
                            }
                            Err(err) => {
                                // The bytes reached the sink but the ledger did not.
                                // Keep the row retryable instead of done without proof.
                                tracing::warn!(
                                    post = post_id,
                                    sink = sink.name(),
                                    "cannot record mirror: {err}"
                                );
                                let reason = err.to_string();
                                let sink_name = sink.name().to_string();
                                state
                                    .db
                                    .call(move |conn| {
                                        mirror_db::mark_failed(conn, post_id, &sink_name, &reason)
                                    })
                                    .await?;
                            }
                        }
                    }
                    Err(err) => {
                        let partial = matches!(err, Error::Partial(_));
                        tracing::warn!(post = post_id, sink = sink.name(), "mirror failed: {err}");
                        let reason = err.to_string();
                        let sink_name = sink.name().to_string();
                        state
                            .db
                            .call(move |conn| {
                                if partial {
                                    mirror_db::mark_blocked(conn, post_id, &sink_name, &reason)
                                } else {
                                    mirror_db::mark_failed(conn, post_id, &sink_name, &reason)
                                }
                            })
                            .await?;
                    }
                }
            }
            Err(err) => {
                let reason = err.to_string();
                let sink_name = sink.name().to_string();
                state
                    .db
                    .call(move |conn| mirror_db::mark_failed(conn, post_id, &sink_name, &reason))
                    .await?;
            }
        }
    }
    Ok(done)
}

#[derive(Debug, Default)]
pub struct SyncSummary {
    pub queued: usize,
    pub uploaded: usize,
    pub skipped: usize,
    /// Distinct posts the scoped run considered, regardless of how many
    /// mirror rows it opened or re-opened.
    pub considered: usize,
}

/// Backfill: queue posts that still need a mirror, then upload them. Kept for
/// callers that do not scope the run to one sink.
pub async fn sync(
    state: &AppState,
    only_post: Option<i64>,
    limit: i64,
    dry_run: bool,
) -> Result<SyncSummary> {
    sync_scoped(state, None, only_post, limit, dry_run).await
}

/// Backfill posts that are missing a completed mirror on an enabled sink, and
/// rebuild completed restorable ledgers that are entirely empty.
///
/// Only an explicit sync calls this: the background drain never re-opens a
/// done row, so upgrading never triggers a silent full re-upload. Least
/// recently attempted posts come first, so repeated small `--limit` runs walk
/// the whole archive instead of re-touching the newest posts.
pub async fn sync_scoped(
    state: &AppState,
    sink_filter: Option<&str>,
    only_post: Option<i64>,
    limit: i64,
    dry_run: bool,
) -> Result<SyncSummary> {
    let all = sinks(state);
    let mut summary = SyncSummary::default();
    if all.is_empty() {
        return Ok(summary);
    }
    let sink_names: Vec<String> = all
        .iter()
        .filter(|sink| sink_filter.is_none_or(|name| sink.name() == name))
        .map(|sink| sink.name().to_string())
        .collect();
    if sink_names.is_empty() {
        return Err(Error::invalid(format!(
            "no such sink: {}",
            sink_filter.unwrap_or_default()
        )));
    }
    let restorable: Vec<String> = all
        .iter()
        .filter(|sink| sink_filter.is_none_or(|name| sink.name() == name) && sink.restorable())
        .map(|sink| sink.name().to_string())
        .collect();

    let targets = state
        .db
        .call({
            let sink_names = sink_names.clone();
            let restorable = restorable.clone();
            move |conn| {
                let sinks: Vec<&str> = sink_names.iter().map(String::as_str).collect();
                let restorable: Vec<&str> = restorable.iter().map(String::as_str).collect();
                mirror_db::backfill_targets(conn, &sinks, &restorable, only_post, limit.max(1))
            }
        })
        .await?;

    if dry_run {
        summary.queued = targets.len();
        summary.considered = targets.len();
        return Ok(summary);
    }

    let (opened, reopened) = state
        .db
        .call({
            let targets = targets.clone();
            let sink_names = sink_names.clone();
            let restorable = restorable.clone();
            move |conn| {
                let sinks: Vec<&str> = sink_names.iter().map(String::as_str).collect();
                let restorable: Vec<&str> = restorable.iter().map(String::as_str).collect();
                let opened = mirror_db::enqueue_many(conn, &targets, &sinks)?;
                let reopened = mirror_db::requeue_unbackfilled(conn, &targets, &restorable)?;
                Ok((opened, reopened))
            }
        })
        .await?;
    summary.considered = targets.len();
    summary.queued = opened + reopened;
    summary.uploaded = drain_scoped(state, sink_filter, limit.max(1)).await?;
    summary.skipped = targets
        .len()
        .saturating_sub(summary.queued.min(targets.len()));
    Ok(summary)
}

/// Per-sink totals for `storage ls` and the dashboard.
pub fn summary(state: &AppState) -> Result<Vec<(String, String, i64)>> {
    state.db.with(|conn| mirror_db::summary(conn))
}

/// Test fixtures shared by the sink tests.
#[cfg(test)]
pub mod tests_support {
    use super::*;
    use crate::model::{Author, MediaItem, PostState, Rating};
    use chrono::Utc;

    /// A planned post whose files really exist on disk: the published gallery
    /// plus one archived original, as an edited post would plan.
    pub fn sample_mirror(dir: &tempfile::TempDir) -> MirrorPost {
        let png = dir.path().join("src-00.png");
        let mp4 = dir.path().join("src-01.mp4");
        let original = dir.path().join("src-orig.png");
        std::fs::write(&png, b"png-bytes").unwrap();
        std::fs::write(&mp4, b"mp4-bytes").unwrap();
        std::fs::write(&original, b"orig-bytes").unwrap();
        let post = sample_post();
        MirrorPost {
            dir: "pixiv/nightjar/123456".to_string(),
            files: vec![
                MirrorFile {
                    path: png,
                    relative: "pixiv/nightjar/123456/00.png".to_string(),
                    hash: "hash0".to_string(),
                    role: crate::db::archive::PUBLISHED,
                    is_video: false,
                    bytes: 9,
                    missing: false,
                },
                MirrorFile {
                    path: mp4,
                    relative: "pixiv/nightjar/123456/01.mp4".to_string(),
                    hash: "hash1".to_string(),
                    role: crate::db::archive::PUBLISHED,
                    is_video: true,
                    bytes: 9,
                    missing: false,
                },
                MirrorFile {
                    path: original,
                    relative: "pixiv/nightjar/123456/originals/orig.png".to_string(),
                    hash: "orig".to_string(),
                    role: crate::db::archive::ORIGINALS,
                    is_video: false,
                    bytes: 10,
                    missing: false,
                },
            ],
            meta: serde_json::json!({
                "id": post.id,
                "source_id": post.source_id,
                "schema": 2,
                "files": ["pixiv/nightjar/123456/00.png", "pixiv/nightjar/123456/01.mp4"],
                "archive": [
                    {"role": "published", "path": "pixiv/nightjar/123456/00.png", "hash": "hash0", "bytes": 9},
                    {"role": "published", "path": "pixiv/nightjar/123456/01.mp4", "hash": "hash1", "bytes": 9},
                    {"role": "originals", "path": "pixiv/nightjar/123456/originals/orig.png", "hash": "orig", "bytes": 10},
                ],
            })
            .to_string(),
            post,
        }
    }

    pub fn sample_post() -> Post {
        Post {
            id: 7,
            source: "pixiv".into(),
            source_id: "123456".into(),
            url: Some("https://www.pixiv.net/artworks/123456".into()),
            caption_url: None,
            author: Some(Author {
                id: 1,
                source: "pixiv".into(),
                source_id: "42".into(),
                name: Some("Nightjar".into()),
                handle: Some("nightjar".into()),
                url: Some("https://www.pixiv.net/users/42".into()),
                blocked: false,
                credit: None,
            }),
            title: Some("Quiet harbour".into()),
            description: Some("4am".into()),
            rating: Rating::Sfw,
            posted_at: None,
            imported_at: Utc::now(),
            nsfw_override: None,
            state: PostState::Approved,
            notes: None,
            tags: vec!["original".into(), "landscape".into()],
            media: (0..2)
                .map(|ordinal| MediaItem {
                    id: ordinal as i64 + 1,
                    post_id: 7,
                    ordinal: ordinal as i64,
                    blob_hash: format!("hash{ordinal}"),
                    ext: if ordinal == 1 {
                        "mp4".into()
                    } else {
                        "png".into()
                    },
                    mime: None,
                    width: Some(800),
                    height: Some(600),
                    bytes: 1024,
                    is_video: ordinal == 1,
                    poster_hash: None,
                    sensitive: false,
                    meta_json: None,
                })
                .collect(),
        }
    }

    fn state() -> AppState {
        let dir = tempfile::tempdir().unwrap();
        let cfg = crate::config::Config::load_from_home(dir.path().to_path_buf()).unwrap();
        std::mem::forget(dir);
        AppState::open(cfg, None).unwrap()
    }

    #[tokio::test]
    async fn layout_is_stable_and_portable() {
        let state = state();
        // plan() checks the blob store for each file; give the sample hashes
        // real files so the plan records them as present
        for media in &sample_post().media {
            let path = state.blobs.path_for(&media.blob_hash, &media.ext);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"x").unwrap();
        }
        let planned = plan(&state, &sample_post()).await.unwrap();
        assert_eq!(planned.dir, "pixiv/nightjar/123456");
        assert_eq!(planned.files[0].relative, "pixiv/nightjar/123456/00.png");
        assert_eq!(planned.files[1].relative, "pixiv/nightjar/123456/01.mp4");
        assert!(planned.files[1].is_video);
        assert_eq!(planned.meta_name(), "pixiv/nightjar/123456/post.json");
        assert_eq!(planned.total_bytes(), 2048);

        let meta: serde_json::Value = serde_json::from_str(&planned.meta).unwrap();
        assert_eq!(meta["schema"], 2);
        assert_eq!(meta["source"], "pixiv");
        assert_eq!(meta["artist"]["name"], "Nightjar");
        assert_eq!(meta["tags"][1], "landscape");
        assert_eq!(meta["files"][0], "pixiv/nightjar/123456/00.png");
        // a post with no edits archives only its published gallery
        assert_eq!(meta["archive"].as_array().unwrap().len(), 2);
        assert_eq!(meta["archive"][0]["role"], "published");
        assert_eq!(planned.files[0].hash, "hash0");
        assert!(!planned.files[0].missing);
    }

    #[tokio::test]
    async fn unknown_artist_and_odd_names_are_slugged() {
        let state = state();
        let mut post = sample_post();
        post.author = None;
        post.source_id = "a b/c".into();
        let planned = plan(&state, &post).await.unwrap();
        assert_eq!(planned.dir, "pixiv/unknown/a-b-c");
    }

    #[tokio::test]
    async fn posts_without_media_are_rejected() {
        let state = state();
        let mut post = sample_post();
        post.media.clear();
        assert!(plan(&state, &post).await.is_err());
    }
}
