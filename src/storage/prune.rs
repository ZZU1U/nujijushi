//! Reclaim local media for confirmed sent posts whose archive is remote.
//!
//! The retention rule is file-level, not post-level: a blob's local file is
//! removed only when every *configured* restorable sink's ledger holds an entry
//! for exactly this file (same role, same hash, same key) — the same plan a
//! re-upload would use. "Configured" is deliberately wider than "a sink object
//! could be built": a sink whose HTTP client failed to build or that the worker
//! omitted must still block the deletion, so the pass derives the sink names
//! from the configuration and reads their ledger rows. A post with a pending
//! edit therefore keeps the files its sinks do not have yet, while its
//! already-mirrored files can go. Blobs another post still needs (including
//! every poster, which is derived locally and never archived) always stay.
//!
//! A pass evaluates every eligible post before it applies its limit: the limit
//! bounds how many posts may actually be reclaimed, not how many rows are
//! inspected. That way a backlog of already-remote or permanently-unmirrored
//! oldest posts cannot starve newer posts forever. When a blob is shared by
//! several eligible posts whose sinks all hold it, deleting it marks every
//! owner's ledger in the same transaction instead of protecting the batch
//! forever.
//!
//! The sweep is crash-safe: the ledger rows are marked `archived_at` in one
//! transaction, then the files are unlinked. A crash between the two leaves
//! rows marked with files still present, and the next pass simply retries the
//! unlink; a failed unlink clears the mark for every post that shares the blob
//! so the state stays honest and the reported numbers match the disk.
use crate::db::sql::TransactionBehavior;

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

use crate::db::mirrors as mirror_db;
use crate::db::{prune as prune_db, prune_batch};
use crate::error::{Error, Result};
use crate::state::AppState;

/// How many posts one background pass may select for reclamation.
pub const PASS_LIMIT: i64 = 200;

/// Keep individual metadata reads and time on the shared DB connection bounded.
const READ_BATCH_SIZE: usize = 256;

/// Upper bound the preview/apply API accepts for an explicit limit.
pub const MAX_CONFIRMED_LIMIT: i64 = 5000;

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
    size: u64,
    /// Marked archived by an earlier pass (a retry, or a re-import that
    /// brought the file back).
    already_archived: bool,
}

#[derive(Debug, Default, Clone, Serialize)]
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
    /// Eligible posts whose completed mirror has no file ledger yet. They stay
    /// local until `storage sync --refresh` rebuilds the proof.
    pub kept_legacy: usize,
    /// Files that could not be removed; their archived mark was taken back.
    pub failed: usize,
    /// Eligible posts inspected by the pass.
    pub considered: usize,
    /// File instances already gone locally with complete ledger coverage.
    pub already_remote: usize,
    /// The pass skipped because another storage operation holds the lock.
    pub busy: bool,
    /// A preview reports what is `reclaimable`; an applied pass reports what it
    /// `freed`.
    pub applied: bool,
    /// Configured restorable sinks; zero means reclamation cannot run.
    pub enabled_sinks: usize,
}

impl Report {
    pub fn describe(&self) -> String {
        if self.busy {
            return "archive storage is busy — local reclamation will retry".to_string();
        }
        if self.enabled_sinks == 0 {
            return "no enabled restorable storage sink".to_string();
        }
        if self.posts == 0
            && self.kept_mirroring == 0
            && self.kept_shared == 0
            && self.kept_legacy == 0
            && self.failed == 0
        {
            if self.already_remote > 0 {
                return format!(
                    "nothing to reclaim · {} file(s) already remote",
                    self.already_remote
                );
            }
            return "nothing to reclaim".to_string();
        }
        let verb = if self.applied { "freed" } else { "reclaimable" };
        let mut out = format!(
            "{} post(s) · {} file(s) · {} {verb}",
            self.posts,
            self.files + self.retries,
            crate::model::format_bytes(self.bytes),
        );
        for (count, note) in [
            (self.already_remote, "already remote"),
            (self.kept_mirroring, "still mirroring"),
            (self.kept_shared, "shared with unarchived posts"),
            (self.kept_legacy, "legacy mirror(s) need a sync --refresh"),
            (self.failed, "failed to remove"),
        ] {
            if count > 0 {
                out.push_str(&format!(" · {count} {note}"));
            }
        }
        out
    }
}

