//! Reclaim local media for confirmed sent posts whose archive is remote.
//!
//! The retention rule is file-level, not post-level: a blob's local file is
//! removed only when every enabled restorable sink's ledger holds an entry
//! for exactly this file (same role, same hash, same key) — the same plan a
//! re-upload would use. A post with a pending edit therefore keeps the files
//! its sinks do not have yet, while its already-mirrored files can go. Blobs
//! another post still needs (including every poster, which is derived locally
//! and never archived) always stay.
//!
//! The sweep is crash-safe: the ledger rows are marked `archived_at` in one
//! transaction, then the files are unlinked. A crash between the two leaves
//! rows marked with files still present, and the next pass simply retries the
//! unlink; a failed unlink takes the mark back so the state stays honest.

use std::collections::{HashMap, HashSet};

use chrono::{Duration, Utc};

use crate::db::mirrors as mirror_db;
use crate::db::{archive, prune as prune_db};
use crate::error::{Error, Result};
use crate::state::AppState;

/// How many posts one background pass considers.
pub const PASS_LIMIT: i64 = 200;

/// A restored post keeps its files local for two weeks by default, so the
/// sweep does not undo the restore on its next pass.
pub const DEFAULT_KEEP_DAYS: i64 = 14;

/// One file whose local copy can be removed (or marked again after a retry).
#[derive(Debug, Clone)]
struct Planned {
    post_id: i64,
    file: prune_db::FileKey,
    path: std::path::PathBuf,
    bytes: i64,
    /// Marked archived by an earlier pass (a retry, or a re-import that
    /// brought the file back).
    already_archived: bool,
}

#[derive(Debug, Default)]
pub struct Report {
    /// Posts with at least one file reclaimed or reconciled.
    pub posts: usize,
    /// Files whose local copy was removed.
    pub files: usize,
    pub bytes: u64,
    /// Files already reclaimed whose local copy reappeared (re-imports).
    pub retries: usize,
    /// Files kept because a sink has not confirmed them.
    pub kept_mirroring: usize,
    /// Files kept because another post still uses them.
    pub kept_shared: usize,
    /// Files that could not be removed; their archived mark was taken back.
    pub failed: usize,
}

impl Report {
    pub fn describe(&self) -> String {
        if self.posts == 0 && self.kept_mirroring == 0 && self.kept_shared == 0 {
            return "nothing to reclaim".to_string();
        }
        let mut out = format!(
            "{} post(s) · {} file(s) · {} reclaimable",
            self.posts,
            self.files + self.retries,
            crate::model::format_bytes(self.bytes),
        );
        for (count, note) in [
            (self.kept_mirroring, "still mirroring"),
            (self.kept_shared, "shared with unarchived posts"),
            (self.failed, "failed to remove"),
        ] {
            if count > 0 {
                out.push_str(&format!(" · {count} {note}"));
            }
        }
        out
    }
}

/// Enabled sinks that keep a restorable copy, in config order.
fn restorable_sinks(state: &AppState) -> Vec<String> {
    super::sinks(state)
        .iter()
        .filter(|sink| sink.restorable())
        .map(|sink| sink.name().to_string())
        .collect()
}

/// The default order a restore picks its sink from: object storage first,
/// then drive mirrors.
const RESTORE_PREFERENCE: &[&str] = &["s3", "webdav", "local"];

