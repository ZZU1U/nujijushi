//! Read-only local storage accounting for the admin settings card.
//!
//! Two measurements are reported separately on purpose:
//!
//! * `filesystem` is the capacity of the volume that holds the archive home
//!   (`statvfs`), which is what an operator needs before importing more media.
//! * `app` is how much space this process actually manages in its fixed local
//!   paths: the blob store, its thumbnails, the staging directory and the
//!   SQLite database (including its exact `-wal`, `-shm` and `-journal`
//!   companions).
//!
//! They are never added together. The app figure is a sum of those paths, not
//! of one volume: an operator may mount blobs or staging on a different disk,
//! so `app` can span volumes while `filesystem` describes only the home's.
//! Mirror sink roots are not measured; a local sink configured inside one of
//! the managed paths is naturally counted with it, which is why the response
//! does not claim to exclude it.
//!
//! App sizes use allocated blocks on Unix (the same "on-disk" accounting as
//! `du`), not apparent file lengths, so sparse files and block rounding are
//! reflected honestly. Traversal skips symlinks (including a symlinked managed
//! root): the content-addressed layout never needs them, and following one
//! could escape the managed directory or loop. Entries that vanish while the
//! walk runs are skipped, preserving the bytes already counted.

use std::{io, path::Path};

use serde::Serialize;

use crate::config::Config;

/// The archive home's volume, not a sum of the app's own files.
pub const FILESYSTEM_SCOPE: &str = "archive_home";
/// Fixed managed paths under the home: blobs, thumbnails, database, staging.
pub const APP_SCOPE: &str = "app_managed";

/// Database companions that belong to SQLite's working set; anything else in
/// the home (config, backups, exports) is deliberately not app usage.
const DATABASE_SIDECARS: [&str; 3] = ["-wal", "-shm", "-journal"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Availability {
    Available,
    Unavailable,
}

/// The JSON body of `GET /api/v1/settings/storage`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StorageStats {
    pub filesystem: FilesystemStats,
    pub app: AppUsage,
}

