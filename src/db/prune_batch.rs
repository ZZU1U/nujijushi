//! Bulk reads for the storage prune planner. The caller supplies bounded chunks.

use std::collections::{HashMap, HashSet};

use crate::error::Result;
use crate::model::Post;

use super::archive::{self, ArchivedBlob, BlobInfo};
use super::mirrors::MirrorFileRow;
use super::sql::{Connection, Row, in_list, params_from_iter};
use super::{media_merges, posts};

pub(crate) struct Candidate {
    /// Archive identity and the outgoing gallery, not a fully hydrated post.
    pub(crate) post: Post,
    pub(crate) archive: Vec<ArchivedBlob>,
    pub(crate) ledgers: Vec<(String, MirrorFileRow)>,
}

fn grouped<T>(
    conn: &Connection,
    sql: &str,
    ids: &[i64],
    mut read: impl FnMut(&Row) -> Result<T>,
) -> Result<HashMap<i64, Vec<T>>> {
    let mut groups = HashMap::<_, Vec<_>>::new();
    let mut stmt = conn.prepare(sql)?;
    for row in stmt.query_map(params_from_iter(ids), |row| {
        Ok((row.get::<_, i64>(0)?, read(row)?))
    })? {
        let (id, value) = row?;
        groups.entry(id).or_default().push(value);
    }
    Ok(groups)
}

pub(crate) fn load(conn: &Connection, ids: &[i64]) -> Result<HashMap<i64, Candidate>> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let list = in_list(1, ids.len());
    let mut stmt = conn.prepare(&format!(
        "SELECT p.id, p.source, p.source_id, p.url, NULL AS title, NULL AS description,
                p.rating, p.posted_at, p.imported_at, p.nsfw_override, p.state, NULL AS notes,
                p.caption_url, a.id AS author_id, a.source AS author_source,
                a.source_id AS author_source_id, a.name AS author_name,
                a.handle AS author_handle, a.url AS author_url, a.blocked AS author_blocked,
                {}
         FROM posts p LEFT JOIN authors a ON a.id = p.author_id {}
         WHERE p.id IN {list}",
        posts::CREDIT_COLUMNS,
        posts::CREDIT_JOINS,
    ))?;
    let posts = stmt.query_map(params_from_iter(ids), posts::credited_post)?;
    let mut media = grouped(
        conn,
        &format!(
            "SELECT m.post_id, m.id, m.ordinal, m.blob_hash, m.mime, m.width, m.height,
                    m.is_video, m.poster_hash, m.{sensitive}, NULL AS meta_json, b.ext, b.bytes
             FROM media m JOIN blobs b ON b.hash = m.blob_hash
             WHERE m.post_id IN {list} ORDER BY m.post_id, m.ordinal",
            sensitive = conn.dialect().quote("sensitive"),
        ),
        ids,
        posts::media_from_row,
    )?;
    let mut sources = grouped(
        conn,
        &format!(
            "SELECT s.post_id, s.blob_hash, b.ext, b.bytes
             FROM media_merge_sources s JOIN blobs b ON b.hash = s.blob_hash
             WHERE s.post_id IN {list} ORDER BY s.post_id, s.ordinal"
        ),
        ids,
        |row| Ok((row.get(1)?, row.get(2)?, row.get(3)?)),
    )?;
    // Keep the output hashes even without blob catalogue metadata, like the
    // per-post classifier. Only catalogue-backed outputs can add edit files.
    let mut derivatives = grouped(
        conn,
        &format!(
            "SELECT m.post_id, m.blob_hash, b.ext, b.bytes
             FROM media_merges m LEFT JOIN blobs b ON b.hash = m.blob_hash
             WHERE m.post_id IN {list}
             UNION ALL
             SELECT c.post_id, c.blob_hash, b.ext, b.bytes
             FROM media_compressions c LEFT JOIN blobs b ON b.hash = c.blob_hash
             WHERE c.post_id IN {list}"
        ),
        ids,
        |row| Ok((row.get::<_, String>(1)?, row.get(2)?, row.get(3)?)),
    )?;
    let mut visibility = visibility(conn, ids, &list)?;
    let mut ledgers = grouped(
        conn,
        &format!(
            "SELECT post_id, sink, role, blob_hash, object_key, bytes, archived_at
             FROM mirror_files WHERE post_id IN {list}
             ORDER BY post_id, sink, role, object_key"
        ),
        ids,
        |row| {
            Ok((
                row.get(1)?,
                MirrorFileRow {
                    role: row.get(2)?,
                    blob_hash: row.get(3)?,
                    object_key: row.get(4)?,
                    bytes: row.get(5)?,
                    archived_at: row.get(6)?,
                },
            ))
        },
    )?;

    let mut candidates = HashMap::with_capacity(ids.len());
    for post in posts {
        let mut post = post?;
        let id = post.id;
        post.media = media.remove(&id).unwrap_or_default();
        let sources = sources.remove(&id).unwrap_or_default();
        let hidden = visibility.remove(&id).map_or_else(
            || Ok(Vec::new()),
            |visible| visible.hidden_positions(&sources, &post),
        )?;
        let outgoing = post
            .media
            .iter()
            .enumerate()
            .filter_map(|(index, item)| hidden.binary_search(&index).is_err().then_some(item));
        let archive = if outgoing.clone().next().is_some() {
            let mut hashes = HashSet::new();
            let mut outputs = Vec::new();
            for (hash, ext, bytes) in derivatives.remove(&id).unwrap_or_default() {
                if let (Some(ext), Some(bytes)) = (ext, bytes) {
                    outputs.push((hash.clone(), ext, bytes));
                }
                hashes.insert(hash);
            }
            archive::classify_blobs(&post.media, outgoing, sources, &hashes, outputs)
        } else {
            Vec::new()
        };
        media_merges::retain_visible(&mut post.media, &hidden);
        candidates.insert(
            id,
            Candidate {
                post,
                archive,
                ledgers: ledgers.remove(&id).unwrap_or_default(),
            },
        );
    }
    Ok(candidates)
}

