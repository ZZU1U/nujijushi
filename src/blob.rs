//! Content-addressed blob store: dedupe by blake3, thumbnails beside it.
use crate::db::sql::{Connection, TransactionBehavior, params};

use std::io::Cursor;
use std::path::{Path, PathBuf};

use image::ImageReader;

use crate::error::{Error, Result};

pub const VIDEO_EXTS: &[&str] = &["mp4", "webm", "mov", "m4v", "mkv"];
pub const IMAGE_EXTS: &[&str] = &["jpg", "jpeg", "png", "webp", "gif", "bmp", "avif"];

#[derive(Debug, Clone, PartialEq)]
pub struct Ingested {
    pub hash: String,
    pub ext: String,
    pub bytes: i64,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub is_video: bool,
}

impl Ingested {
    pub fn mime(&self) -> Option<String> {
        mime_for(&self.ext).map(|m| m.to_string())
    }
}

pub fn mime_for(ext: &str) -> Option<&'static str> {
    Some(match ext.to_ascii_lowercase().as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        "avif" => "image/avif",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "mkv" => "video/x-matroska",
        _ => return None,
    })
}

pub fn is_video_ext(ext: &str) -> bool {
    VIDEO_EXTS.contains(&ext.to_ascii_lowercase().as_str())
}

pub fn is_image_ext(ext: &str) -> bool {
    IMAGE_EXTS.contains(&ext.to_ascii_lowercase().as_str())
}

#[derive(Debug, Clone)]
pub struct BlobStore {
    root: PathBuf,
    thumbs: PathBuf,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct GcReport {
    pub removed_blobs: usize,
    pub removed_thumbs: usize,
    pub freed_bytes: u64,
    pub failed_files: usize,
}

#[derive(serde::Serialize)]
pub(crate) struct Garbage {
    blobs: std::collections::BTreeMap<PathBuf, Option<String>>,
    thumbs: std::collections::BTreeSet<PathBuf>,
}

impl Garbage {
    pub(crate) fn file_count(&self) -> usize {
        self.blobs.len() + self.thumbs.len()
    }

    pub(crate) fn estimated_bytes(&self) -> u64 {
        self.blobs
            .keys()
            .chain(&self.thumbs)
            .filter_map(|path| std::fs::symlink_metadata(path).ok())
            .filter(|metadata| !metadata.is_dir())
            .map(|metadata| metadata.len())
            .sum()
    }
}

fn remove_garbage(path: &Path, report: &mut GcReport) -> Option<bool> {
    let bytes = std::fs::symlink_metadata(path).map_or(0, |meta| meta.len());
    match std::fs::remove_file(path) {
        Ok(()) => {
            report.freed_bytes += bytes;
            Some(true)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some(false),
        Err(error) => {
            tracing::warn!(path = %path.display(), %error, "could not reclaim archive file");
            report.failed_files += 1;
            None
        }
    }
}

impl BlobStore {
    pub fn new(root: impl Into<PathBuf>, thumbs: impl Into<PathBuf>) -> Result<Self> {
        let store = Self {
            root: root.into(),
            thumbs: thumbs.into(),
        };
        std::fs::create_dir_all(&store.root)?;
        std::fs::create_dir_all(&store.thumbs)?;
        Ok(store)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The thumbnail store's root, the same way `root` exposes the blobs.
    pub fn thumbs_root(&self) -> &Path {
        &self.thumbs
    }

    pub fn path_for(&self, hash: &str, ext: &str) -> PathBuf {
        let shard = hash.get(0..2).unwrap_or("00");
        self.root.join(shard).join(format!("{hash}.{ext}"))
    }

    pub fn thumb_path(&self, hash: &str) -> PathBuf {
        let shard = hash.get(0..2).unwrap_or("00");
        self.thumbs.join(shard).join(format!("{hash}.webp"))
    }

    pub fn read(&self, hash: &str, ext: &str) -> Result<Vec<u8>> {
        let path = self.path_for(hash, ext);
        std::fs::read(&path).map_err(|e| Error::NotFound(format!("blob {}: {e}", path.display())))
    }

    pub fn ingest_file(&self, path: &Path, ext_hint: Option<&str>) -> Result<Ingested> {
        let bytes = std::fs::read(path)?;
        let ext = ext_hint
            .map(|e| e.to_ascii_lowercase())
            .or_else(|| {
                path.extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_ascii_lowercase())
            })
            .unwrap_or_else(|| "bin".to_string());
        self.ingest_bytes(&bytes, &ext)
    }

    pub fn ingest_bytes(&self, bytes: &[u8], ext: &str) -> Result<Ingested> {
        self.ingest_bytes_with(bytes, ext, |tmp| {
            std::fs::write(tmp, bytes)?;
            Ok(())
        })
    }

    /// The normal ingestion path with an injectable file write. A full disk can
    /// fail after some bytes have already reached the temporary file; tests use
    /// this seam to reproduce that without filling a real filesystem.
    fn ingest_bytes_with(
        &self,
        bytes: &[u8],
        ext: &str,
        write: impl FnOnce(&Path) -> Result<()>,
    ) -> Result<Ingested> {
        let ext = ext.trim_start_matches('.').to_ascii_lowercase();
        let hash = blake3::hash(bytes).to_hex().to_string();
        let dest = self.path_for(&hash, &ext);
        if !dest.exists() {
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent)?;
            }
            // write atomically so a crash never leaves a truncated blob
            write_atomically(&dest, write)?;
        }

        let is_video = is_video_ext(&ext);
        let (width, height) = if is_video {
            (None, None)
        } else {
            probe_dimensions(bytes).unwrap_or((None, None))
        };

        Ok(Ingested {
            hash,
            ext,
            bytes: bytes.len() as i64,
            width,
            height,
            is_video,
        })
    }