/// Configured sinks that keep a restorable copy, in config order.
///
/// The names come from the configuration, not from successfully constructed
/// [`super::Sink`] values: a sink whose network client failed to build is still
/// configured, still may hold the only other copy, and must therefore still
/// block local deletion. Never use this to perform network work.
pub fn restorable_sinks(state: &AppState) -> Vec<String> {
    let mut out = Vec::new();
    if state.cfg.storage.local.is_some() {
        out.push("local".to_string());
    }
    if state.cfg.storage.webdav.is_some() {
        out.push("webdav".to_string());
    }
    if state.cfg.storage.s3.is_some() {
        out.push("s3".to_string());
    }
    out
}

/// A preview's frozen plan: the cutoff, the limit and a digest of the exact
/// candidates, ledger coverage and local files the operator saw. Applying it
/// rejects the plan when any of those changed in between.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Confirmation {
    pub cutoff: DateTime<Utc>,
    pub limit: i64,
    pub revision: String,
}

/// What a preview returns to the CLI / admin UI.
#[derive(Debug, Serialize)]
pub struct Preview {
    pub confirmation: Confirmation,
    pub report: Report,
    pub restorable_sinks: Vec<String>,
}

impl Preview {
    pub fn describe(&self) -> String {
        self.report.describe()
    }
}

/// One candidate post with the files it could give up right now.
struct PostEval {
    ready: Vec<Planned>,
}

#[derive(Clone, Copy, Default)]
struct Coverage {
    /// One bit per configured restorable sink that has this exact file.
    sinks: usize,
    archived: bool,
    /// A matching row in any sink still needs its remote-only mark.
    unmarked: bool,
}

/// One ledger row that must be marked when its blob leaves the local store,
/// including rows of posts that are not part of this batch's limit.
#[derive(Debug, Clone)]
struct OwnerRef {
    post_id: i64,
    file: prune_db::FileKey,
}

/// The deterministic plan behind a preview or an applied pass.
struct Plan {
    report: Report,
    selected: Vec<Planned>,
    /// Blob hash -> every eligible post whose sinks hold that blob. Marking all
    /// of them at once is what keeps a shared blob from protecting a batch
    /// forever.
    owners: HashMap<String, Vec<OwnerRef>>,
    /// Covered files that are already missing locally. Their ledger rows are
    /// reconciled without consuming the post limit or reporting freed bytes.
    reconcile: Vec<OwnerRef>,
    revision: String,
}

fn cutoff_for_days(days: u32) -> Result<DateTime<Utc>> {
    Utc::now()
        .checked_sub_signed(Duration::days(i64::from(days)))
        .ok_or_else(|| Error::invalid("This reclamation age is out of range"))
}

fn validate_limit(limit: i64) -> Result<()> {
    if !(1..=MAX_CONFIRMED_LIMIT).contains(&limit) {
        return Err(Error::invalid(format!(
            "Reclamation limit must be from 1 to {MAX_CONFIRMED_LIMIT} posts"
        )));
    }
    Ok(())
}

/// The default order a restore picks its sink from: object storage first,
/// then drive mirrors.
const RESTORE_PREFERENCE: &[&str] = &["s3", "webdav", "local"];

/// Build the deterministic digest a confirmation carries.
#[derive(Serialize)]
struct RevisionFile<'a> {
    post: i64,
    role: &'a str,
    hash: &'a str,
    key: &'a str,
    bytes: i64,
    archived: bool,
    /// The local file's size at plan time; a reappeared or replaced file
    /// changes this and invalidates the preview.
    size: u64,
}

