//! The full archive of one post: which blob plays which role.
//!
//! A post's content is more than its outgoing gallery. Imports keep the
//! original files for undo, merges and compressions keep their outputs, and
//! hidden items stay in the archive record. Every content blob of a post is
//! classified into exactly one role so mirrors can upload the whole post and
//! the mirror ledger can name what each sink holds:
//!
//! * `published` — the outgoing gallery, stored at the `NN.ext` keys of the
//!   storage layout contract.
//! * `originals` — imported files that are not published (undo sources,
//!   hidden items), stored at `originals/<hash>.<ext>`.
//! * `edits` — merge and compression outputs that are not published, stored
//!   at `edits/<hash>.<ext>`.
//!
//! Poster hashes are derived locally like thumbnails and never leave the
//! machine, so they are not part of the archive.

use std::collections::{BTreeMap, HashSet};

use crate::db::sql::Connection;
#[cfg(test)]
use crate::db::sql::params;

use crate::error::Result;
use crate::model::MediaItem;

pub const PUBLISHED: &str = "published";
pub const ORIGINALS: &str = "originals";
pub const EDITS: &str = "edits";

/// One content blob of a post's archive, with the role it is stored under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchivedBlob {
    pub role: &'static str,
    pub hash: String,
    pub ext: String,
    pub bytes: i64,
    /// Position in the outgoing gallery; only published items have one.
    pub ordinal: Option<i64>,
}

impl ArchivedBlob {
    /// The object key below the post directory, e.g. `00.png` or
    /// `originals/<hash>.<ext>`.
    pub fn file_name(&self) -> String {
        match self.role {
            PUBLISHED => format!("{:02}.{}", self.ordinal.unwrap_or_default(), self.ext),
            ORIGINALS => format!("originals/{}.{}", self.hash, self.ext),
            EDITS => format!("edits/{}.{}", self.hash, self.ext),
            other => unreachable!("unknown archive role: {other}"),
        }
    }
}

/// Every content blob of a post, published first in gallery order, then the
/// extra roles by hash. `outgoing` is the post's outgoing gallery as loaded
/// by [`crate::db::media_merges::outgoing`].
pub fn blobs(conn: &Connection, post_id: i64, outgoing: &[MediaItem]) -> Result<Vec<ArchivedBlob>> {
    let full = crate::db::posts::media(conn, post_id)?;
    let derivative = derivative_hashes(conn, post_id)?;
    Ok(classify_blobs(
        &full,
        outgoing,
        source_rows(conn, post_id)?,
        &derivative,
        derivative_rows(conn, post_id)?,
    ))
}

/// Hash, extension and byte length from the blob catalogue.
pub(super) type BlobInfo = (String, String, i64);

pub(super) fn classify_blobs<'a>(
    full: &[MediaItem],
    outgoing: impl IntoIterator<Item = &'a MediaItem>,
    sources: Vec<BlobInfo>,
    derivative: &HashSet<String>,
    derivatives: Vec<BlobInfo>,
) -> Vec<ArchivedBlob> {
    let mut out: Vec<ArchivedBlob> = outgoing
        .into_iter()
        .map(|item| ArchivedBlob {
            role: PUBLISHED,
            hash: item.blob_hash.clone(),
            ext: item.ext.clone(),
            bytes: item.bytes,
            ordinal: Some(item.ordinal),
        })
        .collect();
    let published: HashSet<_> = out.iter().map(|blob| blob.hash.as_str()).collect();

    // hash -> (ext, bytes, is_derivative) for everything not published
    let mut extras: BTreeMap<String, (String, i64, bool)> = BTreeMap::new();
    for (hash, ext, bytes) in sources {
        if !published.contains(hash.as_str()) {
            extras.insert(hash, (ext, bytes, false));
        }
    }
    for item in full {
        if published.contains(item.blob_hash.as_str()) {
            continue;
        }
        // a hidden merge or compression output keeps its derivative role
        let is_derivative = derivative.contains(&item.blob_hash);
        extras.entry(item.blob_hash.clone()).or_insert((
            item.ext.clone(),
            item.bytes,
            is_derivative,
        ));
    }
    for (hash, ext, bytes) in derivatives {
        if !published.contains(hash.as_str()) {
            extras.insert(hash, (ext, bytes, true));
        }
    }

    for (hash, (ext, bytes, is_derivative)) in extras {
        let role = if is_derivative { EDITS } else { ORIGINALS };
        // undo rows keep their blob metadata even when the blob catalogue
        // entry is gone; such files cannot be mirrored and will surface as
        // read errors, which is what an incomplete archive should do
        let ordinal = None;
        out.push(ArchivedBlob {
            role,
            hash,
            ext,
            bytes,
            ordinal,
        });
    }
    out
}