    /// Longest-edge `size` webp thumbnail. Returns the thumb hash key (the blob hash)
    /// or None when the bytes are not a decodable image.
    pub fn write_thumb(&self, hash: &str, bytes: &[u8], size: u32) -> Result<Option<PathBuf>> {
        let dest = self.thumb_path(hash);
        if dest.exists() {
            return Ok(Some(dest));
        }
        encode_thumbnail(bytes, size)?
            .map(|bytes| self.write_thumb_bytes(hash, &bytes))
            .transpose()
    }

    pub(crate) fn write_thumb_bytes(&self, hash: &str, bytes: &[u8]) -> Result<PathBuf> {
        let dest = self.thumb_path(hash);
        if dest.exists() {
            return Ok(dest);
        }
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        write_atomically(&dest, |tmp| Ok(std::fs::write(tmp, bytes)?))?;
        Ok(dest)
    }

    /// Register a blob row (idempotent).
    pub fn record(&self, conn: &Connection, ingested: &Ingested) -> Result<()> {
        conn.execute(
            "INSERT INTO blobs (hash, ext, bytes, created_at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (hash) DO NOTHING",
            params![
                ingested.hash,
                ingested.ext,
                ingested.bytes,
                crate::db::fmt_ts(chrono::Utc::now())
            ],
        )?;
        Ok(())
    }

    pub fn thumb_exists(&self, hash: &str) -> bool {
        self.thumb_path(hash).exists()
    }