fn revision_digest(
    cutoff: DateTime<Utc>,
    limit: i64,
    sinks: &[String],
    candidates: &[i64],
    selected: &[Planned],
    reconcile: &[OwnerRef],
    report: &Report,
) -> String {
    let files: Vec<RevisionFile<'_>> = selected
        .iter()
        .map(|planned| RevisionFile {
            post: planned.post_id,
            role: &planned.file.role,
            hash: &planned.file.hash,
            key: &planned.file.key,
            bytes: planned.bytes,
            archived: planned.already_archived,
            size: planned.size,
        })
        .collect();
    let reconciled: Vec<RevisionFile<'_>> = reconcile
        .iter()
        .map(|owner| RevisionFile {
            post: owner.post_id,
            role: &owner.file.role,
            hash: &owner.file.hash,
            key: &owner.file.key,
            bytes: 0,
            archived: true,
            size: u64::MAX,
        })
        .collect();
    let material = serde_json::json!({
        "version": 1,
        "cutoff": cutoff.to_rfc3339(),
        "limit": limit,
        "sinks": sinks,
        "candidates": candidates,
        "selected": files,
        "reconciled": reconciled,
        "considered": report.considered,
        "kept_mirroring": report.kept_mirroring,
        "kept_shared": report.kept_shared,
        "kept_legacy": report.kept_legacy,
        "already_remote": report.already_remote,
    });
    let bytes = serde_json::to_vec(&material).unwrap_or_default();
    blake3::hash(&bytes).to_hex().to_string()
}

