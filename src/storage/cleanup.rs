//! Compact sent galleries, clear rejected galleries, and collect orphan files.
//!
//! Published media stays referenced here. Offloading verified remote-backed
//! files while preserving archive metadata is handled by [`super::prune`].

use crate::db::sql::{Connection, TransactionBehavior};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

use crate::blob::{BlobStore, Garbage, GcReport};
use crate::db::cleanup::{self as db, Candidate};
use crate::error::{Error, Result};
use crate::state::AppState;

pub const DEFAULT_AGE_DAYS: u32 = 30;

fn count_label(count: usize, one: &str) -> String {
    format!("{count} {one}{}", if count == 1 { "" } else { "s" })
}

#[derive(Deserialize, Serialize)]
pub struct Confirmation {
    pub cutoff: DateTime<Utc>,
    pub revision: String,
}

#[derive(Serialize)]
pub struct Preview {
    pub confirmation: Confirmation,
    pub posts: usize,
    pub suggestions: i64,
    pub files: usize,
    pub estimated_bytes: u64,
}

impl Preview {
    pub fn describe(&self) -> String {
        format!(
            "{} · {} · {} estimated reclaimable",
            count_label(self.posts, "eligible post"),
            count_label(self.suggestions.max(0) as usize, "suggestion"),
            crate::model::format_bytes(self.estimated_bytes),
        )
    }
}

pub struct Report {
    pub preview: Preview,
    pub files: GcReport,
}

impl Report {
    pub fn describe(&self) -> String {
        format!(
            "{} cleaned · {} removed · {} freed ({}, {}) · {} to retry",
            count_label(self.preview.posts, "post"),
            count_label(self.preview.suggestions.max(0) as usize, "suggestion"),
            crate::model::format_bytes(self.files.freed_bytes),
            count_label(self.files.removed_blobs, "blob"),
            count_label(self.files.removed_thumbs, "thumbnail"),
            count_label(self.files.failed_files, "file"),
        )
    }
}

pub fn cutoff(older_than_days: u32) -> Result<DateTime<Utc>> {
    Utc::now()
        .checked_sub_signed(Duration::days(i64::from(older_than_days)))
        .ok_or_else(|| Error::invalid("This cleanup age is out of range"))
}

fn plan(
    conn: &Connection,
    store: &BlobStore,
    cutoff: DateTime<Utc>,
) -> Result<(Preview, Vec<Candidate>, Garbage)> {
    let posts = db::candidates(conn, cutoff)?;
    let compacted: Vec<_> = posts
        .iter()
        .filter(|post| post.has_edits)
        .map(|post| post.id)
        .collect();
    let garbage = store.garbage(conn, &compacted)?;
    let estimated_bytes = garbage.estimated_bytes();
    let revision = blake3::hash(&serde_json::to_vec(&(
        cutoff,
        &posts,
        &garbage,
        estimated_bytes,
    ))?)
    .to_hex()
    .to_string();
    let preview = Preview {
        confirmation: Confirmation { cutoff, revision },
        posts: posts.len(),
        suggestions: posts.iter().map(|post| post.suggestions).sum(),
        files: garbage.file_count(),
        estimated_bytes,
    };
    Ok((preview, posts, garbage))
}

pub async fn preview(state: &AppState, days: u32) -> Result<Preview> {
    let cutoff = cutoff(days)?;
    let store = state.blobs.clone();
    state
        .db
        .call(move |conn| {
            let tx = conn.transaction()?;
            let (preview, _, _) = plan(&tx, &store, cutoff)?;
            Ok(preview)
        })
        .await
}

pub async fn run(
    state: &AppState,
    cutoff: DateTime<Utc>,
    revision: Option<String>,
    job: Option<i64>,
) -> Result<Report> {
    let lock = state.storage_cleanup().await?;
    let store = state.blobs.clone();
    state
        .db
        .call(move |conn| {
            let _lock = lock;
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if let Some(id) = job {
                crate::db::jobs::label_running(&tx, id, "checking cleanup preview")?;
            }
            let (preview, candidates, garbage) = plan(&tx, &store, cutoff)?;
            if revision.is_some_and(|expected| preview.confirmation.revision != expected) {
                return Err(Error::invalid(
                    "The archive changed. Preview cleanup again.",
                ));
            }
            db::apply(&tx, &candidates)?;
            if let Some(id) = job {
                crate::db::jobs::label_running(&tx, id, "reclaiming archive files")?;
            }
            tx.commit()?;
            let files = store.gc_matching(conn, Some(&garbage))?;
            Ok(Report { preview, files })
        })
        .await
}

pub async fn collect_orphans(state: &AppState) -> Result<GcReport> {
    let lock = state.storage_cleanup().await?;
    let store = state.blobs.clone();
    state
        .db
        .call(move |conn| {
            let _lock = lock;
            store.gc(conn)
        })
        .await
}

#[derive(Serialize)]
pub struct RejectedPreview {
    pub posts: usize,
    pub revision: String,
}

fn rejected_plan(galleries: &[db::RejectedGallery]) -> Result<RejectedPreview> {
    Ok(RejectedPreview {
        posts: galleries.len(),
        revision: blake3::hash(&serde_json::to_vec(galleries)?)
            .to_hex()
            .to_string(),
    })
}

pub async fn preview_rejected(state: &AppState) -> Result<RejectedPreview> {
    state
        .db
        .call(|conn| {
            let tx = conn.transaction()?;
            rejected_plan(&db::rejected_galleries(&tx, false)?)
        })
        .await
}

pub async fn clear_rejected(state: &AppState, revision: String, job: i64) -> Result<String> {
    let lock = state.storage_cleanup().await?;
    let store = state.blobs.clone();
    state
        .db
        .call(move |conn| {
            let _lock = lock;
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let galleries = db::rejected_galleries(&tx, true)?;
            if rejected_plan(&galleries)?.revision != revision {
                return Err(Error::invalid(
                    "Rejected media changed. Preview it again before clearing.",
                ));
            }
            let ids: Vec<_> = galleries.iter().map(|gallery| gallery.id).collect();
            if ids.is_empty() {
                return Err(Error::invalid("No rejected media to clear"));
            }
            let hashes = crate::db::prune::owned_hashes_for_posts(&tx, &ids)?
                .into_iter()
                .collect();
            db::clear_rejected_galleries(&tx, &ids)?;
            crate::db::jobs::label_running(&tx, job, "reclaiming rejected media files")?;
            tx.commit()?;
            let files = store.gc_for_hashes(conn, &hashes)?;
            let mut message = format!(
                "Cleared media from {} · {} freed locally",
                count_label(ids.len(), "rejected post"),
                crate::model::format_bytes(files.freed_bytes),
            );
            if files.failed_files > 0 {
                message.push_str(&format!(
                    " · {} could not be removed (run gc to retry)",
                    count_label(files.failed_files, "file"),
                ));
            }
            Ok(message)
        })
        .await
}