    pub(crate) fn garbage(&self, conn: &Connection, compacted: &[i64]) -> Result<Garbage> {
        use crate::db::media_merges::{known_blob_hashes, projected_orphan_blobs};
        let catalogued = projected_orphan_blobs(conn, compacted)?;
        let mut retained = known_blob_hashes(conn)?;
        for (hash, _) in &catalogued {
            retained.remove(hash);
        }
        let mut blobs = std::collections::BTreeMap::new();
        let mut thumbs = std::collections::BTreeSet::new();
        for (hash, ext) in &catalogued {
            blobs.insert(self.path_for(hash, ext), Some(hash.clone()));
            thumbs.insert(self.thumb_path(hash));
        }
        // A failed transaction can leave a file that never reached the catalogue.
        // Limit the scan to files with canonical content-addressed paths. A
        // killed process can also leave an atomic-write temporary: gc holds
        // the exclusive storage lock, so no write is in flight and every
        // `<hash>.<uuid>.part` under a shard is a leftover.
        for (root, is_thumb) in [(&self.root, false), (&self.thumbs, true)] {
            for shard in std::fs::read_dir(root)? {
                let shard = shard?;
                if !shard.file_type()?.is_dir() {
                    continue;
                }
                for entry in std::fs::read_dir(shard.path())? {
                    let path = entry?.path();
                    // `write_atomically` names its temporary `<hash>.<uuid>.part`,
                    // so the hash is not the whole stem. Everything else in a
                    // shard dir is addressed by its stem.
                    if let Some(rest) = path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .and_then(|name| name.strip_suffix(".part"))
                    {
                        let hash = rest.rsplit_once('.').map(|(hash, _)| hash);
                        if hash.is_some_and(is_content_hash) {
                            if is_thumb {
                                thumbs.insert(path);
                            } else {
                                blobs.entry(path).or_insert(None);
                            }
                        }
                        continue;
                    }
                    let (Some(hash), Some(ext)) = (
                        path.file_stem().and_then(|s| s.to_str()),
                        path.extension().and_then(|s| s.to_str()),
                    ) else {
                        continue;
                    };
                    if !is_content_hash(hash) {
                        continue;
                    }
                    if retained.contains(hash) {
                        continue;
                    }
                    if is_thumb {
                        if path == self.thumb_path(hash) {
                            thumbs.insert(path);
                        }
                    } else if path == self.path_for(hash, ext)
                        && (is_image_ext(ext) || is_video_ext(ext) || ext == "bin")
                    {
                        blobs.entry(path).or_insert(None);
                    }
                }
            }
        }
        Ok(Garbage { blobs, thumbs })
    }

    /// Check live references and unlink under the same SQLite write lock.
    pub fn gc(&self, conn: &Connection) -> Result<GcReport> {
        self.gc_matching(conn, None)
    }

    pub(crate) fn gc_matching(
        &self,
        conn: &Connection,
        planned: Option<&Garbage>,
    ) -> Result<GcReport> {
        self.gc_filtered(conn, |path, thumb| {
            planned.is_none_or(|plan| {
                if thumb {
                    plan.thumbs.contains(path)
                } else {
                    plan.blobs.contains_key(path)
                }
            })
        })
    }

    pub(crate) fn gc_for_hashes(
        &self,
        conn: &Connection,
        hashes: &std::collections::HashSet<String>,
    ) -> Result<GcReport> {
        self.gc_filtered(conn, |path, _| {
            path.file_stem()
                .and_then(|stem| stem.to_str())
                .is_some_and(|hash| hashes.contains(hash))
        })
    }

    fn gc_filtered(
        &self,
        conn: &Connection,
        includes: impl Fn(&Path, bool) -> bool,
    ) -> Result<GcReport> {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let garbage = self.garbage(&tx, &[])?;
        let mut report = GcReport::default();
        for (path, hash) in garbage.blobs {
            if !includes(&path, false) {
                continue;
            }
            if let Some(removed) = remove_garbage(&path, &mut report) {
                report.removed_blobs += usize::from(removed);
                if let Some(hash) = hash {
                    crate::db::media_merges::forget_blob(&tx, &hash)?;
                }
            }
        }
        for path in garbage.thumbs {
            if !includes(&path, true) {
                continue;
            }
            if remove_garbage(&path, &mut report) == Some(true) {
                report.removed_thumbs += 1;
            }
        }
        tx.commit()?;
        Ok(report)
    }

    /// Total bytes on disk (blobs + thumbs).
    pub fn disk_usage(&self) -> u64 {
        [self.root.as_path(), self.thumbs.as_path()]
            .iter()
            .map(|dir| dir_size(dir))
            .sum()
    }
}

fn dir_size(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| {
            let path = entry.path();
            if path.is_dir() {
                dir_size(&path)
            } else {
                entry.metadata().map(|m| m.len()).unwrap_or(0)
            }
        })
        .sum()
}