/// Plan the retention pass: which files can be reclaimed right now.
async fn plan(state: &AppState, days: u32, limit: i64) -> Result<(Report, Vec<Planned>)> {
    let mut report = Report::default();
    let sink_names = restorable_sinks(state);
    if sink_names.is_empty() {
        return Ok((report, Vec::new()));
    }
    let cutoff = Utc::now() - Duration::days(i64::from(days));
    let candidates = state
        .db
        .call(move |conn| prune_db::candidates(conn, cutoff, limit))
        .await?;
    if candidates.is_empty() {
        return Ok((report, Vec::new()));
    }

    // files whose local copy must stay: another (non-candidate) post still
    // uses them, or they are posters, which are never archived
    let batch = candidates.clone();
    let protected = state
        .db
        .call(move |conn| prune_db::protected_hashes(conn, &batch))
        .await?;

    let mut planned: Vec<Planned> = Vec::new();
    let mut needed: HashSet<String> = HashSet::new();
    for post_id in candidates {
        let names = sink_names.clone();
        let (post, archived, ledgers) = state
            .db
            .call(move |conn| {
                let post = crate::db::media_merges::outgoing_post(conn, post_id)?;
                let archived = archive::blobs(conn, post_id, &post.media)?;
                let mut ledgers = Vec::with_capacity(names.len());
                for name in &names {
                    ledgers.push((name.clone(), mirror_db::files(conn, post_id, name)?));
                }
                Ok((post, archived, ledgers))
            })
            .await?;
        if post.media.is_empty() {
            continue;
        }
        let item = super::plan_with_archive(state, &post, &archived)?;
        for file in &item.files {
            let held_everywhere = ledgers.iter().all(|(_, rows)| {
                rows.iter().any(|row| {
                    row.role == file.role
                        && row.blob_hash == file.hash
                        && row.object_key == file.relative
                })
            });
            if !held_everywhere {
                report.kept_mirroring += 1;
                needed.insert(file.hash.clone());
                continue;
            }
            if protected.contains(&file.hash) {
                report.kept_shared += 1;
                needed.insert(file.hash.clone());
                continue;
            }
            let already_archived = ledgers.iter().any(|(_, rows)| {
                rows.iter().any(|row| {
                    row.role == file.role
                        && row.blob_hash == file.hash
                        && row.object_key == file.relative
                        && row.archived_at.is_some()
                })
            });
            planned.push(Planned {
                post_id,
                file: prune_db::FileKey {
                    role: file.role.to_string(),
                    hash: file.hash.clone(),
                    key: file.relative.clone(),
                },
                path: file.path.clone(),
                // a missing file with no mark only reconciles the ledger
                bytes: if file.missing { 0 } else { file.bytes },
                already_archived,
            });
        }
    }

    // a file shared with a post that still needs it locally stays
    let before = planned.len();
    planned.retain(|planned| !needed.contains(&planned.file.hash));
    report.kept_shared += before - planned.len();

    // one blob can back several planned entries (the same file under two
    // posts); count and unlink it once, but keep every post's ledger mark
    let mut seen: HashSet<String> = HashSet::new();
    for planned in &planned {
        if planned.bytes == 0 {
            continue; // reconciling the mark; the file is already gone
        }
        if !seen.insert(planned.file.hash.clone()) {
            continue; // the same blob, already counted and already unlinked
        }
        if planned.already_archived {
            report.retries += 1;
        } else {
            report.files += 1;
        }
        report.bytes += planned.bytes.max(0) as u64;
    }
    report.posts = planned
        .iter()
        .map(|planned| planned.post_id)
        .collect::<HashSet<_>>()
        .len();
    Ok((report, planned))
}

/// Preview the pass without touching anything.
pub async fn preview(state: &AppState, days: u32, limit: i64) -> Result<Report> {
    let (report, _) = plan(state, days, limit).await?;
    Ok(report)
}

/// Apply the retention pass under the exclusive storage lock: no drain can
/// re-upload while the ledger is being trusted for deletion.
pub async fn run(state: &AppState, days: u32, limit: i64) -> Result<Report> {
    let _lock = state.storage_cleanup().await?;
    run_locked(state, days, limit).await
}

/// The background sweep: skip the pass when the archive is busy.
pub async fn run_pass(state: &AppState, days: u32, limit: i64) -> Result<Report> {
    let Some(_lock) = state.try_storage_exclusive().await? else {
        tracing::debug!("storage prune skipped: archive busy");
        return Ok(Report::default());
    };
    run_locked(state, days, limit).await
}

async fn run_locked(state: &AppState, days: u32, limit: i64) -> Result<Report> {
    let (report, planned) = plan(state, days, limit).await?;
    if planned.is_empty() {
        return Ok(report);
    }

    // group by post and mark everything in one transaction: after it commits,
    // every marked row means the sink is (or is about to be) the only copy
    let by_post: HashMap<i64, Vec<prune_db::FileKey>> = {
        let mut map: HashMap<i64, Vec<prune_db::FileKey>> = HashMap::new();
        for planned in &planned {
            map.entry(planned.post_id)
                .or_default()
                .push(planned.file.clone());
        }
        map
    };
    state
        .db
        .call(move |conn| {
            for (post_id, files) in &by_post {
                prune_db::mark_archived(conn, *post_id, files)?;
            }
            Ok(())
        })
        .await?;

    let mut report = report;
    let mut unlinked: HashSet<String> = HashSet::new();
    for planned in &planned {
        if planned.bytes == 0 {
            continue; // only reconciling the mark; the file is already gone
        }
        // several posts may share one blob file; remove it once
        if !unlinked.insert(planned.file.hash.clone()) {
            continue;
        }
        match std::fs::remove_file(&planned.path) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                tracing::warn!("cannot remove {}: {err}", planned.path.display());
                report.failed += 1;
                let file = planned.file.clone();
                let post_id = planned.post_id;
                state
                    .db
                    .call(move |conn| prune_db::clear_archived(conn, post_id, &[file]))
                    .await?;
            }
        }
    }
    Ok(report)
}