/// Plan the retention pass: which files can be reclaimed right now.
///
/// Every eligible post is evaluated, not just the first `limit`: the limit
/// applies to the posts that actually have reclaimable files. `cutoff` is
/// frozen by the caller so a preview and its application agree.
async fn plan(state: &AppState, cutoff: DateTime<Utc>, limit: i64) -> Result<Plan> {
    let sink_names = restorable_sinks(state);
    let mut report = Report {
        enabled_sinks: sink_names.len(),
        ..Report::default()
    };
    let limit = limit.max(1);
    if sink_names.is_empty() {
        let revision = revision_digest(cutoff, limit, &sink_names, &[], &[], &[], &report);
        return Ok(Plan {
            report,
            selected: Vec::new(),
            owners: HashMap::new(),
            reconcile: Vec::new(),
            revision,
        });
    }

    let candidates = state
        .db
        .call(move |conn| prune_db::candidates_all(conn, cutoff))
        .await?;
    report.considered = candidates.len();
    if candidates.is_empty() {
        let revision = revision_digest(cutoff, limit, &sink_names, &candidates, &[], &[], &report);
        return Ok(Plan {
            report,
            selected: Vec::new(),
            owners: HashMap::new(),
            reconcile: Vec::new(),
            revision,
        });
    }

    // hashes whose local copy must stay regardless of batch membership:
    // another (non-candidate) post still uses them, or they are posters, which
    // are derived locally and never archived
    let batch = candidates.clone();
    let protected = state
        .db
        .call(move |conn| prune_db::protected_hashes(conn, &batch))
        .await?;

    // A `done` mirror from before the file ledger is not proof of coverage;
    // count it so the UI can point at `storage sync --refresh`.
    let batch = candidates.clone();
    let sinks = sink_names.clone();
    report.kept_legacy = state
        .db
        .call(move |conn| prune_db::done_without_ledger(conn, &batch, &sinks))
        .await?;

    // A blob is "needed locally" when any eligible owner still misses it in a
    // configured sink; posting-only hashes never reach this set because they
    // are not part of an archive.
    let mut needed: HashSet<String> = HashSet::new();
    let mut owners: HashMap<String, Vec<OwnerRef>> = HashMap::new();
    let mut reconcile: Vec<OwnerRef> = Vec::new();
    let mut evals: Vec<PostEval> = Vec::with_capacity(candidates.len());
    let all_sinks = (1 << sink_names.len()) - 1;
    for chunk in candidates.chunks(READ_BATCH_SIZE) {
        let ids = chunk.to_vec();
        let (inputs, empty_gallery_hashes) = state
            .db
            .call(move |conn| {
                let mut found = prune_batch::load(conn, &ids)?;
                let mut ordered = Vec::with_capacity(ids.len());
                let mut empty_ids = Vec::new();
                for id in ids {
                    let input = found
                        .remove(&id)
                        .ok_or_else(|| Error::NotFound(format!("post {id}")))?;
                    if input.post.media.is_empty() {
                        // An empty outgoing gallery still owns its originals.
                        empty_ids.push(id);
                    } else {
                        ordered.push(input);
                    }
                }
                Ok((ordered, prune_db::owned_hashes_for_posts(conn, &empty_ids)?))
            })
            .await?;
        needed.extend(empty_gallery_hashes);
        for input in inputs {
            let post_id = input.post.id;
            let dir = super::archive_dir(&input.post);
            let mut proof: HashMap<(&str, &str, &str), Coverage> = HashMap::new();
            for (sink, row) in &input.ledgers {
                let coverage = proof
                    .entry((&row.role, &row.blob_hash, &row.object_key))
                    .or_default();
                coverage.unmarked |= row.archived_at.is_none();
                if let Some(index) = sink_names.iter().position(|name| name == sink) {
                    coverage.sinks |= 1 << index;
                    coverage.archived |= row.archived_at.is_some();
                }
            }
            let mut ready = Vec::new();
            for blob in input.archive {
                let relative = super::archive_key(&dir, &blob);
                let Some(coverage) = proof
                    .get(&(blob.role, blob.hash.as_str(), relative.as_str()))
                    .copied()
                    .filter(|coverage| coverage.sinks == all_sinks)
                else {
                    report.kept_mirroring += 1;
                    needed.insert(blob.hash);
                    continue;
                };
                // Complete ledger coverage: record this owner even when it
                // falls outside the set of posts selected for reclamation.
                let path = state.blobs.path_for(&blob.hash, &blob.ext);
                let key = prune_db::FileKey {
                    role: blob.role.to_string(),
                    hash: blob.hash.clone(),
                    key: relative,
                };
                owners.entry(blob.hash).or_default().push(OwnerRef {
                    post_id,
                    file: key.clone(),
                });
                let size = path
                    .metadata()
                    .ok()
                    .filter(std::fs::Metadata::is_file)
                    .map(|meta| meta.len());
                let Some(size) = size else {
                    // Already missing: fix an unmarked remote-only copy, but
                    // do not rewrite marks that already protect the object.
                    report.already_remote += 1;
                    if coverage.unmarked {
                        reconcile.push(OwnerRef { post_id, file: key });
                    }
                    continue;
                };
                ready.push(Planned {
                    post_id,
                    file: key,
                    path,
                    bytes: blob.bytes.max(0),
                    size,
                    already_archived: coverage.archived,
                });
            }
            evals.push(PostEval { ready });
        }
    }

    // Shared protection: a hash stays when a non-candidate post or a poster
    // needs it, or when an eligible owner still lacks a sink copy.
    let mut blocked = protected;
    blocked.extend(needed);

    // Select the oldest posts that have something to reclaim. Evaluated but
    // unselected posts keep their files; if a selected post later shares a
    // blob with them, the mark pass covers both.
    let mut selected = Vec::new();
    let mut selected_posts = 0i64;
    for eval in evals {
        let mut post_ready = Vec::new();
        for planned in eval.ready {
            if blocked.contains(&planned.file.hash) {
                report.kept_shared += 1;
            } else {
                post_ready.push(planned);
            }
        }
        if post_ready.is_empty() {
            continue;
        }
        if selected_posts >= limit {
            continue;
        }
        selected_posts += 1;
        selected.extend(post_ready);
    }

    // One blob can back several selected entries (the same file under two
    // posts); count and unlink it once.
    let mut by_hash: Vec<(&str, i64, bool)> = Vec::new();
    for planned in &selected {
        match by_hash
            .iter_mut()
            .find(|(hash, _, _)| *hash == planned.file.hash)
        {
            Some(entry) => {
                entry.1 = entry.1.max(planned.bytes);
                entry.2 |= planned.already_archived;
            }
            None => by_hash.push((
                planned.file.hash.as_str(),
                planned.bytes,
                planned.already_archived,
            )),
        }
    }
    for (_, bytes, archived) in &by_hash {
        report.bytes += (*bytes).max(0) as u64;
        if *archived {
            report.retries += 1;
        } else {
            report.files += 1;
        }
    }
    report.posts = selected
        .iter()
        .map(|planned| planned.post_id)
        .collect::<HashSet<_>>()
        .len();

    let revision = revision_digest(
        cutoff,
        limit,
        &sink_names,
        &candidates,
        &selected,
        &reconcile,
        &report,
    );
    Ok(Plan {
        report,
        selected,
        owners,
        reconcile,
        revision,
    })
}