/// Merge and compression output hashes of one post.
fn derivative_hashes(conn: &Connection, post_id: i64) -> Result<HashSet<String>> {
    let mut out = HashSet::new();
    for sql in [
        "SELECT blob_hash FROM media_merges WHERE post_id = ?1",
        "SELECT blob_hash FROM media_compressions WHERE post_id = ?1",
    ] {
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map([post_id], |row| row.get::<_, String>(0))?;
        for hash in rows {
            out.insert(hash?);
        }
    }
    Ok(out)
}

/// `(hash, ext, bytes)` of a post's undo sources.
fn source_rows(conn: &Connection, post_id: i64) -> Result<Vec<BlobInfo>> {
    let mut stmt = conn.prepare(
        "SELECT s.blob_hash, b.ext, b.bytes FROM media_merge_sources s
         JOIN blobs b ON b.hash = s.blob_hash WHERE s.post_id = ?1",
    )?;
    let rows = stmt.query_map([post_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
    rows.collect::<Result<_>>()
}

/// `(hash, ext, bytes)` of a post's merge and compression outputs.
fn derivative_rows(conn: &Connection, post_id: i64) -> Result<Vec<BlobInfo>> {
    let mut out = Vec::new();
    for table in ["media_merges", "media_compressions"] {
        let mut stmt = conn.prepare(&format!(
            "SELECT d.blob_hash, b.ext, b.bytes FROM {table} d
             JOIN blobs b ON b.hash = d.blob_hash WHERE d.post_id = ?1"
        ))?;
        let rows = stmt.query_map([post_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        for row in rows {
            out.push(row?);
        }
    }
    Ok(out)
}

/// A planned archive file, as the mirror ledger stores it.
#[derive(Debug, Clone)]
pub struct PlannedFile<'a> {
    pub role: &'a str,
    pub blob_hash: &'a str,
    pub object_key: &'a str,
    pub bytes: i64,
    /// Whether this upload actually wrote the file (a pruned local copy is
    /// skipped, and the ledger must not claim a copy the sink does not hold).
    pub uploaded: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Db;
    use crate::db::posts::NewMedia;
    use crate::source::NormalizedPost;

    fn db() -> Db {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path().join("t.sqlite3")).unwrap();
        std::mem::forget(dir);
        db
    }

    fn blob(conn: &Connection, hash: &str, ext: &str, bytes: i64) {
        conn.execute(
            "INSERT INTO blobs (hash, ext, bytes, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![hash, ext, bytes, crate::db::fmt_ts(chrono::Utc::now())],
        )
        .unwrap();
    }

    fn new_media(hash: &str) -> NewMedia {
        NewMedia {
            blob_hash: hash.into(),
            ext: "png".into(),
            mime: None,
            width: Some(8),
            height: Some(8),
            bytes: 10,
            is_video: false,
            poster_hash: None,
            sensitive: false,
            meta_json: None,
        }
    }

    fn new_video(hash: &str, poster: Option<&str>) -> NewMedia {
        NewMedia {
            blob_hash: hash.into(),
            ext: "mp4".into(),
            mime: Some("video/mp4".into()),
            width: Some(1280),
            height: Some(720),
            bytes: 500,
            is_video: true,
            poster_hash: poster.map(Into::into),
            sensitive: false,
            meta_json: None,
        }
    }

    fn post_media(db: &Db, media: &[NewMedia]) -> i64 {
        db.with(|conn| {
            let post = NormalizedPost::new("pixiv", "p1");
            let (id, _) = crate::db::posts::upsert(conn, &post, media)?;
            Ok(id)
        })
        .unwrap()
    }

    /// A post whose media items use the given (fresh) blob hashes.
    fn post(db: &Db, hashes: &[&str]) -> i64 {
        db.with(|conn| {
            for hash in hashes {
                blob(conn, hash, "png", 10);
            }
            let post = NormalizedPost::new("pixiv", "p1");
            let media: Vec<NewMedia> = hashes.iter().map(|hash| new_media(hash)).collect();
            let (id, _) = crate::db::posts::upsert(conn, &post, &media)?;
            Ok(id)
        })
        .unwrap()
    }

    /// The outgoing gallery of a post, loaded outside any db closure.
    fn outgoing(db: &Db, id: i64) -> Vec<MediaItem> {
        db.with(|conn| crate::db::posts::media(conn, id)).unwrap()
    }

    /// Run the archive query with the outgoing gallery loaded first: the db
    /// lock is not reentrant, so the two loads must not nest.
    fn archive_of(db: &Db, id: i64) -> Vec<ArchivedBlob> {
        let outgoing = outgoing(db, id);
        db.with(|conn| blobs(conn, id, &outgoing)).unwrap()
    }

    /// Load the outgoing gallery filtered by hash, then query the archive.
    fn archive_without(db: &Db, id: i64, hidden: &[&str]) -> Vec<ArchivedBlob> {
        let full = outgoing(db, id);
        let visible: Vec<MediaItem> = full
            .into_iter()
            .filter(|item| !hidden.contains(&item.blob_hash.as_str()))
            .collect();
        db.with(|conn| blobs(conn, id, &visible)).unwrap()
    }

    #[test]
    fn a_plain_post_has_only_published_files() {
        let db = db();
        let id = post(&db, &["aaaa"]);
        let archived = archive_of(&db, id);
        assert_eq!(archived.len(), 1);
        assert_eq!(archived[0].role, PUBLISHED);
        assert_eq!(archived[0].file_name(), "00.png");
    }

    #[test]
    fn merges_and_sources_classify_by_role() {
        let db = db();
        // the outgoing gallery holds a merged output at ordinal 0
        let id = post(&db, &["merged"]);
        db.with(|conn| {
            // two undo sources and the merge row that produced the output
            for hash in ["src0", "src1"] {
                blob(conn, hash, "png", 10);
            }
            for (ordinal, hash) in [(0i64, "src0"), (1, "src1")] {
                conn.execute(
                    "INSERT INTO media_merge_sources
                     (post_id, ordinal, blob_hash, is_video, sensitive) VALUES (?1, ?2, ?3, 0, 0)",
                    params![id, ordinal, hash],
                )
                .unwrap();
            }
            conn.execute(
                "INSERT INTO media_merges (post_id, first_ordinal, last_ordinal, blob_hash, width, height)
                 VALUES (?1, 0, 1, 'merged', 8, 8)",
                params![id],
            )
            .unwrap();
            // a compression output that is not in the outgoing gallery
            blob(conn, "squeezed", "png", 5);
            conn.execute(
                "INSERT INTO media_compressions (post_id, first_ordinal, blob_hash, width, height)
                 VALUES (?1, 1, 'squeezed', 4, 4)",
                params![id],
            )
            .unwrap();
            Ok(())
        })
        .unwrap();

        let archived = archive_of(&db, id);
        assert_eq!(archived.len(), 4, "got {archived:?}");
        assert_eq!(archived[0].role, PUBLISHED);
        assert_eq!(archived[0].file_name(), "00.png");
        let by_hash: std::collections::HashMap<&str, &ArchivedBlob> = archived
            .iter()
            .map(|blob| (blob.hash.as_str(), blob))
            .collect();
        assert_eq!(by_hash["merged"].role, PUBLISHED);
        assert_eq!(by_hash["src0"].role, ORIGINALS);
        assert_eq!(by_hash["src0"].file_name(), "originals/src0.png");
        assert_eq!(by_hash["src1"].role, ORIGINALS);
        // the compression output is a derivative, so it is an edit
        assert_eq!(by_hash["squeezed"].role, EDITS);
        assert_eq!(by_hash["squeezed"].file_name(), "edits/squeezed.png");
    }

    #[test]
    fn a_video_derivative_is_an_edit_and_the_source_video_is_an_original() {
        let db = db();
        // the outgoing gallery holds the compressed MP4 at ordinal 0
        let id = post_media(&db, &[new_video("encoded", Some("poster"))]);
        db.with(|conn| {
            blob(conn, "source", "mp4", 2_000);
            // the source video is retained for undo; the compression row links
            // the published MP4 and its locally derived poster frame
            conn.execute(
                "INSERT INTO media_merge_sources
                 (post_id, ordinal, blob_hash, mime, width, height, is_video, poster_hash,
                  sensitive, meta_json)
                 VALUES (?1, 0, 'source', 'video/mp4', 1920, 1080, 1, 'poster', 0, NULL)",
                params![id],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO media_compressions
                 (post_id, first_ordinal, blob_hash, width, height, poster_hash)
                 VALUES (?1, 0, 'encoded', 1280, 720, 'poster')",
                params![id],
            )
            .unwrap();
            Ok(())
        })
        .unwrap();

        let archived = archive_of(&db, id);
        let by_hash: std::collections::HashMap<&str, &ArchivedBlob> = archived
            .iter()
            .map(|blob| (blob.hash.as_str(), blob))
            .collect();
        assert_eq!(
            archived.len(),
            2,
            "posters never leave the machine: {archived:?}"
        );
        assert_eq!(by_hash["encoded"].role, PUBLISHED);
        assert_eq!(by_hash["encoded"].file_name(), "00.mp4");
        assert_eq!(by_hash["source"].role, ORIGINALS);
        assert_eq!(by_hash["source"].file_name(), "originals/source.mp4");
        assert!(!by_hash.contains_key("poster"));

        // hiding the derivative keeps its derivative role and still archives
        // the original source video
        let hidden = archive_without(&db, id, &["encoded"]);
        let by_hash: std::collections::HashMap<&str, &ArchivedBlob> = hidden
            .iter()
            .map(|blob| (blob.hash.as_str(), blob))
            .collect();
        assert_eq!(by_hash["encoded"].role, EDITS);
        assert_eq!(by_hash["encoded"].file_name(), "edits/encoded.mp4");
        assert_eq!(by_hash["source"].role, ORIGINALS);
    }

    #[test]
    fn a_source_published_again_is_not_an_extra() {
        let db = db();
        let id = post(&db, &["plain"]);
        // a reorder retained the source row; the file is published, so it
        // must not be duplicated under originals/
        db.with(|conn| {
            conn.execute(
                "INSERT INTO media_merge_sources
                 (post_id, ordinal, blob_hash, is_video, sensitive) VALUES (?1, 0, 'plain', 0, 0)",
                params![id],
            )
            .unwrap();
            Ok(())
        })
        .unwrap();
        let archived = archive_of(&db, id);
        assert_eq!(archived.len(), 1, "got {archived:?}");
        assert_eq!(archived[0].role, PUBLISHED);
    }

    #[test]
    fn hidden_items_archive_as_originals_or_edits() {
        let db = db();
        let id = post(&db, &["shown", "hidden-plain", "hidden-merged"]);
        db.with(|conn| {
            conn.execute(
                "INSERT INTO media_merges (post_id, first_ordinal, last_ordinal, blob_hash, width, height)
                 VALUES (?1, 0, 1, 'hidden-merged', 8, 8)",
                params![id],
            )
            .unwrap();
            Ok(())
        })
        .unwrap();
        // only "shown" is in the outgoing gallery
        let archived = archive_without(&db, id, &["hidden-plain", "hidden-merged"]);
        let by_hash: std::collections::HashMap<&str, &ArchivedBlob> = archived
            .iter()
            .map(|blob| (blob.hash.as_str(), blob))
            .collect();
        assert_eq!(by_hash["shown"].role, PUBLISHED);
        assert_eq!(by_hash["hidden-plain"].role, ORIGINALS);
        assert_eq!(by_hash["hidden-merged"].role, EDITS);
    }

    #[test]
    fn planned_files_carry_the_upload_flag() {
        let planned = PlannedFile {
            role: PUBLISHED,
            blob_hash: "a",
            object_key: "pixiv/x/1/00.png",
            bytes: 3,
            uploaded: true,
        };
        assert_eq!(planned.role, PUBLISHED);
        assert!(planned.uploaded);
    }
}