struct Visibility {
    hidden: HashSet<(String, i64)>,
    order: Vec<(String, i64)>,
    merges: Vec<Vec<usize>>,
}

impl Visibility {
    fn hidden_positions(&self, sources: &[BlobInfo], post: &Post) -> Result<Vec<usize>> {
        let fallback = if sources.is_empty() {
            &post.media[..]
        } else {
            &[]
        };
        let hashes = sources
            .iter()
            .map(|(hash, _, _)| hash.as_str())
            .chain(fallback.iter().map(|item| item.blob_hash.as_str()));
        media_merges::hidden_positions_from(
            hashes,
            self.merges.iter().map(Vec::as_slice),
            &self.order,
            &self.hidden,
        )
    }
}

fn visibility(conn: &Connection, ids: &[i64], list: &str) -> Result<HashMap<i64, Visibility>> {
    let hidden = grouped(
        conn,
        &format!(
            "SELECT post_id, blob_hash, occurrence FROM media_hidden_sources WHERE post_id IN {list}"
        ),
        ids,
        |row| Ok((row.get(1)?, row.get(2)?)),
    )?;
    if hidden.is_empty() {
        return Ok(HashMap::new());
    }
    // Without hidden occurrences, neither the original order nor merge
    // membership affects the already-materialised outgoing media rows.
    let ids: Vec<_> = hidden.keys().copied().collect();
    let list = in_list(1, ids.len());
    let mut orders = grouped(
        conn,
        &format!(
            "SELECT post_id, blob_hash, occurrence FROM media_gallery_order
             WHERE post_id IN {list} ORDER BY post_id, position"
        ),
        &ids,
        |row| Ok((row.get(1)?, row.get(2)?)),
    )?;
    // The left join preserves an empty membership as an error in the layout,
    // just as when loading each merge's members individually.
    let mut members = grouped(
        conn,
        &format!(
            "SELECT m.post_id, m.id, mm.source_ordinal
             FROM media_merges m JOIN blobs b ON b.hash = m.blob_hash
             LEFT JOIN media_merge_members mm ON mm.merge_id = m.id
             WHERE m.post_id IN {list} ORDER BY m.post_id, m.first_ordinal, mm.source_ordinal"
        ),
        &ids,
        |row| Ok((row.get::<_, i64>(1)?, row.get::<_, Option<u32>>(2)?)),
    )?;
    Ok(hidden
        .into_iter()
        .map(|(id, hidden)| {
            let members = members.remove(&id).unwrap_or_default();
            let merges = members
                .chunk_by(|a, b| a.0 == b.0)
                .map(|rows| {
                    rows.iter()
                        .filter_map(|(_, ordinal)| ordinal.map(|ordinal| ordinal as usize))
                        .collect()
                })
                .collect();
            let order = orders.remove(&id).unwrap_or_default();
            (
                id,
                Visibility {
                    hidden: hidden.into_iter().collect(),
                    order,
                    merges,
                },
            )
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{Db, mirrors};

    #[test]
    fn bulk_plan_matches_outgoing_ordinals_archive_roles_and_sink_ledgers() {
        let db = Db::open_in_memory().unwrap();
        db.with(|conn| {
            conn.execute_batch(
                "INSERT INTO authors (id,source,source_id,name,handle,created_at)
                 VALUES (1,'pixiv','101','Artist Name','artist_handle','2024-01-01T00:00:00Z');
                 INSERT INTO posts (id,source,source_id,author_id,title,imported_at,updated_at) VALUES
                    (1,'pixiv','1',1,'ignored','2024-01-01T00:00:00Z','2024-01-01T00:00:00Z'),
                    (2,'pixiv','2',NULL,NULL,'2024-01-01T00:00:00Z','2024-01-01T00:00:00Z'),
                    (3,'pixiv','3',NULL,NULL,'2024-01-01T00:00:00Z','2024-01-01T00:00:00Z');
                 INSERT INTO blobs (hash,ext,bytes,created_at) VALUES
                    ('first','png',1,'2024-01-01'),('shared','png',2,'2024-01-01'),
                    ('hidden','png',3,'2024-01-01'),('third','png',4,'2024-01-01'),
                    ('merge','png',5,'2024-01-01'),('compressed','jpg',6,'2024-01-01');
                 INSERT INTO media (post_id,ordinal,blob_hash) VALUES
                    (1,0,'third'),(1,1,'compressed'),(1,2,'shared'),
                    (2,0,'shared'),(2,1,'shared'),(3,0,'hidden');
                 INSERT INTO media_merge_sources (post_id,ordinal,blob_hash,is_video,sensitive) VALUES
                    (1,0,'first',0,0),(1,1,'shared',0,0),(1,2,'hidden',0,0),(1,3,'third',0,0);
                 INSERT INTO media_merges (id,post_id,first_ordinal,last_ordinal,blob_hash,width,height)
                 VALUES (1,1,0,2,'merge',1,1);
                 INSERT INTO media_merge_members (merge_id,source_ordinal) VALUES (1,0),(1,2);
                 INSERT INTO media_compressions (post_id,first_ordinal,blob_hash,width,height)
                 VALUES (1,0,'compressed',1,1);
                 INSERT INTO media_gallery_order (post_id,position,blob_hash,occurrence) VALUES
                    (1,0,'third',0),(1,1,'hidden',0),(1,2,'shared',0),(1,3,'first',0);
                 INSERT INTO media_hidden_sources (post_id,blob_hash,occurrence) VALUES
                    (1,'hidden',0),(2,'shared',1),(3,'hidden',0);
                 INSERT INTO mirror_files (post_id,sink,role,blob_hash,object_key,bytes,archived_at) VALUES
                    (1,'local','edits','merge','p/edits/merge.png',5,NULL),
                    (1,'s3','published','third','p/00.png',4,'2024-01-02T00:00:00Z'),
                    (2,'webdav','originals','shared','old/shared.png',2,NULL);",
            )?;

            let batch = load(conn, &[3, 1, 2])?;
            for id in [1, 2, 3] {
                let expected = media_merges::outgoing_post(conn, id)?;
                let candidate = &batch[&id];
                assert_eq!(candidate.post.author, expected.author);
                assert_eq!(candidate.post.media, expected.media);
                assert!(candidate.post.title.is_none());
                if expected.media.is_empty() {
                    assert!(candidate.archive.is_empty());
                } else {
                    assert_eq!(candidate.archive, archive::blobs(conn, id, &expected.media)?);
                }
                let mut expected_ledgers = Vec::new();
                for sink in ["local", "s3", "webdav"] {
                    expected_ledgers.extend(
                        mirrors::files(conn, id, sink)?
                            .into_iter()
                            .map(|row| (sink.to_string(), row)),
                    );
                }
                assert_eq!(candidate.ledgers, expected_ledgers);
            }
            assert_eq!(
                batch[&1]
                    .archive
                    .iter()
                    .map(ArchivedBlob::file_name)
                    .collect::<Vec<_>>(),
                ["00.png", "02.png", "edits/compressed.jpg", "originals/first.png",
                 "originals/hidden.png", "edits/merge.png"],
            );
            assert_eq!(batch[&2].archive.len(), 1);
            assert!(batch[&3].post.media.is_empty());
            assert!(load(conn, &[])?.is_empty());
            Ok(())
        })
        .unwrap();
    }
}
