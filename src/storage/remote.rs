//! Remove archived role files from one sink (`storage remote rm`).
//!
//! The extra copies a mirror uploads - `originals/` and `edits/` - can be
//! deleted from a single sink without touching any other copy. The ledger is
//! the source of truth for what a sink holds, so both the preview and the
//! deletion work from `mirror_files` rows: an object that is not recorded was
//! never (or no longer) this sink's to delete.
//!
//! Deletion is permanent. When a file's local copy is gone and no other sink
//! holds it, the preview says so: that object is the last copy of the file.

use crate::db::mirrors as mirror_db;
use crate::db::prune as prune_db;
use crate::error::{Error, Result};
use crate::state::AppState;

/// A file this removal would delete from the sink.
#[derive(Debug, Clone)]
pub struct Target {
    pub post_id: i64,
    pub role: String,
    pub hash: String,
    pub key: String,
    pub bytes: i64,
    /// The local copy is gone and no other sink holds the file: deleting it
    /// loses the content.
    pub last_copy: bool,
}

#[derive(Debug, Default)]
pub struct Preview {
    pub objects: usize,
    pub posts: usize,
    pub bytes: u64,
    /// Objects with another copy somewhere (local or another sink).
    pub kept_copies: usize,
    /// Objects that would be gone for good.
    pub last_copies: usize,
}

impl Preview {
    pub fn describe(&self) -> String {
        let mut out = format!(
            "{} object(s) · {} post(s) · {}",
            self.objects,
            self.posts,
            crate::model::format_bytes(self.bytes),
        );
        if self.last_copies > 0 {
            out.push_str(&format!(
                " · WARNING: {} would be the last copy of the file",
                self.last_copies
            ));
        }
        out
    }
}

#[derive(Debug, Default)]
pub struct Removal {
    pub removed: usize,
    pub failed: usize,
}

impl Removal {
    pub fn describe(&self) -> String {
        format!(
            "{} object(s) removed · {} failed",
            self.removed, self.failed
        )
    }
}

/// Resolve what one role removal would touch.
///
/// `role` is `originals` or `edits`; with `include_published` (edits only),
/// published files whose current version is a merge or compression derivative
/// are included as well.
pub async fn targets(
    state: &AppState,
    sink_name: &str,
    role: &str,
    post: Option<i64>,
    include_published: bool,
) -> Result<(String, Vec<Target>, Preview)> {
    if !matches!(
        role,
        crate::db::archive::ORIGINALS | crate::db::archive::EDITS
    ) {
        return Err(Error::invalid(format!(
            "role must be {} or {}",
            crate::db::archive::ORIGINALS,
            crate::db::archive::EDITS
        )));
    }
    if include_published && role != crate::db::archive::EDITS {
        return Err(Error::invalid(
            "--include-published only applies to role edits",
        ));
    }
    let sink = super::sinks(state)
        .into_iter()
        .find(|sink| sink.restorable() && sink.name() == sink_name)
        .ok_or_else(|| {
            Error::invalid(format!(
                "no such restorable sink: {sink_name} (this cleanup needs a file sink)"
            ))
        })?;

    let rows = state
        .db
        .call({
            let sink_name = sink_name.to_string();
            let role = role.to_string();
            move |conn| {
                mirror_db::files_for_cleanup(conn, &sink_name, &role, post, include_published)
            }
        })
        .await?;

    let mut targets = Vec::with_capacity(rows.len());
    let mut preview = Preview::default();
    for row in rows {
        let local = state
            .db
            .call({
                let hash = row.blob_hash.clone();
                move |conn| prune_db::blob_ext(conn, &hash)
            })
            .await
            .ok()
            .flatten()
            .map(|ext| state.blobs.path_for(&row.blob_hash, &ext).is_file())
            .unwrap_or(false);
        let last_copy = row.other_copies == 0 && !local;
        preview.bytes += row.bytes.max(0) as u64;
        if last_copy {
            preview.last_copies += 1;
        } else {
            preview.kept_copies += 1;
        }
        targets.push(Target {
            post_id: row.post_id,
            role: row.role,
            hash: row.blob_hash,
            key: row.object_key,
            bytes: row.bytes,
            last_copy,
        });
    }
    preview.objects = targets.len();
    preview.posts = targets
        .iter()
        .map(|target| target.post_id)
        .collect::<std::collections::HashSet<_>>()
        .len();
    Ok((sink.describe(), targets, preview))
}

/// Delete the resolved targets from the sink and forget their ledger rows.
/// A failed deletion keeps its row, so the ledger stays truthful.
pub async fn remove(state: &AppState, sink_name: &str, targets: &[Target]) -> Result<Removal> {
    // The ledger is about to stop proving a remote copy. Hold the same
    // exclusive lock as reclamation so a prune pass cannot trust and unlink a
    // local file while this deletion removes its proof and object.
    let _lock = state.storage_cleanup().await?;
    let sink = super::sinks(state)
        .into_iter()
        .find(|sink| sink.restorable() && sink.name() == sink_name)
        .ok_or_else(|| Error::invalid(format!("no such restorable sink: {sink_name}")))?;

    let mut removal = Removal::default();
    let mut removed: Vec<(i64, String, String, String)> = Vec::new();
    for target in targets {
        match sink.delete(&target.key).await {
            Ok(()) => {
                removed.push((
                    target.post_id,
                    target.role.clone(),
                    target.hash.clone(),
                    target.key.clone(),
                ));
                removal.removed += 1;
            }
            Err(err) => {
                removal.failed += 1;
                tracing::warn!("cannot remove {} from {}: {err}", target.key, sink_name);
            }
        }
    }
    if !removed.is_empty() {
        let sink_name = sink_name.to_string();
        state
            .db
            .call(move |conn| {
                let rows: Vec<(i64, &str, &str, &str)> = removed
                    .iter()
                    .map(|(post_id, role, hash, key)| {
                        (*post_id, role.as_str(), hash.as_str(), key.as_str())
                    })
                    .collect();
                mirror_db::remove_files(conn, &sink_name, &rows)
            })
            .await?;
    }
    Ok(removal)
}