impl StorageStats {
    /// Used when the scan cannot run at all; the endpoint stays successful and
    /// the card can say "unavailable" instead of showing made-up numbers.
    pub fn unavailable() -> Self {
        Self {
            filesystem: FilesystemStats::unavailable(),
            app: AppUsage::unavailable(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FilesystemStats {
    pub state: Availability,
    pub scope: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub used_bytes: Option<u64>,
    /// Free space available to this process, which can be smaller than
    /// `total_bytes - used_bytes` when the filesystem reserves blocks.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub available_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub used_percent: Option<f64>,
}

impl FilesystemStats {
    fn unavailable() -> Self {
        Self {
            state: Availability::Unavailable,
            scope: FILESYSTEM_SCOPE,
            total_bytes: None,
            used_bytes: None,
            available_bytes: None,
            used_percent: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AppUsage {
    pub state: Availability,
    pub scope: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blobs_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumbs_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub database_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub staging_bytes: Option<u64>,
}

impl AppUsage {
    fn unavailable() -> Self {
        Self {
            state: Availability::Unavailable,
            scope: APP_SCOPE,
            total_bytes: None,
            blobs_bytes: None,
            thumbs_bytes: None,
            database_bytes: None,
            staging_bytes: None,
        }
    }
}

/// Collect one snapshot. This walks directories, so callers on the async
/// runtime must hand it to `spawn_blocking` (the web handler memoizes the
/// result as well).
pub fn collect(cfg: &Config) -> StorageStats {
    let filesystem = match volume(&cfg.home) {
        Some(volume) => FilesystemStats {
            state: Availability::Available,
            scope: FILESYSTEM_SCOPE,
            total_bytes: Some(volume.total),
            used_bytes: Some(volume.used),
            available_bytes: Some(volume.available),
            used_percent: used_percent(volume.used, volume.total),
        },
        None => FilesystemStats::unavailable(),
    };
    StorageStats {
        filesystem,
        app: app_usage(cfg),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Volume {
    total: u64,
    used: u64,
    available: u64,
}

pub(crate) fn available_bytes(path: &Path) -> Option<u64> {
    volume(path).map(|volume| volume.available)
}

fn used_percent(used: u64, total: u64) -> Option<f64> {
    (total > 0).then(|| ((used as f64) * 1000.0 / total as f64).round() / 10.0)
}

#[cfg(unix)]
fn volume(path: &Path) -> Option<Volume> {
    let stat = nix::sys::statvfs::statvfs(path).ok()?;
    let fragment = stat.fragment_size();
    let unit = if fragment == 0 {
        stat.block_size()
    } else {
        fragment
    } as u64;
    if unit == 0 {
        return None;
    }
    let total = (stat.blocks() as u64).saturating_mul(unit);
    let free = (stat.blocks_free() as u64).saturating_mul(unit);
    let available = (stat.blocks_available() as u64).saturating_mul(unit);
    // A zero total is a pseudo filesystem that cannot answer the question.
    if total == 0 {
        return None;
    }
    Some(Volume {
        total,
        used: total.saturating_sub(free),
        available,
    })
}

#[cfg(not(unix))]
fn volume(_path: &Path) -> Option<Volume> {
    None
}

fn app_usage(cfg: &Config) -> AppUsage {
    let blobs = dir_bytes(&cfg.blobs_dir());
    let thumbs = dir_bytes(&cfg.thumbs_dir());
    let staging = dir_bytes(&cfg.staging_dir());
    // A server database has no local file: its size is not part of app usage.
    let database = match cfg.sqlite_path() {
        Some(path) => database_bytes(&cfg.home, path),
        None => Ok(0),
    };
    match (blobs, thumbs, staging, database) {
        (Ok(blobs), Ok(thumbs), Ok(staging), Ok(database)) => AppUsage {
            state: Availability::Available,
            scope: APP_SCOPE,
            total_bytes: Some(
                blobs
                    .saturating_add(thumbs)
                    .saturating_add(database)
                    .saturating_add(staging),
            ),
            blobs_bytes: Some(blobs),
            thumbs_bytes: Some(thumbs),
            database_bytes: Some(database),
            staging_bytes: Some(staging),
        },
        _ => AppUsage::unavailable(),
    }
}

/// Allocated bytes of every regular file below `path`. A missing directory
/// counts as empty, which keeps a fresh home useful. Entries that disappear
/// mid-walk are ignored; any other I/O error makes the section unavailable
/// rather than silently under-reporting.
fn dir_bytes(path: &Path) -> io::Result<u64> {
    walk(path)
}

fn walk(root: &Path) -> io::Result<u64> {
    // Never follow a symlinked root: it could point outside the archive or
    // loop back into it. Descendant symlinks are skipped below for the same
    // reason.
    match std::fs::symlink_metadata(root) {
        Ok(metadata) if metadata.file_type().is_symlink() => return Ok(0),
        Ok(_) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(err) => return Err(err),
    }

    // Breadth-first with an explicit stack: shard trees are shallow, but the
    // archive size must never turn into a stack-overflow risk.
    let mut total = 0u64;
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err),
        };
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
                Err(err) => return Err(err),
            };
            let file_type = match entry.file_type() {
                Ok(file_type) => file_type,
                Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
                Err(err) => return Err(err),
            };
            if file_type.is_dir() {
                pending.push(entry.path());
            } else if file_type.is_file() {
                match entry.metadata() {
                    Ok(metadata) => total = total.saturating_add(allocated_bytes(&metadata)),
                    Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
                    Err(err) => return Err(err),
                }
            }
        }
    }
    Ok(total)
}

/// SQLite's main file plus its exact `-wal`, `-shm` or `-journal` companions.
/// Untracked `nujijushi.sqlite3-*` files (a backup, for example) are not app
/// usage, and a sidecar vanishing between listing and stat is tolerated.
fn database_bytes(home: &Path, db_path: &Path) -> io::Result<u64> {
    let Some(db_name) = db_path.file_name().and_then(|name| name.to_str()) else {
        return Ok(0);
    };
    let entries = match std::fs::read_dir(home) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(err) => return Err(err),
    };
    let mut total = 0u64;
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err),
        };
        let file_name = entry.file_name();
        let Some(file_name) = file_name.to_str() else {
            continue;
        };
        if file_name != db_name && !is_database_sidecar(file_name, db_name) {
            continue;
        }
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err),
        };
        if !file_type.is_file() {
            continue;
        }
        match entry.metadata() {
            Ok(metadata) => total = total.saturating_add(allocated_bytes(&metadata)),
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(total)
}

fn is_database_sidecar(file_name: &str, db_name: &str) -> bool {
    file_name
        .strip_prefix(db_name)
        .is_some_and(|suffix| DATABASE_SIDECARS.contains(&suffix))
}

/// Space the file actually occupies. Unix reports it in 512-byte blocks, which
/// is what `du` shows; other platforms fall back to the apparent length.
#[cfg(unix)]
fn allocated_bytes(metadata: &std::fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    metadata.blocks().saturating_mul(512)
}