/// Preview the pass without touching anything.
pub async fn preview(state: &AppState, days: u32, limit: i64) -> Result<Report> {
    let cutoff = cutoff_for_days(days)?;
    Ok(plan(state, cutoff, limit).await?.report)
}

/// Apply the retention pass under the exclusive storage lock: no drain can
/// re-upload while the ledger is being trusted for deletion.
pub async fn run(state: &AppState, days: u32, limit: i64) -> Result<Report> {
    let cutoff = cutoff_for_days(days)?;
    let _lock = state.storage_cleanup().await?;
    let planned = plan(state, cutoff, limit).await?;
    run_plan(state, planned).await
}

/// The background sweep: zero disables it, and a busy archive skips the pass.
pub async fn run_pass(state: &AppState, days: u32, limit: i64) -> Result<Report> {
    let sinks = restorable_sinks(state);
    if days == 0 {
        return Ok(Report {
            enabled_sinks: sinks.len(),
            ..Report::default()
        });
    }
    let Some(_lock) = state.try_storage_exclusive().await? else {
        tracing::debug!("storage prune skipped: archive busy");
        return Ok(Report {
            busy: true,
            applied: true,
            enabled_sinks: sinks.len(),
            ..Report::default()
        });
    };
    let cutoff = cutoff_for_days(days)?;
    let planned = plan(state, cutoff, limit).await?;
    run_plan(state, planned).await
}

/// Preview with a frozen cutoff and a revision that applying must match.
pub async fn preview_confirmed(state: &AppState, days: u32, limit: i64) -> Result<Preview> {
    validate_limit(limit)?;
    let cutoff = cutoff_for_days(days)?;
    let sinks = restorable_sinks(state);
    let planned = plan(state, cutoff, limit).await?;
    let confirmation = Confirmation {
        cutoff,
        limit,
        revision: planned.revision.clone(),
    };
    Ok(Preview {
        confirmation,
        report: planned.report,
        restorable_sinks: sinks,
    })
}

/// Apply a previewed plan under the exclusive storage lock.
///
/// The confirmation's revision is recomputed from the frozen cutoff before any
/// ledger row is touched; a plan that changed in between (a re-import, a
/// completed mirror, a stale preview) is rejected and nothing is deleted.
pub async fn run_confirmed(state: &AppState, confirmation: Confirmation) -> Result<Report> {
    validate_limit(confirmation.limit)?;
    if confirmation.revision.len() != 64
        || !confirmation
            .revision
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(Error::invalid(
            "Preview local reclamation before applying it",
        ));
    }
    if confirmation.cutoff > Utc::now() {
        return Err(Error::invalid(
            "Preview local reclamation before applying it",
        ));
    }
    let expected = confirmation.revision;
    let cutoff = confirmation.cutoff;
    let limit = confirmation.limit;
    let _lock = state.storage_cleanup().await?;
    let planned = plan(state, cutoff, limit).await?;
    if planned.revision != expected {
        return Err(Error::invalid(
            "The archive changed. Preview local reclamation again.",
        ));
    }
    run_plan(state, planned).await
}