#[derive(Debug, Default)]
pub struct RestoreReport {
    pub restored: usize,
    pub skipped: usize,
    pub failed: usize,
}

impl RestoreReport {
    pub fn describe(&self) -> String {
        let mut out = format!("{} file(s) restored", self.restored);
        if self.skipped > 0 {
            out.push_str(&format!(" · {} already local", self.skipped));
        }
        if self.failed > 0 {
            out.push_str(&format!(
                " · {} failed (hash mismatch or unreachable)",
                self.failed
            ));
        }
        out
    }
}

/// Bring a post's archived files back from one sink, verifying every hash.
///
/// The post then keeps its local files for `keep_days`, so the next retention
/// pass does not immediately reclaim them again.
pub async fn restore(
    state: &AppState,
    post_id: i64,
    role: Option<&str>,
    sink_name: Option<&str>,
    keep_days: i64,
) -> Result<(String, RestoreReport)> {
    let _lock = state.storage_cleanup().await?;

    let sinks: Vec<_> = super::sinks(state)
        .into_iter()
        .filter(|sink| sink.restorable())
        .collect();
    let sink = match sink_name {
        Some(name) => sinks
            .iter()
            .find(|sink| sink.name() == name)
            .ok_or_else(|| {
                Error::invalid(format!(
                    "no such restorable sink: {name} (enabled: {})",
                    sinks
                        .iter()
                        .map(|sink| sink.name())
                        .collect::<Vec<_>>()
                        .join(", ")
                ))
            })?,
        None => sinks
            .iter()
            .min_by_key(|sink| {
                RESTORE_PREFERENCE
                    .iter()
                    .position(|name| *name == sink.name())
                    .unwrap_or(RESTORE_PREFERENCE.len())
            })
            .ok_or_else(|| Error::invalid("no restorable storage sink is enabled"))?,
    };

    let rows = state
        .db
        .call({
            let sink_name = sink.name().to_string();
            move |conn| mirror_db::files(conn, post_id, &sink_name)
        })
        .await?;
    if rows.is_empty() {
        return Err(Error::NotFound(format!(
            "post #{post_id} has no archived files recorded for {}",
            sink.name()
        )));
    }

    let mut report = RestoreReport::default();
    let mut cleared: Vec<prune_db::FileKey> = Vec::new();
    for row in &rows {
        if let Some(role) = role
            && row.role != role
        {
            continue;
        }
        let ext = state
            .db
            .call({
                let hash = row.blob_hash.clone();
                move |conn| prune_db::blob_ext(conn, &hash)
            })
            .await?;
        let Some(ext) = ext else {
            report.failed += 1;
            tracing::warn!(hash = %row.blob_hash, "no blob catalogue entry; cannot restore");
            continue;
        };
        let path = state.blobs.path_for(&row.blob_hash, &ext);
        if path.is_file() && row.archived_at.is_none() {
            report.skipped += 1;
            continue;
        }
        let bytes = sink.fetch(&row.object_key).await?;
        let fetched = blake3::hash(&bytes).to_hex().to_string();
        if fetched != row.blob_hash {
            report.failed += 1;
            tracing::warn!(
                key = %row.object_key,
                "restored bytes do not match the ledger hash; leaving the file remote"
            );
            continue;
        }
        state.blobs.ingest_bytes(&bytes, &ext)?;
        let _ = state.blobs.write_thumb(&row.blob_hash, &bytes, 512);
        cleared.push(prune_db::FileKey {
            role: row.role.clone(),
            hash: row.blob_hash.clone(),
            key: row.object_key.clone(),
        });
        report.restored += 1;
    }
    let cleared = cleared.clone();
    state
        .db
        .call(move |conn| {
            if !cleared.is_empty() {
                prune_db::clear_archived(conn, post_id, &cleared)?;
            }
            prune_db::keep_local_until(
                conn,
                post_id,
                Utc::now() + Duration::days(keep_days.max(0)),
            )?;
            Ok(())
        })
        .await?;

    if report.failed > 0 {
        // not fatal: the operator sees which sink misbehaved
        tracing::warn!(post = post_id, "{}", report.describe());
    }
    Ok((sink.name().to_string(), report))
}