#[cfg(not(unix))]
fn allocated_bytes(metadata: &std::fs::Metadata) -> u64 {
    metadata.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(home: &Path) -> Config {
        Config::load_from_home(home.to_path_buf()).unwrap()
    }

    fn write(path: &Path, bytes: usize) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, vec![7u8; bytes]).unwrap();
    }

    fn disk_bytes(path: &Path) -> u64 {
        allocated_bytes(&std::fs::metadata(path).unwrap())
    }

    #[test]
    fn missing_home_is_unavailable_for_capacity_but_zero_for_app_usage() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("not-created");
        let stats = collect(&config(&home));

        assert_eq!(stats.filesystem.state, Availability::Unavailable);
        assert_eq!(stats.filesystem.scope, FILESYSTEM_SCOPE);
        assert!(stats.filesystem.total_bytes.is_none());
        assert!(stats.filesystem.used_percent.is_none());
        assert_eq!(stats.app.state, Availability::Available);
        assert_eq!(stats.app.total_bytes, Some(0));
    }

    #[test]
    fn app_usage_sums_the_managed_directories_and_database_files() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = config(dir.path());
        write(&cfg.blobs_dir().join("aa").join("blob.png"), 100);
        write(&cfg.thumbs_dir().join("aa").join("blob.webp"), 200);
        write(&cfg.staging_dir().join("import.part"), 50);
        write(&cfg.db_path(), 10);
        write(&cfg.home.join("nujijushi.sqlite3-wal"), 20);
        write(&cfg.home.join("nujijushi.sqlite3-journal"), 30);
        write(&cfg.home.join("config.toml"), 40);

        let stats = collect(&cfg);
        let app = stats.app;
        assert_eq!(app.state, Availability::Available);
        assert_eq!(app.scope, APP_SCOPE);
        assert_eq!(
            app.blobs_bytes,
            Some(disk_bytes(&cfg.blobs_dir().join("aa").join("blob.png")))
        );
        assert_eq!(
            app.thumbs_bytes,
            Some(disk_bytes(&cfg.thumbs_dir().join("aa").join("blob.webp")))
        );
        assert_eq!(
            app.staging_bytes,
            Some(disk_bytes(&cfg.staging_dir().join("import.part")))
        );
        // Only the database and its companions count, not config.toml.
        assert_eq!(
            app.database_bytes,
            Some(
                disk_bytes(&cfg.db_path())
                    + disk_bytes(&cfg.home.join("nujijushi.sqlite3-wal"))
                    + disk_bytes(&cfg.home.join("nujijushi.sqlite3-journal"))
            )
        );
        assert_eq!(
            app.total_bytes,
            Some(
                app.blobs_bytes.unwrap()
                    + app.thumbs_bytes.unwrap()
                    + app.staging_bytes.unwrap()
                    + app.database_bytes.unwrap()
            )
        );
    }

    #[test]
    fn unrelated_database_prefixes_are_not_counted() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = config(dir.path());
        write(&cfg.db_path(), 10);
        write(&cfg.home.join("nujijushi.sqlite3-backup"), 4096);
        write(&cfg.home.join("nujijushi.sqlite3-wal-extra"), 4096);

        assert_eq!(
            database_bytes(&cfg.home, &cfg.db_path()).unwrap(),
            disk_bytes(&cfg.db_path())
        );
    }

    #[test]
    fn missing_managed_directories_do_not_hide_the_others() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = config(dir.path());
        write(&cfg.blobs_dir().join("aa").join("blob.png"), 100);

        let app = collect(&cfg).app;
        assert_eq!(app.state, Availability::Available);
        assert_eq!(
            app.blobs_bytes,
            Some(disk_bytes(&cfg.blobs_dir().join("aa").join("blob.png")))
        );
        assert_eq!(app.thumbs_bytes, Some(0));
        assert_eq!(app.staging_bytes, Some(0));
    }

    #[test]
    fn root_and_nested_symlinks_are_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = config(dir.path());
        write(&dir.path().join("outside").join("large.bin"), 4096);
        write(&cfg.blobs_dir().join("aa").join("inside.png"), 10);
        #[cfg(unix)]
        {
            // A descendant symlink must not pull in outside bytes.
            std::os::unix::fs::symlink(dir.path().join("outside"), cfg.blobs_dir().join("link"))
                .unwrap();
        }

        let app = collect(&cfg).app;
        assert_eq!(
            app.blobs_bytes,
            Some(disk_bytes(&cfg.blobs_dir().join("aa").join("inside.png")))
        );

        // A symlinked managed root is skipped entirely.
        let _ = std::fs::remove_dir_all(cfg.thumbs_dir());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.path().join("outside"), cfg.thumbs_dir()).unwrap();
            assert_eq!(dir_bytes(&cfg.thumbs_dir()).unwrap(), 0);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_real_volume_has_consistent_capacity_numbers() {
        let dir = tempfile::tempdir().unwrap();
        let stats = collect(&config(dir.path()));

        assert_eq!(stats.filesystem.state, Availability::Available);
        let total = stats.filesystem.total_bytes.expect("total");
        let used = stats.filesystem.used_bytes.expect("used");
        let available = stats.filesystem.available_bytes.expect("available");
        assert!(total > 0);
        assert!(used <= total);
        assert!(available <= total);
        let percent = stats.filesystem.used_percent.expect("percent");
        assert!((0.0..=100.0).contains(&percent), "{percent}");
    }

    #[test]
    fn used_percent_rounds_to_one_decimal() {
        assert_eq!(used_percent(1, 3), Some(33.3));
        assert_eq!(used_percent(2, 3), Some(66.7));
        assert_eq!(used_percent(0, 0), None);
    }
}