/// Mark the whole shared-blob owner set in one real transaction, then unlink.
///
/// Marking before unlinking keeps a crash between the two recoverable (the
/// next pass retries the unlink). A failed unlink clears the marks of every
/// post sharing the blob and removes its bytes/files from the freed report.
async fn run_plan(state: &AppState, mut planned: Plan) -> Result<Report> {
    planned.report.applied = true;
    if planned.selected.is_empty() && planned.reconcile.is_empty() {
        return Ok(planned.report);
    }

    // One operation per blob, in selection order, so the result is
    // deterministic and a shared file is unlinked exactly once.
    let mut hashes: Vec<String> = Vec::new();
    for item in &planned.selected {
        if !hashes.contains(&item.file.hash) {
            hashes.push(item.file.hash.clone());
        }
    }

    // Mark every owner's ledger row for the blobs that are about to go: after
    // this commits, each marked row means its sink holds the only copy.
    let mut mark: HashMap<i64, Vec<prune_db::FileKey>> = HashMap::new();
    for owner in &planned.reconcile {
        mark.entry(owner.post_id)
            .or_default()
            .push(owner.file.clone());
    }
    for hash in &hashes {
        if let Some(owners) = planned.owners.get(hash) {
            for owner in owners {
                mark.entry(owner.post_id)
                    .or_default()
                    .push(owner.file.clone());
            }
        }
    }
    state
        .db
        .call(move |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            for (post_id, files) in &mark {
                prune_db::mark_archived(&tx, *post_id, files)?;
            }
            tx.commit()?;
            Ok(())
        })
        .await?;

    // Totals per blob: a shared file is reported once even when several
    // selected posts reference it.
    let mut totals: Vec<(String, i64, bool, HashSet<i64>)> = Vec::new();
    for item in &planned.selected {
        match totals
            .iter_mut()
            .find(|(hash, _, _, _)| *hash == item.file.hash)
        {
            Some(entry) => {
                entry.1 = entry.1.max(item.bytes);
                entry.2 |= item.already_archived;
                entry.3.insert(item.post_id);
            }
            None => totals.push((
                item.file.hash.clone(),
                item.bytes,
                item.already_archived,
                HashSet::from([item.post_id]),
            )),
        }
    }

    let mut attempted: HashSet<String> = HashSet::new();
    let mut failed: HashSet<String> = HashSet::new();
    for item in &planned.selected {
        if !attempted.insert(item.file.hash.clone()) {
            continue; // the same blob, already unlinked above
        }
        match std::fs::remove_file(&item.path) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                tracing::warn!("cannot remove {}: {err}", item.path.display());
                failed.insert(item.file.hash.clone());
            }
        }
    }

    if !failed.is_empty() {
        // A file that is still on disk must not stay marked as archived in
        // any of its owners' ledgers.
        let mut clear: HashMap<i64, Vec<prune_db::FileKey>> = HashMap::new();
        for hash in &failed {
            if let Some(owners) = planned.owners.get(hash) {
                for owner in owners {
                    clear
                        .entry(owner.post_id)
                        .or_default()
                        .push(owner.file.clone());
                }
            }
        }
        state
            .db
            .call(move |conn| {
                let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
                for (post_id, files) in &clear {
                    prune_db::clear_archived(&tx, *post_id, files)?;
                }
                tx.commit()?;
                Ok(())
            })
            .await?;
    }

    let mut report = planned.report;
    for (hash, bytes, retry, _) in &totals {
        if failed.contains(hash) {
            report.bytes = report.bytes.saturating_sub((*bytes).max(0) as u64);
            if *retry {
                report.retries = report.retries.saturating_sub(1);
            } else {
                report.files = report.files.saturating_sub(1);
            }
            report.failed += 1;
        }
    }
    let mut posts: HashSet<i64> = HashSet::new();
    for (hash, _, _, affected) in &totals {
        if !failed.contains(hash) {
            posts.extend(affected.iter().copied());
        }
    }
    report.posts = posts.len();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_zero_day_manual_reclamation_has_no_waiting_period() {
        let before = Utc::now();
        let cutoff = cutoff_for_days(0).unwrap();
        assert!(cutoff >= before && cutoff <= Utc::now());
    }

    #[test]
    fn a_legacy_mirror_hint_is_not_hidden_by_an_empty_report() {
        let report = Report {
            kept_legacy: 2,
            enabled_sinks: 1,
            ..Report::default()
        };
        let described = report.describe();
        assert!(
            described.contains("legacy mirror(s) need a sync --refresh"),
            "the operator still sees the rebuild hint: {described}"
        );
    }
}