pub(crate) fn encode_thumbnail(bytes: &[u8], size: u32) -> Result<Option<Vec<u8>>> {
    let Ok(image) = image::load_from_memory(bytes) else {
        return Ok(None);
    };
    let mut out = Cursor::new(Vec::new());
    image
        .thumbnail(size, size)
        .to_rgb8()
        .write_to(&mut out, image::ImageFormat::WebP)?;
    Ok(Some(out.into_inner()))
}

/// Stage `dest` in a sibling temporary file and rename it into place. A failed
/// write (including a full disk after a partial write) removes the temporary
/// file; gc reclaims temporaries left by a killed process. An already archived
/// blob is never touched.
fn write_atomically(dest: &Path, write: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    let tmp = dest.with_extension(format!("{}.part", uuid::Uuid::new_v4()));
    let result = write(&tmp).and_then(|()| Ok(std::fs::rename(&tmp, dest)?));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

fn is_content_hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

pub fn probe_dimensions(bytes: &[u8]) -> Option<(Option<u32>, Option<u32>)> {
    let reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let dims = reader.into_dimensions().ok()?;
    Some((Some(dims.0), Some(dims.1)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png_bytes(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbImage::from_pixel(w, h, image::Rgb([200, 30, 30]));
        let mut out = Vec::new();
        img.write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out
    }

    fn stray_temp_files(root: &Path) -> Vec<PathBuf> {
        let mut stray = Vec::new();
        for shard in std::fs::read_dir(root).unwrap().flatten() {
            if !shard.path().is_dir() {
                continue;
            }
            for entry in std::fs::read_dir(shard.path()).unwrap().flatten() {
                let path = entry.path();
                if path.extension().is_some_and(|ext| ext == "part") {
                    stray.push(path);
                }
            }
        }
        stray
    }

    fn full_disk() -> Error {
        Error::Io(std::io::Error::new(
            std::io::ErrorKind::StorageFull,
            "injected full disk",
        ))
    }

    #[test]
    fn a_full_disk_after_a_partial_write_cleans_up_the_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let store = BlobStore::new(dir.path().join("blobs"), dir.path().join("thumbs")).unwrap();
        let data = png_bytes(8, 4);
        let hash = blake3::hash(&data).to_hex().to_string();
        let dest = store.path_for(&hash, "png");

        let err = store
            .ingest_bytes_with(&data, "png", |tmp| {
                // ENOSPC can hit after the temporary file has already grown.
                std::fs::write(tmp, &data[..data.len() / 2])?;
                Err(full_disk())
            })
            .unwrap_err();

        assert!(err.is_storage_full());
        assert!(!dest.exists(), "a failed write must not publish a blob");
        assert!(stray_temp_files(store.root()).is_empty());
    }

    #[test]
    fn a_failed_rewrite_never_corrupts_an_archived_blob() {
        let dir = tempfile::tempdir().unwrap();
        let store = BlobStore::new(dir.path().join("blobs"), dir.path().join("thumbs")).unwrap();
        let data = png_bytes(16, 8);
        let ingested = store.ingest_bytes(&data, "png").unwrap();
        let dest = store.path_for(&ingested.hash, "png");

        let err = write_atomically(&dest, |tmp| {
            std::fs::write(tmp, b"truncated")?;
            Err(full_disk())
        })
        .unwrap_err();

        assert!(err.is_storage_full());
        assert_eq!(std::fs::read(&dest).unwrap(), data);
        assert!(stray_temp_files(store.root()).is_empty());
    }

    #[test]
    fn a_failed_thumbnail_write_cleans_up_the_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let store = BlobStore::new(dir.path().join("blobs"), dir.path().join("thumbs")).unwrap();
        let data = png_bytes(8, 4);
        let hash = blake3::hash(&data).to_hex().to_string();
        let dest = store.thumb_path(&hash);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();

        let err = write_atomically(&dest, |tmp| {
            std::fs::write(tmp, b"partial")?;
            Err(full_disk())
        })
        .unwrap_err();

        assert!(err.is_storage_full());
        assert!(!dest.exists());
        assert!(stray_temp_files(store.thumbs_root()).is_empty());
    }

    #[test]
    fn dedupes_identical_content() {
        let dir = tempfile::tempdir().unwrap();
        let store = BlobStore::new(dir.path().join("blobs"), dir.path().join("thumbs")).unwrap();
        let data = png_bytes(8, 4);
        let a = store.ingest_bytes(&data, "png").unwrap();
        let b = store.ingest_bytes(&data, "png").unwrap();
        assert_eq!(a.hash, b.hash);
        assert_eq!(a.width, Some(8));
        assert_eq!(a.height, Some(4));
        assert!(!a.is_video);
        assert!(store.path_for(&a.hash, "png").exists());
        assert_eq!(store.read(&a.hash, "png").unwrap(), data);
        let shard = &a.hash[0..2];
        assert!(
            store
                .path_for(&a.hash, "png")
                .to_string_lossy()
                .contains(shard)
        );
    }

    #[test]
    fn writes_thumb_and_reports_non_images() {
        let dir = tempfile::tempdir().unwrap();
        let store = BlobStore::new(dir.path().join("blobs"), dir.path().join("thumbs")).unwrap();
        let data = png_bytes(64, 32);
        let ingested = store.ingest_bytes(&data, "png").unwrap();
        let thumb = store.write_thumb(&ingested.hash, &data, 32).unwrap();
        assert!(thumb.unwrap().exists());
        assert!(store.thumb_exists(&ingested.hash));
        // second call is a no-op hit
        assert!(
            store
                .write_thumb(&ingested.hash, &data, 32)
                .unwrap()
                .is_some()
        );

        let bogus = store.ingest_bytes(b"not an image at all", "png").unwrap();
        assert!(
            store
                .write_thumb(&bogus.hash, b"not an image at all", 32)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn detects_video_by_extension() {
        let dir = tempfile::tempdir().unwrap();
        let store = BlobStore::new(dir.path().join("b"), dir.path().join("t")).unwrap();
        let ingested = store.ingest_bytes(b"\x00\x00\x00 ftypisom", "mp4").unwrap();
        assert!(ingested.is_video);
        assert_eq!(ingested.mime().as_deref(), Some("video/mp4"));
        assert_eq!(mime_for("jpeg"), Some("image/jpeg"));
        assert_eq!(mime_for("xyz"), None);
    }

    #[test]
    fn gc_removes_unreferenced_blobs() {
        let dir = tempfile::tempdir().unwrap();
        let store = BlobStore::new(dir.path().join("b"), dir.path().join("t")).unwrap();
        let db = crate::db::Db::open(dir.path().join("test.sqlite3")).unwrap();
        let data = png_bytes(4, 4);
        let ingested = store.ingest_bytes(&data, "png").unwrap();
        db.with(|conn| store.record(conn, &ingested)).unwrap();
        store.write_thumb(&ingested.hash, &data, 64).unwrap();

        let report = db.with(|conn| store.gc(conn)).unwrap();
        assert_eq!(report.removed_blobs, 1);
        assert!(report.removed_thumbs >= 1);
        assert!(!store.path_for(&ingested.hash, "png").exists());
        assert!(report.freed_bytes > 0);
    }

    #[test]
    fn gc_removes_leftover_atomic_write_temporaries() {
        let dir = tempfile::tempdir().unwrap();
        let store = BlobStore::new(dir.path().join("b"), dir.path().join("t")).unwrap();
        let db = crate::db::Db::open_in_memory().unwrap();
        let data = png_bytes(4, 4);
        let ingested = store.ingest_bytes(&data, "png").unwrap();
        db.with(|conn| store.record(conn, &ingested)).unwrap();
        // Reference the blob from a post so it is live, not an orphan.
        db.with(|conn| {
            conn.execute(
                "INSERT INTO posts (source, source_id, state, imported_at, updated_at) \
                 VALUES ('local', 'part-gc', 'new', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
                [],
            )?;
            conn.execute(
                "INSERT INTO media (post_id, ordinal, blob_hash) VALUES (1, 0, ?1)",
                [&ingested.hash],
            )?;
            Ok(())
        })
        .unwrap();
        store.write_thumb(&ingested.hash, &data, 64).unwrap();
        // A killed import leaves `<hash>.<uuid>.part` beside each destination.
        let blob_part = store
            .path_for(&ingested.hash, "png")
            .with_extension(format!("{}.part", uuid::Uuid::new_v4()));
        let thumb_part = store
            .thumb_path(&ingested.hash)
            .with_extension(format!("{}.part", uuid::Uuid::new_v4()));
        std::fs::write(&blob_part, b"partial").unwrap();
        std::fs::write(&thumb_part, b"partial").unwrap();

        let report = db.with(|conn| store.gc(conn)).unwrap();
        assert_eq!(report.removed_blobs, 1, "only the leftover temporary goes");
        assert_eq!(report.removed_thumbs, 1);
        assert!(!blob_part.exists());
        assert!(!thumb_part.exists());
        // the catalogued files survive
        assert!(store.path_for(&ingested.hash, "png").exists());
        assert!(store.thumb_path(&ingested.hash).exists());
    }

    #[test]
    fn gc_retains_media_of_an_independent_source() {
        use crate::db::posts::{NewMedia, store_import};

        let dir = tempfile::tempdir().unwrap();
        let store = BlobStore::new(dir.path().join("b"), dir.path().join("t")).unwrap();
        let db = crate::db::Db::open_in_memory().unwrap();
        let mut cfg = crate::config::Config::load_from_home(dir.path().to_path_buf()).unwrap();
        cfg.create_saved_post = false;
        let data = png_bytes(4, 4);
        let blob = store.ingest_bytes(&data, "png").unwrap();
        let poster = store.ingest_bytes(&png_bytes(8, 8), "png").unwrap();
        store.write_thumb(&blob.hash, &data, 64).unwrap();
        let post = crate::source::NormalizedPost::new("local", "independent");
        let media = [NewMedia {
            blob_hash: blob.hash.clone(),
            ext: blob.ext.clone(),
            mime: blob.mime(),
            width: blob.width,
            height: blob.height,
            bytes: blob.bytes,
            is_video: false,
            poster_hash: Some(poster.hash.clone()),
            sensitive: false,
            meta_json: None,
        }];
        db.with(|conn| {
            store.record(conn, &poster)?;
            let source = store_import(conn, &post, &media, None, false, &cfg)?;
            assert!(source.post_id.is_none());
            let source_id = source.source_post_id.unwrap();
            let report = store.gc(conn)?;
            assert_eq!(report.removed_blobs, 0);
            assert!(store.path_for(&blob.hash, "png").is_file());
            assert!(store.path_for(&poster.hash, "png").is_file());
            assert!(store.thumb_exists(&blob.hash));

            conn.execute("DELETE FROM source_posts WHERE id = ?1", [source_id])?;
            assert_eq!(store.gc(conn)?.removed_blobs, 2);
            assert!(!store.path_for(&blob.hash, "png").exists());
            assert!(!store.path_for(&poster.hash, "png").exists());
            assert!(!store.thumb_exists(&blob.hash));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn gc_retains_failed_blob_deletions_for_retry() {
        let dir = tempfile::tempdir().unwrap();
        let store = BlobStore::new(dir.path().join("b"), dir.path().join("t")).unwrap();
        let db = crate::db::Db::open_in_memory().unwrap();
        let data = png_bytes(4, 4);
        let blob = store.ingest_bytes(&data, "png").unwrap();
        db.with(|conn| store.record(conn, &blob)).unwrap();
        let path = store.path_for(&blob.hash, "png");
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();

        let report = db.with(|conn| store.gc(conn)).unwrap();
        assert_eq!(report.failed_files, 1);
        assert_eq!(report.removed_blobs, 0);
        assert_eq!(
            db.with(|conn| crate::db::media_merges::orphan_blob_totals(conn))
                .unwrap()
                .0,
            1
        );

        std::fs::remove_dir(&path).unwrap();
        std::fs::write(&path, &data).unwrap();
        let report = db.with(|conn| store.gc(conn)).unwrap();
        assert_eq!(report.removed_blobs, 1);
        assert_eq!(report.freed_bytes, data.len() as u64);
    }
}
