//! The retained source gallery and its visible image edits.

mod archives;

use std::collections::{HashMap, HashSet};

use crate::db::sql::{Connection, Dialect, OptionalExtension, TransactionBehavior, params};

use super::{
    jobs,
    posts::{self, NewMedia},
};
use crate::blob::{BlobStore, Ingested};
use crate::error::{Error, Result};
use crate::media::compress::Compression;
use crate::model::MediaItem;

pub(crate) use archives::{GalleryArchive, gallery_archives};

/// The gallery-edit job kind for replacing one outgoing video with an MP4
/// derivative. The source video stays in [`media_merge_sources`] for undo.
pub const KIND_COMPRESS_VIDEO: &str = "compress_video";

struct Merge {
    id: i64,
    members: Vec<usize>,
    item: NewMedia,
}

fn merges(conn: &Connection, post_id: i64) -> Result<Vec<Merge>> {
    let mut statement = conn.prepare(
        "SELECT m.id, m.first_ordinal, m.blob_hash, m.width, m.height, b.ext, b.bytes
         FROM media_merges m JOIN blobs b ON b.hash = m.blob_hash
         WHERE m.post_id = ?1 ORDER BY m.first_ordinal",
    )?;
    let rows = statement.query_map([post_id], |row| {
        Ok(Merge {
            id: row.get(0)?,
            members: Vec::new(),
            item: NewMedia {
                blob_hash: row.get(2)?,
                width: row.get(3)?,
                height: row.get(4)?,
                ext: row.get(5)?,
                bytes: row.get(6)?,
                mime: Some(
                    if row.get::<_, Option<String>>(5)?.as_deref() == Some("jpg") {
                        "image/jpeg"
                    } else {
                        "image/png"
                    }
                    .into(),
                ),
                is_video: false,
                poster_hash: None,
                sensitive: false,
                meta_json: None,
            },
        })
    })?;
    let mut membership = conn.prepare(
        "SELECT source_ordinal FROM media_merge_members WHERE merge_id = ?1 ORDER BY source_ordinal",
    )?;
    let mut out = Vec::new();
    for row in rows {
        let mut merge = row?;
        merge.members = membership
            .query_map([merge.id], |row| Ok(row.get::<_, u32>(0)? as usize))?
            .collect::<Result<_>>()?;
        out.push(merge);
    }
    Ok(out)
}

fn sources(conn: &Connection, post_id: i64) -> Result<Vec<NewMedia>> {
    let mut statement = conn.prepare(&format!(
        "SELECT s.blob_hash, b.ext, b.bytes, s.mime, s.width, s.height,
                s.is_video, s.poster_hash, s.{sensitive}, s.meta_json
         FROM media_merge_sources s JOIN blobs b ON b.hash = s.blob_hash
         WHERE s.post_id = ?1 ORDER BY s.ordinal",
        sensitive = conn.dialect().quote("sensitive")
    ))?;
    statement
        .query_map([post_id], |row| {
            Ok(NewMedia {
                blob_hash: row.get(0)?,
                ext: row.get(1)?,
                bytes: row.get(2)?,
                mime: row.get(3)?,
                width: row.get(4)?,
                height: row.get(5)?,
                is_video: row.get(6)?,
                poster_hash: row.get(7)?,
                sensitive: row.get(8)?,
                meta_json: row.get(9)?,
            })
        })?
        .collect::<Result<_>>()
}

fn save_sources(conn: &Connection, post_id: i64, sources: &[NewMedia]) -> Result<()> {
    conn.execute(
        "DELETE FROM media_merge_sources WHERE post_id = ?1",
        [post_id],
    )?;
    let mut statement = conn.prepare(&format!(
        "INSERT INTO media_merge_sources (post_id, ordinal, blob_hash, mime, width, height,
                                        is_video, poster_hash, {sensitive}, meta_json)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        sensitive = conn.dialect().quote("sensitive")
    ))?;
    for (ordinal, item) in sources.iter().enumerate() {
        posts::ensure_media_blobs(conn, item)?;
        statement.execute(params![
            post_id,
            ordinal as i64,
            item.blob_hash,
            item.mime,
            item.width,
            item.height,
            item.is_video,
            item.poster_hash,
            item.sensitive,
            item.meta_json
        ])?;
    }
    Ok(())
}

// A merged image takes the position of its first member in the preferred order.
// Membership retains canonical source ordinals for merge and compression records.
fn layout(
    conn: &Connection,
    post_id: i64,
    sources: &[NewMedia],
    merges: &[Merge],
) -> Result<Vec<Vec<usize>>> {
    slots(
        &source_keys(sources),
        &preferred_order(conn, post_id)?,
        merges.iter().map(|merge| merge.members.as_slice()),
    )
}

fn slots<'a>(
    keys: &[(&str, i64)],
    order: &[(String, i64)],
    merges: impl IntoIterator<Item = &'a [usize]>,
) -> Result<Vec<Vec<usize>>> {
    let mut covered = vec![None; keys.len()];
    for members in merges {
        let [_, _, ..] = members else {
            return Err(Error::other("invalid gallery merge membership"));
        };
        for &member in members {
            if member >= keys.len() || covered[member].replace(members).is_some() {
                return Err(Error::other("overlapping or missing gallery merge member"));
            }
        }
    }
    let mut shown = HashSet::new();
    Ok(ordered_source_keys(keys, order)
        .into_iter()
        .filter_map(|index| match covered[index] {
            Some(members) => shown.insert(members[0]).then(|| members.to_vec()),
            None => Some(vec![index]),
        })
        .collect())
}

fn compressions(conn: &Connection, post_id: i64) -> Result<HashMap<usize, NewMedia>> {
    let mut statement = conn.prepare(
        "SELECT c.first_ordinal, c.blob_hash, c.width, c.height, b.bytes, b.ext, c.poster_hash
         FROM media_compressions c JOIN blobs b ON b.hash = c.blob_hash WHERE c.post_id = ?1",
    )?;
    statement
        .query_map([post_id], |row| {
            let ext: String = row.get(5)?;
            Ok((
                row.get::<_, u32>(0)? as usize,
                NewMedia {
                    blob_hash: row.get(1)?,
                    width: row.get(2)?,
                    height: row.get(3)?,
                    bytes: row.get(4)?,
                    mime: crate::blob::mime_for(&ext).map(str::to_owned),
                    is_video: crate::blob::is_video_ext(&ext),
                    ext,
                    poster_hash: row.get(6)?,
                    sensitive: false,
                    meta_json: None,
                },
            ))
        })?
        .collect::<Result<_>>()
}

fn rebuild(conn: &Connection, post_id: i64, sources: &[NewMedia]) -> Result<()> {
    let merges = merges(conn, post_id)?;
    let slots = layout(conn, post_id, sources, &merges)?;
    let mut merged: HashMap<_, _> = merges
        .into_iter()
        .map(|merge| (merge.members[0], merge.item))
        .collect();
    let mut compressed = compressions(conn, post_id)?;
    let mut active = Vec::with_capacity(slots.len());
    for members in slots {
        let start = members[0];
        let mut item = merged
            .remove(&start)
            .unwrap_or_else(|| sources[start].clone());
        item.sensitive = members.iter().any(|&index| sources[index].sensitive);
        if let Some(mut replacement) = compressed.remove(&start) {
            replacement.sensitive = item.sensitive;
            replacement.meta_json = item.meta_json.clone();
            // An image derivative has no poster of its own; a video keeps the
            // frame that was captured from its source unless the edit supplied one.
            if replacement.is_video && replacement.poster_hash.is_none() {
                replacement.poster_hash = item.poster_hash.clone();
            }
            item = replacement;
        }
        active.push(item);
    }
    let current = posts::media(conn, post_id)?;
    if !current
        .iter()
        .map(NewMedia::from)
        .eq(active.iter().cloned())
    {
        posts::replace_media(conn, post_id, &active)?;
    }
    Ok(())
}

/// Apply fresh source media and report when it replaces local edits.
pub(super) fn refresh(conn: &Connection, post_id: i64, imported: &[NewMedia]) -> Result<bool> {
    let previous = sources(conn, post_id)?;
    let order = preferred_order(conn, post_id)?;
    if previous.is_empty() && order.is_empty() {
        posts::replace_media(conn, post_id, imported)?;
        update_mirror_visibility(conn, post_id)?;
        return Ok(false);
    }
    if previous
        .iter()
        .map(|item| &item.blob_hash)
        .eq(imported.iter().map(|item| &item.blob_hash))
    {
        // The hashes are still retained by the source gallery for this transaction.
        if previous != imported {
            save_sources(conn, post_id, imported)?;
            rebuild(conn, post_id, imported)?;
        }
        return Ok(false);
    }
    let new_positions: HashMap<_, _> = source_keys(imported)
        .into_iter()
        .enumerate()
        .map(|(index, key)| (key, index))
        .collect();
    let remap: Vec<_> = source_keys(&previous)
        .into_iter()
        .map(|key| new_positions.get(&key).copied())
        .collect();

    let saved_merges = merges(conn, post_id)?;
    let mut saved_compressions = compressions(conn, post_id)?;
    let mut kept_merges = Vec::new();
    let mut kept_compressions = Vec::new();
    let mut reset = false;
    for mut merge in saved_merges {
        let compression = saved_compressions.remove(&merge.members[0]);
        let members: Option<Vec<_>> = merge.members.iter().map(|&index| remap[index]).collect();
        let Some(mut members) = members else {
            reset = true;
            continue;
        };
        members.sort_unstable();
        if let Some(item) = compression {
            kept_compressions.push((members[0], item));
        }
        merge.members = members;
        kept_merges.push(merge);
    }
    for (index, item) in saved_compressions {
        if let Some(new_index) = remap[index] {
            kept_compressions.push((new_index, item));
        } else {
            reset = true;
        }
    }

    conn.execute("DELETE FROM media_merges WHERE post_id = ?1", [post_id])?;
    conn.execute(
        "DELETE FROM media_compressions WHERE post_id = ?1",
        [post_id],
    )?;
    if kept_merges.is_empty() && kept_compressions.is_empty() && order.is_empty() {
        conn.execute(
            "DELETE FROM media_merge_sources WHERE post_id = ?1",
            [post_id],
        )?;
        posts::replace_media(conn, post_id, imported)?;
    } else {
        if !order.is_empty() {
            save_order(conn, post_id, imported, ordered_sources(imported, &order))?;
        }
        save_sources(conn, post_id, imported)?;
        for merge in kept_merges {
            save_merge(
                conn,
                post_id,
                Some(merge.id),
                &merge.members,
                &merge.item.blob_hash,
                merge.item.width,
                merge.item.height,
            )?;
        }
        for (first, item) in kept_compressions {
            save_compression(
                conn,
                post_id,
                first,
                &item.blob_hash,
                item.width,
                item.height,
                item.poster_hash.as_deref(),
            )?;
        }
        rebuild(conn, post_id, imported)?;
    }
    update_mirror_visibility(conn, post_id)?;
    Ok(reset)
}

pub fn gallery_version(media: &[MediaItem]) -> String {
    let mut hash = blake3::Hasher::new();
    for item in media {
        hash.update(&item.id.to_le_bytes());
        hash.update(&(item.blob_hash.len() as u64).to_le_bytes());
        hash.update(item.blob_hash.as_bytes());
    }
    hash.finalize().to_hex().to_string()
}

pub fn edit_version(conn: &Connection, post_id: i64, media: &[MediaItem]) -> Result<String> {
    let version = gallery_version(media);
    let keys = hidden_source_keys(conn, post_id)?;
    let hidden = hidden_gallery_positions(conn, post_id, media, &keys)?;
    if hidden.is_empty() {
        return Ok(version);
    }
    let mut hash = blake3::Hasher::new();
    hash.update(version.as_bytes());
    hash.update(&(hidden.len() as u64).to_le_bytes());
    for index in hidden {
        hash.update(&(index as u64).to_le_bytes());
    }
    // Two archive members of one merged tile can change visibility without
    // changing the tile's visible state. Version both levels for gallery edits.
    let mut keys: Vec<_> = keys.into_iter().collect();
    keys.sort_unstable();
    for (source, occurrence) in keys {
        hash.update(&(source.len() as u64).to_le_bytes());
        hash.update(source.as_bytes());
        hash.update(&occurrence.to_le_bytes());
    }
    Ok(hash.finalize().to_hex().to_string())
}

fn verify_gallery(
    conn: &Connection,
    post_id: i64,
    media: &[MediaItem],
    version: &str,
) -> Result<()> {
    if edit_version(conn, post_id, media)? != version {
        Err(Error::invalid(
            "The gallery changed. Reload the post and select the panels again.",
        ))
    } else {
        Ok(())
    }
}

pub fn undo_ids(conn: &Connection, post_id: i64) -> Result<Vec<(usize, i64)>> {
    let merges = merges(conn, post_id)?;
    if merges.is_empty() {
        return Ok(Vec::new());
    }
    let slots = layout(conn, post_id, &sources(conn, post_id)?, &merges)?;
    Ok(slots
        .iter()
        .enumerate()
        .filter_map(|(position, members)| {
            merges
                .iter()
                .find(|merge| merge.members == *members)
                .map(|merge| (position, merge.id))
        })
        .collect())
}

fn source_keys(sources: &[NewMedia]) -> Vec<(&str, i64)> {
    source_keys_for_hashes(sources.iter().map(|item| item.blob_hash.as_str()))
}

fn source_keys_for_hashes<'a>(hashes: impl IntoIterator<Item = &'a str>) -> Vec<(&'a str, i64)> {
    let mut occurrences = HashMap::new();
    hashes
        .into_iter()
        .map(|key| {
            let count = occurrences.entry(key).or_insert(0);
            let occurrence = *count;
            *count += 1;
            (key, occurrence)
        })
        .collect()
}

fn preferred_order(conn: &Connection, post_id: i64) -> Result<Vec<(String, i64)>> {
    let mut stmt = conn.prepare(
        "SELECT blob_hash, occurrence FROM media_gallery_order WHERE post_id = ?1 ORDER BY position",
    )?;
    stmt.query_map([post_id], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_>>()
}

fn ordered_sources(sources: &[NewMedia], order: &[(String, i64)]) -> Vec<usize> {
    if order.is_empty() {
        return (0..sources.len()).collect();
    }
    ordered_source_keys(&source_keys(sources), order)
}

fn ordered_source_keys(keys: &[(&str, i64)], order: &[(String, i64)]) -> Vec<usize> {
    let mut ordinals: Vec<_> = (0..keys.len()).collect();
    if !order.is_empty() {
        let ranks: HashMap<_, _> = order
            .iter()
            .enumerate()
            .map(|(rank, (hash, occurrence))| ((hash.as_str(), *occurrence), rank))
            .collect();
        ordinals.sort_by_key(|&index| ranks.get(&keys[index]).copied().unwrap_or(usize::MAX));
    }
    ordinals
}

fn save_order(
    conn: &Connection,
    post_id: i64,
    sources: &[NewMedia],
    order: impl IntoIterator<Item = usize>,
) -> Result<()> {
    conn.execute(
        "DELETE FROM media_gallery_order WHERE post_id = ?1",
        [post_id],
    )?;
    let keys = source_keys(sources);
    let mut stmt = conn.prepare(
        "INSERT INTO media_gallery_order (post_id, position, blob_hash, occurrence)
         VALUES (?1, ?2, ?3, ?4)",
    )?;
    for (position, index) in order.into_iter().enumerate() {
        let (hash, occurrence) = keys[index];
        stmt.execute(params![post_id, position as i64, hash, occurrence])?;
    }
    Ok(())
}

fn gallery_sources(conn: &Connection, post_id: i64, media: &[MediaItem]) -> Result<Vec<NewMedia>> {
    let mut original = sources(conn, post_id)?;
    if original.is_empty() {
        original = media.iter().map(NewMedia::from).collect();
    }
    Ok(original)
}

/// The archive-order `(blob_hash, occurrence)` keys of a post's retained source
/// gallery. Hidden rows are stored against this enumeration, so callers that
/// need to hide a source item (recurring media rules) must use it too instead
/// of counting media rows themselves.
pub(crate) fn source_keys_for_post(conn: &Connection, post_id: i64) -> Result<Vec<(String, i64)>> {
    let media = posts::media(conn, post_id)?;
    let original = gallery_sources(conn, post_id, &media)?;
    Ok(source_keys(&original)
        .into_iter()
        .map(|(hash, occurrence)| (hash.to_owned(), occurrence))
        .collect())
}

pub fn hidden_positions(
    conn: &Connection,
    post_id: i64,
    media: &[MediaItem],
) -> Result<Vec<usize>> {
    hidden_gallery_positions(conn, post_id, media, &hidden_source_keys(conn, post_id)?)
}

fn hidden_gallery_positions(
    conn: &Connection,
    post_id: i64,
    media: &[MediaItem],
    hidden: &HashSet<(String, i64)>,
) -> Result<Vec<usize>> {
    if hidden.is_empty() {
        return Ok(Vec::new());
    }
    let original = gallery_sources(conn, post_id, media)?;
    hidden_positions_from(
        original.iter().map(|item| item.blob_hash.as_str()),
        merges(conn, post_id)?
            .iter()
            .map(|merge| merge.members.as_slice()),
        &preferred_order(conn, post_id)?,
        hidden,
    )
}

fn hidden_source_keys(conn: &Connection, post_id: i64) -> Result<HashSet<(String, i64)>> {
    let mut statement =
        conn.prepare("SELECT blob_hash, occurrence FROM media_hidden_sources WHERE post_id = ?1")?;
    statement
        .query_map([post_id], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect()
}

/// Apply the same visibility rules to a gallery loaded in a bulk read.
pub(super) fn hidden_positions_from<'a, 'b>(
    original_hashes: impl IntoIterator<Item = &'a str>,
    merges: impl IntoIterator<Item = &'b [usize]>,
    order: &[(String, i64)],
    hidden: &HashSet<(String, i64)>,
) -> Result<Vec<usize>> {
    let keys = source_keys_for_hashes(original_hashes);
    let hidden: HashSet<(&str, i64)> = hidden
        .iter()
        .map(|(hash, count)| (hash.as_str(), *count))
        .collect();
    let slots = slots(&keys, order, merges)?;
    Ok(slots
        .iter()
        .enumerate()
        .filter(|(_, members)| {
            members
                .iter()
                .any(|&ordinal| hidden.contains(&keys[ordinal]))
        })
        .map(|(index, _)| index)
        .collect())
}

pub fn outgoing(conn: &Connection, mut post: crate::model::Post) -> Result<crate::model::Post> {
    let hidden = hidden_positions(conn, post.id, &post.media)?;
    retain_visible(&mut post.media, &hidden);
    Ok(post)
}

pub(super) fn retain_visible(media: &mut Vec<MediaItem>, hidden: &[usize]) {
    let mut position = 0;
    media.retain(|_| {
        let visible = hidden.binary_search(&position).is_err();
        position += 1;
        visible
    });
}

pub fn outgoing_post(conn: &Connection, post_id: i64) -> Result<crate::model::Post> {
    outgoing(conn, posts::get(conn, post_id)?)
}

/// True when the post has an explicit saved gallery order. Automatic cover
/// ordering must leave such a manual order alone.
pub fn has_gallery_order(conn: &Connection, post_id: i64) -> Result<bool> {
    Ok(!preferred_order(conn, post_id)?.is_empty())
}

/// The outgoing gallery for several posts, loaded and filtered in one snapshot.
pub fn outgoing_posts(
    conn: &Connection,
    ids: &[i64],
) -> Result<std::collections::HashMap<i64, crate::model::Post>> {
    let posts = posts::get_many(conn, ids)?;
    let mut out = std::collections::HashMap::with_capacity(posts.len());
    for post in posts.into_values() {
        let id = post.id;
        out.insert(id, outgoing(conn, post)?);
    }
    Ok(out)
}

pub fn publish_snapshot(
    conn: &mut Connection,
    post_id: i64,
) -> Result<(crate::model::Post, String)> {
    let tx = conn.transaction()?;
    // A queued merge/compression must finish before a lease can snapshot the
    // gallery; the edit and the send would otherwise race on the same media.
    if active_gallery_edit(&tx, post_id)? {
        return Err(Error::invalid(
            "Wait for the gallery edit to finish before publishing",
        ));
    }
    let post = posts::get(&tx, post_id)?;
    let revision = edit_version(&tx, post_id, &post.media)?;
    let outgoing = outgoing(&tx, post)?;
    tx.commit()?;
    Ok((outgoing, revision))
}

pub fn current_revision(conn: &Connection, post_id: i64) -> Result<String> {
    edit_version(conn, post_id, &posts::media(conn, post_id)?)
}

pub fn reorder(conn: &mut Connection, post_id: i64, ids: &[i64], version: &str) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let media = posts::get(&tx, post_id)?.media;
    verify_gallery(&tx, post_id, &media, version)?;
    let positions: HashMap<_, _> = media
        .iter()
        .enumerate()
        .map(|(index, item)| (item.id, index))
        .collect();
    if ids.len() != positions.len()
        || ids.iter().copied().collect::<HashSet<_>>().len() != ids.len()
        || !ids.iter().all(|id| positions.contains_key(id))
    {
        return Err(Error::invalid(
            "Send every current artwork item exactly once",
        ));
    }
    if latest_job(&tx, post_id)?.is_some_and(|job| job.is_active()) {
        return Err(Error::invalid("Wait for the gallery edit to finish"));
    }
    if super::queue::for_post(&tx, post_id)?
        .iter()
        .any(|(_, _, state)| *state == crate::model::QueueState::Sending)
    {
        return Err(Error::invalid(
            "Wait for the current send to finish before reordering the gallery",
        ));
    }
    if media.iter().map(|item| item.id).eq(ids.iter().copied()) {
        return Ok(());
    }
    let original = retain_sources(&tx, post_id, &media)?;
    let mut slots = layout(&tx, post_id, &original, &merges(&tx, post_id)?)?;
    if slots.len() != media.len() {
        return Err(Error::other("invalid gallery edit layout"));
    }
    let mut ranks = vec![0; original.len()];
    for (rank, index) in ordered_sources(&original, &preferred_order(&tx, post_id)?)
        .into_iter()
        .enumerate()
    {
        ranks[index] = rank;
    }
    for members in &mut slots {
        members.sort_by_key(|&index| ranks[index]);
    }
    let order = ids
        .iter()
        .flat_map(|id| slots[positions[id]].iter().copied());
    save_order(&tx, post_id, &original, order)?;
    posts::reorder_media(&tx, post_id, ids)?;
    requeue_mirrors(&tx, post_id);
    tx.commit()?;
    Ok(())
}

pub fn set_hidden(
    conn: &mut Connection,
    post_id: i64,
    media_id: i64,
    version: &str,
    hidden: bool,
) -> Result<()> {
    set_visibility(
        conn,
        post_id,
        VisibilityTarget::Media(media_id),
        version,
        hidden,
    )
}

pub(crate) fn set_archive_hidden(
    conn: &mut Connection,
    post_id: i64,
    archive_id: usize,
    version: &str,
    hidden: bool,
) -> Result<()> {
    set_visibility(
        conn,
        post_id,
        VisibilityTarget::Archive(archive_id),
        version,
        hidden,
    )
}

enum VisibilityTarget {
    Media(i64),
    Archive(usize),
}

fn set_visibility(
    conn: &mut Connection,
    post_id: i64,
    selection: VisibilityTarget,
    version: &str,
    hidden: bool,
) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let media = posts::media(&tx, post_id)?;
    verify_gallery(&tx, post_id, &media, version)?;
    if latest_job(&tx, post_id)?.is_some_and(|job| job.is_active()) {
        return Err(Error::invalid("Wait for the gallery edit to finish"));
    }
    ensure_not_sending(&tx, post_id, "changing visibility")?;
    let original = gallery_sources(&tx, post_id, &media)?;
    let members = match selection {
        VisibilityTarget::Media(media_id) => {
            let index = media_position(&media, media_id)?;
            layout(&tx, post_id, &original, &merges(&tx, post_id)?)?
                .into_iter()
                .nth(index)
                .ok_or_else(|| Error::other("invalid gallery edit layout"))?
        }
        VisibilityTarget::Archive(id) => archives::groups(&original)
            .into_iter()
            .find(|group| group.id == id)
            .map(|group| group.members)
            .ok_or_else(|| Error::invalid("This ZIP archive is no longer in the gallery"))?,
    };
    let keys = source_keys(&original);
    let sql = if hidden {
        "INSERT OR IGNORE INTO media_hidden_sources (post_id, blob_hash, occurrence) VALUES (?1, ?2, ?3)"
    } else {
        "DELETE FROM media_hidden_sources WHERE post_id = ?1 AND blob_hash = ?2 AND occurrence = ?3"
    };
    let mut changed = false;
    for member in members {
        let (hash, occurrence) = keys[member];
        changed |= tx.execute(sql, params![post_id, hash, occurrence])? > 0;
    }
    if changed {
        update_mirror_visibility(&tx, post_id)?;
        requeue_mirrors(&tx, post_id);
    }
    tx.commit()?;
    Ok(())
}

/// A gallery edit changed what the archive holds: completed mirrors of the
/// post re-upload so the sinks' file ledger matches the new plan. Failures
/// only skip the re-queue; the edit itself stays committed.
fn requeue_mirrors(conn: &Connection, post_id: i64) {
    if let Err(err) = super::mirrors::requeue_post(conn, post_id) {
        tracing::warn!(
            post = post_id,
            "cannot re-queue mirrors after the edit: {err}"
        );
    }
}

fn update_mirror_visibility(conn: &Connection, post_id: i64) -> Result<()> {
    if super::mirrors::has_blocked(conn, post_id)?
        && !outgoing_post(conn, post_id)?.media.is_empty()
    {
        super::mirrors::unblock(conn, post_id)?;
    }
    Ok(())
}

/// Gallery edits must not replace media that a lease is already sending.
fn ensure_not_sending(conn: &Connection, post_id: i64, action: &str) -> Result<()> {
    if super::queue::for_post(conn, post_id)?
        .iter()
        .any(|(_, _, state)| *state == crate::model::QueueState::Sending)
    {
        return Err(Error::invalid(format!(
            "Wait for the current send to finish before {action}"
        )));
    }
    Ok(())
}

pub fn undo(conn: &mut Connection, post_id: i64, merge_id: i64, version: &str) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    verify_gallery(&tx, post_id, &posts::media(&tx, post_id)?, version)?;
    let first: i64 = {
        // MySQL has no DELETE … RETURNING: read the ordinal first, then delete.
        let first = if tx.dialect() == Dialect::MySql {
            tx.query_row(
                "SELECT first_ordinal FROM media_merges WHERE post_id = ?1 AND id = ?2",
                params![post_id, merge_id],
                |row| row.get(0),
            )
            .optional()?
        } else {
            tx.query_row(
                "DELETE FROM media_merges WHERE post_id = ?1 AND id = ?2 RETURNING first_ordinal",
                params![post_id, merge_id],
                |row| row.get(0),
            )
            .optional()?
        };
        if tx.dialect() == Dialect::MySql {
            tx.execute(
                "DELETE FROM media_merges WHERE post_id = ?1 AND id = ?2",
                params![post_id, merge_id],
            )?;
        }
        first.ok_or_else(|| Error::NotFound("This merge is no longer in the gallery".into()))?
    };
    delete_compressions(&tx, post_id, first, first)?;
    restore(&tx, post_id)?;
    requeue_mirrors(&tx, post_id);
    tx.commit()?;
    Ok(())
}

fn restore(conn: &Connection, post_id: i64) -> Result<()> {
    rebuild(conn, post_id, &sources(conn, post_id)?)?;
    conn.execute(
        "DELETE FROM media_merge_sources WHERE post_id = ?1
         AND NOT EXISTS (SELECT 1 FROM media_merges WHERE post_id = ?1)
         AND NOT EXISTS (SELECT 1 FROM media_compressions WHERE post_id = ?1)
         AND NOT EXISTS (SELECT 1 FROM media_gallery_order WHERE post_id = ?1)",
        [post_id],
    )?;
    Ok(())
}

fn delete_compressions(conn: &Connection, post_id: i64, first: i64, last: i64) -> Result<usize> {
    conn.execute(
        "DELETE FROM media_compressions WHERE post_id = ?1 AND first_ordinal BETWEEN ?2 AND ?3",
        params![post_id, first, last],
    )
}

pub fn compressed_positions(conn: &Connection, post_id: i64) -> Result<Vec<usize>> {
    let compressed = compressions(conn, post_id)?;
    if compressed.is_empty() {
        return Ok(Vec::new());
    }
    let sources = sources(conn, post_id)?;
    let slots = layout(conn, post_id, &sources, &merges(conn, post_id)?)?;
    Ok(slots
        .iter()
        .enumerate()
        .filter_map(|(position, range)| compressed.contains_key(&range[0]).then_some(position))
        .collect())
}

fn media_position(media: &[MediaItem], media_id: i64) -> Result<usize> {
    media
        .iter()
        .position(|item| item.id == media_id)
        .ok_or_else(|| Error::invalid("The image is no longer in the gallery"))
}

fn editable_video(item: &MediaItem) -> bool {
    item.is_video && crate::blob::is_video_ext(&item.ext)
}

fn source_position(
    conn: &Connection,
    post_id: i64,
    sources: &[NewMedia],
    visible_position: usize,
) -> Result<usize> {
    layout(conn, post_id, sources, &merges(conn, post_id)?)?
        .get(visible_position)
        .map(|members| members[0])
        .ok_or_else(|| Error::other("invalid gallery edit layout"))
}

pub fn enqueue_compression(
    conn: &mut Connection,
    post_id: i64,
    media_id: Option<i64>,
    version: &str,
    settings: Compression,
) -> Result<Option<i64>> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let media = posts::media(&tx, post_id)?;
    verify_gallery(&tx, post_id, &media, version)?;
    let (selection, total) = if let Some(id) = media_id {
        let index = media_position(&media, id)?;
        if !crate::media::merge::supports(&media[index]) {
            return Err(Error::invalid("Select a still JPEG, PNG or WebP image"));
        }
        (id.to_string(), 1)
    } else {
        if !media.iter().any(crate::media::merge::supports) {
            return Err(Error::invalid(
                "This post has no supported images to compress",
            ));
        }
        ("all".into(), media.len() as i64)
    };
    if latest_job(&tx, post_id)?.is_some_and(|job| job.is_active()) {
        return Ok(None);
    }
    let payload = format!(
        "{selection}:{version}:{}:{}",
        settings.quality(),
        settings.fits_telegram(),
    );
    let job_id = jobs::create(&tx, "compress_media", &payload, total)?;
    jobs::attach_post(&tx, job_id, post_id)?;
    tx.commit()?;
    Ok(Some(job_id))
}

pub fn compression_input(
    conn: &Connection,
    post_id: i64,
    media_id: i64,
    version: &str,
) -> Result<NewMedia> {
    let media = posts::media(conn, post_id)?;
    verify_gallery(conn, post_id, &media, version)?;
    let index = media_position(&media, media_id)?;
    compression_sources(conn, post_id, &media)?
        .into_iter()
        .nth(index)
        .ok_or_else(|| Error::invalid("Invalid gallery layout"))
}

fn compression_sources(
    conn: &Connection,
    post_id: i64,
    media: &[MediaItem],
) -> Result<Vec<NewMedia>> {
    let original = gallery_sources(conn, post_id, media)?;
    let merges = merges(conn, post_id)?;
    let slots = layout(conn, post_id, &original, &merges)?;
    let mut merged: HashMap<_, _> = merges
        .into_iter()
        .map(|merge| (merge.members[0], merge.item))
        .collect();
    Ok(slots
        .into_iter()
        .map(|slot| {
            let first = slot[0];
            merged
                .remove(&first)
                .unwrap_or_else(|| original[first].clone())
        })
        .collect())
}

pub(crate) fn batch_compression_input(
    conn: &mut Connection,
    post_id: i64,
    version: &str,
) -> Result<Vec<Option<NewMedia>>> {
    let tx = conn.transaction()?;
    let media = posts::media(&tx, post_id)?;
    verify_gallery(&tx, post_id, &media, version)?;
    let sources = compression_sources(&tx, post_id, &media)?;
    if sources.len() != media.len() {
        return Err(Error::invalid("Invalid gallery layout"));
    }
    Ok(media
        .iter()
        .zip(sources)
        .map(|(item, source)| crate::media::merge::supports(item).then_some(source))
        .collect())
}

pub(crate) fn finish_batch_compression(
    conn: &mut Connection,
    store: &BlobStore,
    job_id: i64,
    post_id: i64,
    version: &str,
    outputs: &[Option<(std::path::PathBuf, std::path::PathBuf)>],
) -> Result<String> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    verify_running(&tx, job_id)?;
    let saved = apply_batch_compression(&tx, store, post_id, version, outputs)?;
    let total = outputs.len();
    let message = format!("{saved} compressed · {} skipped", total - saved);
    jobs::progress(&tx, job_id, total as i64, total as i64)?;
    jobs::set_state(&tx, job_id, "done", Some(&message))?;
    requeue_mirrors(&tx, post_id);
    tx.commit()?;
    Ok(message)
}

/// Apply staged JPEG derivatives to the outgoing gallery. Callers either own a
/// running compression job or are the import job's auto-fit pass.
pub(crate) fn apply_batch_compression(
    conn: &Connection,
    store: &BlobStore,
    post_id: i64,
    version: &str,
    outputs: &[Option<(std::path::PathBuf, std::path::PathBuf)>],
) -> Result<usize> {
    let media = posts::media(conn, post_id)?;
    verify_gallery(conn, post_id, &media, version)?;
    if outputs.len() != media.len() {
        return Err(Error::invalid("The gallery changed. Reload the post."));
    }
    if super::queue::for_post(conn, post_id)?
        .iter()
        .any(|(_, _, state)| *state == crate::model::QueueState::Sending)
    {
        return Err(Error::invalid(
            "Wait for the current send to finish before compressing the gallery",
        ));
    }
    let mut saved = 0;
    let mut retained = Vec::new();
    let mut slots = Vec::new();
    for (index, output) in outputs.iter().enumerate() {
        let Some((path, thumb_path)) = output else {
            continue;
        };
        let bytes = std::fs::read(path)?;
        if blake3::hash(&bytes).to_hex().as_str() == media[index].blob_hash {
            continue;
        }
        if retained.is_empty() {
            retained = retain_sources(conn, post_id, &media)?;
            slots = layout(conn, post_id, &retained, &merges(conn, post_id)?)?;
        }
        let output = register(
            conn,
            store,
            Rendition {
                bytes: &bytes,
                ext: "jpg",
                thumbnail: &std::fs::read(thumb_path)?,
            },
        )?;
        save_compression(
            conn,
            post_id,
            slots[index][0],
            &output.hash,
            output.width,
            output.height,
            None,
        )?;
        saved += 1;
    }
    if saved > 0 {
        rebuild(conn, post_id, &retained)?;
    }
    Ok(saved)
}

pub fn finish_compression(
    conn: &mut Connection,
    store: &BlobStore,
    job_id: i64,
    intent: &Intent<'_>,
    rendition: Rendition<'_>,
) -> Result<String> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    verify_running(&tx, job_id)?;
    let media = posts::media(&tx, intent.post_id)?;
    verify_gallery(&tx, intent.post_id, &media, intent.version)?;
    let index = media_position(&media, intent.first_id)?;
    let (output, old_bytes) = (rendition.bytes, media[index].bytes);
    if &*blake3::hash(output).to_hex() == media[index].blob_hash.as_str() {
        let message = "The gallery already has this compressed image".to_string();
        jobs::progress(&tx, job_id, 1, 1)?;
        jobs::set_state(&tx, job_id, "done", Some(&message))?;
        tx.commit()?;
        return Ok(message);
    }
    let sources = retain_sources(&tx, intent.post_id, &media)?;
    let first = source_position(&tx, intent.post_id, &sources, index)?;
    let output = register(&tx, store, rendition)?;
    save_compression(
        &tx,
        intent.post_id,
        first,
        &output.hash,
        output.width,
        output.height,
        None,
    )?;
    rebuild(&tx, intent.post_id, &sources)?;
    let message = format!(
        "Saved {}×{} JPEG · {:.1} → {:.1} KiB",
        output.width.unwrap_or_default(),
        output.height.unwrap_or_default(),
        old_bytes as f64 / 1024.0,
        output.bytes as f64 / 1024.0,
    );
    jobs::progress(&tx, job_id, 1, 1)?;
    jobs::set_state(&tx, job_id, "done", Some(&message))?;
    requeue_mirrors(&tx, intent.post_id);
    tx.commit()?;
    Ok(message)
}

/// Queue the replacement of one outgoing video with an MP4 derivative.
///
/// The job payload is `"{media_id}:{version}"`; the source video is retained
/// for undo, exactly like a still-image compression. Returns `None` when a
/// gallery edit is already pending or running for this post.
pub fn enqueue_video_compression(
    conn: &mut Connection,
    post_id: i64,
    media_id: i64,
    version: &str,
) -> Result<Option<i64>> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let media = posts::media(&tx, post_id)?;
    verify_gallery(&tx, post_id, &media, version)?;
    let index = media_position(&media, media_id)?;
    if !editable_video(&media[index]) {
        return Err(Error::invalid("Select a video to compress"));
    }
    ensure_not_sending(&tx, post_id, "compressing the video")?;
    if active_gallery_edit(&tx, post_id)? {
        return Ok(None);
    }
    let payload = format!("{media_id}:{version}");
    let job_id = jobs::create(&tx, KIND_COMPRESS_VIDEO, &payload, 1)?;
    jobs::attach_post(&tx, job_id, post_id)?;
    tx.commit()?;
    Ok(Some(job_id))
}

/// The retained source video for an outgoing position.
///
/// A second compression feeds the original video again, never the current
/// derivative, so quality does not degrade across repeated edits.
pub fn video_compression_input(
    conn: &Connection,
    post_id: i64,
    media_id: i64,
    version: &str,
) -> Result<NewMedia> {
    let media = posts::media(conn, post_id)?;
    verify_gallery(conn, post_id, &media, version)?;
    let index = media_position(&media, media_id)?;
    if !editable_video(&media[index]) {
        return Err(Error::invalid("Select a video to compress"));
    }
    let source = compression_sources(conn, post_id, &media)?
        .into_iter()
        .nth(index)
        .ok_or_else(|| Error::invalid("Invalid gallery layout"))?;
    if !(source.is_video && crate::blob::is_video_ext(&source.ext)) {
        return Err(Error::invalid(
            "The original video is no longer in the archive",
        ));
    }
    Ok(source)
}

/// A staged MP4 rendition of one outgoing video.
pub struct VideoRendition<'a> {
    /// The encoded MP4 on disk. It is ingested inside the completion
    /// transaction, so the blob and its gallery row commit together.
    pub path: &'a std::path::Path,
    /// Encoded display dimensions. Zero falls back to the source dimensions.
    pub width: u32,
    pub height: u32,
    /// A JPEG poster frame already recorded in the blob store. `None` keeps the
    /// source video's poster, which still represents the compressed video.
    pub poster_hash: Option<&'a str>,
}

/// Commit an encoded MP4 as the outgoing item at the intent's position.
///
/// The source video remains in [`media_merge_sources`], so [`undo_compression`]
/// restores it. The queue, gallery revision and job state are checked in the
/// same transaction as the replacement.
pub fn finish_video_compression(
    conn: &mut Connection,
    store: &BlobStore,
    job_id: i64,
    intent: &Intent<'_>,
    rendition: VideoRendition<'_>,
) -> Result<String> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    verify_running(&tx, job_id)?;
    let media = posts::media(&tx, intent.post_id)?;
    verify_gallery(&tx, intent.post_id, &media, intent.version)?;
    let index = media_position(&media, intent.first_id)?;
    if !editable_video(&media[index]) {
        return Err(Error::invalid("Select a video to compress"));
    }
    ensure_not_sending(&tx, intent.post_id, "compressing the video")?;
    let output = store.ingest_file(rendition.path, Some("mp4"))?;
    let message = if output.hash == media[index].blob_hash {
        "The gallery already has this compressed video".to_string()
    } else {
        let sources = retain_sources(&tx, intent.post_id, &media)?;
        let first = source_position(&tx, intent.post_id, &sources, index)?;
        let original = &sources[first];
        // A new poster only survives repeated rebuilds when it is stored with
        // the compression row; without one the source poster keeps working.
        let poster = rendition
            .poster_hash
            .filter(|hash| !hash.is_empty())
            .map(str::to_owned)
            .or_else(|| original.poster_hash.clone());
        let width = (rendition.width != 0)
            .then_some(rendition.width)
            .or(original.width);
        let height = (rendition.height != 0)
            .then_some(rendition.height)
            .or(original.height);
        store.record(&tx, &output)?;
        save_compression(
            &tx,
            intent.post_id,
            first,
            &output.hash,
            width,
            height,
            poster.as_deref(),
        )?;
        rebuild(&tx, intent.post_id, &sources)?;
        requeue_mirrors(&tx, intent.post_id);
        format!(
            "Saved {}×{} MP4 · {:.1} → {:.1} MiB",
            width.unwrap_or_default(),
            height.unwrap_or_default(),
            media[index].bytes as f64 / 1_048_576.0,
            output.bytes as f64 / 1_048_576.0,
        )
    };
    jobs::progress(&tx, job_id, 1, 1)?;
    jobs::set_state(&tx, job_id, "done", Some(&message))?;
    tx.commit()?;
    Ok(message)
}

pub fn undo_compression(
    conn: &mut Connection,
    post_id: i64,
    media_id: i64,
    version: &str,
) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let media = posts::media(&tx, post_id)?;
    verify_gallery(&tx, post_id, &media, version)?;
    let index = media_position(&media, media_id)?;
    let sources = sources(&tx, post_id)?;
    let missing = || Error::NotFound("This compression is no longer in the gallery".into());
    if sources.is_empty() {
        return Err(missing());
    }
    let first = source_position(&tx, post_id, &sources, index)? as i64;
    if delete_compressions(&tx, post_id, first, first)? == 0 {
        return Err(missing());
    }
    restore(&tx, post_id)?;
    requeue_mirrors(&tx, post_id);
    tx.commit()?;
    Ok(())
}

pub struct Rendition<'a> {
    pub bytes: &'a [u8],
    pub ext: &'a str,
    pub thumbnail: &'a [u8],
}

fn register(conn: &Connection, store: &BlobStore, rendition: Rendition<'_>) -> Result<Ingested> {
    let output = store.ingest_bytes(rendition.bytes, rendition.ext)?;
    store.record(conn, &output)?;
    store.write_thumb_bytes(&output.hash, rendition.thumbnail)?;
    Ok(output)
}

/// The active media already contains the final gallery. Rebase hidden keys
/// onto it before dropping the retained edit history.
pub(super) fn compact(conn: &Connection, post_id: i64) -> Result<()> {
    let media = posts::media(conn, post_id)?;
    let hidden = hidden_positions(conn, post_id, &media)?;
    let items: Vec<_> = media.iter().map(NewMedia::from).collect();
    let keys = source_keys(&items);
    if !preferred_order(conn, post_id)?.is_empty() {
        save_order(conn, post_id, &items, 0..items.len())?;
    }
    conn.execute(
        "DELETE FROM media_hidden_sources WHERE post_id = ?1",
        [post_id],
    )?;
    for position in hidden {
        let (hash, occurrence) = keys[position];
        conn.execute(
            "INSERT INTO media_hidden_sources (post_id, blob_hash, occurrence) VALUES (?1, ?2, ?3)",
            params![post_id, hash, occurrence],
        )?;
    }
    conn.execute(
        "DELETE FROM media_compressions WHERE post_id = ?1",
        [post_id],
    )?;
    conn.execute("DELETE FROM media_merges WHERE post_id = ?1", [post_id])?;
    conn.execute(
        "DELETE FROM media_merge_sources WHERE post_id = ?1",
        [post_id],
    )?;
    Ok(())
}

fn verify_running(conn: &Connection, job_id: i64) -> Result<()> {
    if jobs::get(conn, job_id)?.is_none_or(|job| job.state != "running") {
        return Err(Error::invalid(
            "The gallery edit was interrupted. Reload the post and try again.",
        ));
    }
    Ok(())
}

fn retain_sources(conn: &Connection, post_id: i64, media: &[MediaItem]) -> Result<Vec<NewMedia>> {
    let mut retained = sources(conn, post_id)?;
    if retained.is_empty() {
        retained = media.iter().map(NewMedia::from).collect();
        save_sources(conn, post_id, &retained)?;
    }
    Ok(retained)
}

fn selected_positions(media: &[MediaItem], selected: &[i64]) -> Result<Vec<usize>> {
    let positions: Vec<_> = media
        .iter()
        .enumerate()
        .filter_map(|(position, item)| selected.contains(&item.id).then_some(position))
        .collect();
    if positions.len() != selected.len() || positions.len() < 2 {
        return Err(Error::invalid(
            "Select at least two images from the current gallery",
        ));
    }
    if !positions
        .iter()
        .all(|&index| crate::media::merge::supports(&media[index]))
    {
        return Err(Error::invalid("Select still JPEG, PNG or WebP images"));
    }
    Ok(positions)
}

fn merge_positions(
    conn: &Connection,
    post_id: i64,
    media: &[MediaItem],
    ids: &[i64],
) -> Result<Vec<usize>> {
    let positions = selected_positions(media, ids)?;
    let hidden = hidden_positions(conn, post_id, media)?;
    if positions
        .iter()
        .any(|index| hidden.binary_search(index).is_ok())
    {
        return Err(Error::invalid("Restore hidden images before merging them"));
    }
    Ok(positions)
}

pub fn latest_job(conn: &Connection, post_id: i64) -> Result<Option<jobs::Job>> {
    let last_of_kind = |kind| -> Result<Option<i64>> {
        conn.query_row(kind, [post_id], |row| row.get(0)).optional()
    };
    let merge = last_of_kind(
        "SELECT id FROM jobs WHERE post_id = ?1 AND kind = 'merge_media' ORDER BY id DESC LIMIT 1",
    )?;
    let compression = last_of_kind(
        "SELECT id FROM jobs WHERE post_id = ?1 AND kind = 'compress_media' ORDER BY id DESC LIMIT 1",
    )?;
    let video = last_of_kind(
        "SELECT id FROM jobs WHERE post_id = ?1 AND kind = 'compress_video' ORDER BY id DESC LIMIT 1",
    )?;
    merge
        .max(compression)
        .max(video)
        .map(|id| jobs::get(conn, id))
        .transpose()
        .map(Option::flatten)
}

/// Whether a merge or compression (including video) is pending or running.
pub fn active_gallery_edit(conn: &Connection, post_id: i64) -> Result<bool> {
    Ok(latest_job(conn, post_id)?.is_some_and(|job| job.is_active()))
}

pub fn enqueue(
    conn: &mut Connection,
    post_id: i64,
    selected: &[i64],
    version: &str,
    compression: Option<Compression>,
) -> Result<Option<i64>> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let media = posts::media(&tx, post_id)?;
    verify_gallery(&tx, post_id, &media, version)?;
    let indices = merge_positions(&tx, post_id, &media, selected)?;
    if latest_job(&tx, post_id)?.is_some_and(|job| job.is_active()) {
        return Ok(None);
    }
    let ids = indices
        .iter()
        .map(|&index| media[index].id.to_string())
        .collect::<Vec<_>>()
        .join(",");
    let mut payload = format!("{ids}:{version}");
    if let Some(settings) = compression {
        payload.push_str(&format!(
            ":{}:{}",
            settings.quality(),
            settings.fits_telegram(),
        ));
    }
    let job_id = jobs::create(&tx, "merge_media", &payload, indices.len() as i64)?;
    jobs::attach_post(&tx, job_id, post_id)?;
    tx.commit()?;
    Ok(Some(job_id))
}

pub struct Intent<'a> {
    pub post_id: i64,
    pub first_id: i64,
    pub last_id: i64,
    pub version: &'a str,
    pub selected: Option<&'a [i64]>,
}

fn intent_positions(
    conn: &Connection,
    media: &[MediaItem],
    intent: &Intent<'_>,
) -> Result<Vec<usize>> {
    if let Some(ids) = intent.selected {
        return merge_positions(conn, intent.post_id, media, ids);
    }
    // Previously queued jobs stored both endpoints of a contiguous selection.
    let first = media_position(media, intent.first_id)?;
    let last = media_position(media, intent.last_id)?;
    if first >= last {
        return Err(Error::invalid(
            "Select at least two images from the current gallery",
        ));
    }
    let ids: Vec<_> = media[first..=last].iter().map(|item| item.id).collect();
    merge_positions(conn, intent.post_id, media, &ids)
}

pub fn panels(conn: &Connection, intent: &Intent<'_>) -> Result<Vec<MediaItem>> {
    let media = posts::media(conn, intent.post_id)?;
    verify_gallery(conn, intent.post_id, &media, intent.version)?;
    Ok(intent_positions(conn, &media, intent)?
        .into_iter()
        .map(|index| media[index].clone())
        .collect())
}

pub fn finish(
    conn: &mut Connection,
    store: &BlobStore,
    job_id: i64,
    intent: &Intent<'_>,
    rendition: Rendition<'_>,
) -> Result<String> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    verify_running(&tx, job_id)?;
    let post_id = intent.post_id;
    let media = posts::media(&tx, post_id)?;
    verify_gallery(&tx, intent.post_id, &media, intent.version)?;
    let positions = intent_positions(&tx, &media, intent)?;
    let sources = retain_sources(&tx, post_id, &media)?;
    let slots = layout(&tx, post_id, &sources, &merges(&tx, post_id)?)?;
    if slots.len() != media.len() {
        return Err(Error::other("invalid gallery merge layout"));
    }
    let mut members: Vec<_> = positions
        .iter()
        .flat_map(|&index| slots[index].iter().copied())
        .collect();
    members.sort_unstable();
    let output = register(&tx, store, rendition)?;
    for &index in &positions {
        let first = slots[index][0] as i64;
        delete_compressions(&tx, post_id, first, first)?;
        tx.execute(
            "DELETE FROM media_merges WHERE post_id = ?1 AND first_ordinal = ?2",
            params![post_id, first],
        )?;
    }
    save_merge(
        &tx,
        post_id,
        None,
        &members,
        &output.hash,
        output.width,
        output.height,
    )?;
    rebuild(&tx, post_id, &sources)?;
    let message = format!("Merged {} images", positions.len());
    jobs::set_state(&tx, job_id, "done", Some(&message))?;
    requeue_mirrors(&tx, post_id);
    tx.commit()?;
    Ok(message)
}

fn save_merge(
    conn: &Connection,
    post_id: i64,
    id: Option<i64>,
    members: &[usize],
    hash: &str,
    width: Option<u32>,
    height: Option<u32>,
) -> Result<()> {
    let merge_id: i64 = match id {
        // An explicit id is an import path; the id is already known.
        Some(id) => {
            conn.execute(
                "INSERT INTO media_merges (id, post_id, first_ordinal, last_ordinal, blob_hash, width, height)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![id, post_id, members[0] as i64, members[members.len() - 1] as i64, hash, width, height],
            )?;
            id
        }
        None => conn.insert_returning_id(
            "INSERT INTO media_merges (post_id, first_ordinal, last_ordinal, blob_hash, width, height)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6) RETURNING id",
            params![post_id, members[0] as i64, members[members.len() - 1] as i64, hash, width, height],
        )?,
    };
    let mut insert =
        conn.prepare("INSERT INTO media_merge_members (merge_id, source_ordinal) VALUES (?1, ?2)")?;
    for &member in members {
        insert.execute(params![merge_id, member as i64])?;
    }
    Ok(())
}

fn save_compression(
    conn: &Connection,
    post_id: i64,
    first: usize,
    hash: &str,
    width: Option<u32>,
    height: Option<u32>,
    poster_hash: Option<&str>,
) -> Result<()> {
    conn.execute(
        "INSERT INTO media_compressions
             (post_id, first_ordinal, blob_hash, width, height, poster_hash)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT (post_id, first_ordinal) DO UPDATE SET
            blob_hash = excluded.blob_hash, width = excluded.width,
            height = excluded.height, poster_hash = excluded.poster_hash",
        params![post_id, first as i64, hash, width, height, poster_hash],
    )?;
    Ok(())
}

/// `FROM blobs …` for the orphan scan. `excluded` carries the posts whose media
/// is about to be merged away, as `AND <col> NOT IN (…)` fragments (empty when
/// nothing is excluded). Independent snapshots always keep their only copy.
fn orphan_blobs(excluded: &[&str]) -> String {
    let [
        merge_source_hash,
        merge_source_poster,
        merge_hash,
        compression_hash,
        compression_poster,
    ] = excluded
    else {
        unreachable!("orphan scan takes five exclusion fragments");
    };
    format!(
        "FROM blobs b
         WHERE NOT EXISTS (SELECT 1 FROM media m WHERE m.blob_hash = b.hash)
           AND NOT EXISTS (SELECT 1 FROM media m WHERE m.poster_hash = b.hash)
           AND NOT EXISTS (SELECT 1 FROM media_merge_sources s
                            WHERE s.blob_hash = b.hash{merge_source_hash})
           AND NOT EXISTS (SELECT 1 FROM media_merge_sources s
                            WHERE s.poster_hash = b.hash{merge_source_poster})
           AND NOT EXISTS (SELECT 1 FROM media_merges m
                            WHERE m.blob_hash = b.hash{merge_hash})
           AND NOT EXISTS (SELECT 1 FROM media_compressions c
                            WHERE c.blob_hash = b.hash{compression_hash})
           AND NOT EXISTS (SELECT 1 FROM media_compressions c
                            WHERE c.poster_hash = b.hash{compression_poster})
           AND NOT EXISTS (SELECT 1 FROM source_media s WHERE s.blob_hash = b.hash)
           AND NOT EXISTS (SELECT 1 FROM source_media s WHERE s.poster_hash = b.hash)"
    )
}

pub(crate) fn projected_orphan_blobs(
    conn: &Connection,
    compacted: &[i64],
) -> Result<Vec<(String, String)>> {
    let exclusions = [
        crate::db::sql::and_not_in("s.post_id", 1, compacted.len()),
        crate::db::sql::and_not_in("s.post_id", 1, compacted.len()),
        crate::db::sql::and_not_in("m.post_id", 1, compacted.len()),
        crate::db::sql::and_not_in("c.post_id", 1, compacted.len()),
        crate::db::sql::and_not_in("c.post_id", 1, compacted.len()),
    ];
    let sql = format!(
        "SELECT b.hash, b.ext {} ORDER BY b.hash",
        orphan_blobs(&exclusions.iter().map(String::as_str).collect::<Vec<_>>())
    );
    let mut statement = conn.prepare(&sql)?;
    let values: Vec<crate::db::sql::Value> = compacted
        .iter()
        .map(|id| crate::db::sql::Value::Integer(*id))
        .collect();
    statement
        .query_map(values, |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_>>()
}

pub fn orphan_blob_totals(conn: &Connection) -> Result<(i64, i64)> {
    let sql = format!(
        "SELECT COUNT(*), COALESCE(SUM(b.bytes), 0) {}",
        orphan_blobs(&["", "", "", "", ""])
    );
    conn.query_row(&sql, [], |row| Ok((row.get(0)?, row.get(1)?)))
}

pub(crate) fn known_blob_hashes(conn: &Connection) -> Result<HashSet<String>> {
    let mut stmt = conn.prepare("SELECT hash FROM blobs")?;
    stmt.query_map([], |row| row.get(0))?.collect::<Result<_>>()
}

pub(crate) fn forget_blob(conn: &Connection, hash: &str) -> Result<()> {
    // A mirror_files row is the only pointer to a remote-only copy. Keep the
    // catalogue entry (and therefore the pointer) until `storage remote rm`
    // explicitly removes that proof, even when no local content references the
    // blob any more.
    conn.execute(
        "DELETE FROM blobs WHERE hash = ?1
         AND NOT EXISTS (SELECT 1 FROM mirror_files WHERE blob_hash = blobs.hash)",
        [hash],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Db;
    use crate::source::NormalizedPost;

    struct Fixture {
        dir: tempfile::TempDir,
        db: Db,
        store: BlobStore,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path().join("t.sqlite3")).unwrap();
        let store = BlobStore::new(dir.path().join("blobs"), dir.path().join("thumbs")).unwrap();
        Fixture { dir, db, store }
    }

    fn still(hash: &str) -> NewMedia {
        NewMedia {
            blob_hash: hash.into(),
            ext: "png".into(),
            mime: Some("image/png".into()),
            width: Some(8),
            height: Some(8),
            bytes: 10,
            is_video: false,
            poster_hash: None,
            sensitive: false,
            meta_json: None,
        }
    }

    fn video(hash: &str, poster: Option<&str>, sensitive: bool) -> NewMedia {
        NewMedia {
            blob_hash: hash.into(),
            ext: "mp4".into(),
            mime: Some("video/mp4".into()),
            width: Some(1920),
            height: Some(1080),
            bytes: 2_000_000,
            is_video: true,
            poster_hash: poster.map(Into::into),
            sensitive,
            meta_json: Some(r#"{"source":"pawchive"}"#.into()),
        }
    }

    struct VideoEdit<'a> {
        job: i64,
        post_id: i64,
        media_id: i64,
        version: &'a str,
        path: &'a std::path::Path,
        width: u32,
        height: u32,
        poster_hash: Option<&'a str>,
    }

    impl Fixture {
        fn post(&self, media: &[NewMedia]) -> i64 {
            self.db
                .with(|conn| {
                    let source_id = media
                        .first()
                        .map(|item| item.blob_hash.clone())
                        .unwrap_or_default();
                    let post = NormalizedPost::new("pixiv", source_id);
                    let (id, created) = posts::upsert(conn, &post, media)?;
                    assert!(created);
                    Ok(id)
                })
                .unwrap()
        }

        fn media(&self, post_id: i64) -> Vec<MediaItem> {
            self.db.with(|conn| posts::media(conn, post_id)).unwrap()
        }

        fn version(&self, post_id: i64) -> String {
            self.db
                .with(|conn| current_revision(conn, post_id))
                .unwrap()
        }

        fn blob(&self, hash: &str, ext: &str, bytes: i64) {
            self.db
                .with(|conn| {
                    conn.execute(
                        "INSERT INTO blobs (hash, ext, bytes, created_at) VALUES (?1, ?2, ?3, ?4)",
                        params![hash, ext, bytes, crate::db::fmt_ts(chrono::Utc::now())],
                    )?;
                    Ok(())
                })
                .unwrap();
        }

        fn running_job(&self, post_id: i64, media_id: i64, version: &str) -> i64 {
            let job = self
                .db
                .with(|conn| enqueue_video_compression(conn, post_id, media_id, version))
                .unwrap()
                .expect("job queued");
            self.db
                .with(|conn| jobs::set_state(conn, job, "running", None))
                .unwrap();
            job
        }

        fn finish(&self, edit: VideoEdit<'_>) -> String {
            self.db
                .with(|conn| {
                    finish_video_compression(
                        conn,
                        &self.store,
                        edit.job,
                        &Intent {
                            post_id: edit.post_id,
                            first_id: edit.media_id,
                            last_id: edit.media_id,
                            version: edit.version,
                            selected: None,
                        },
                        VideoRendition {
                            path: edit.path,
                            width: edit.width,
                            height: edit.height,
                            poster_hash: edit.poster_hash,
                        },
                    )
                })
                .unwrap()
        }
    }

    #[test]
    fn source_snapshot_media_is_never_an_orphan() {
        let f = fixture();
        f.blob("source-file", "png", 10);
        f.blob("source-poster", "jpg", 4);
        let post_id = f.post(&[still("saved-file")]);
        f.db.with(|conn| {
            conn.execute(
                "INSERT INTO source_posts
                     (source, source_id, rating, imported_at, updated_at, owns_media)
                 VALUES ('pixiv', '99', 'sfw', '2026-01-01T00:00:00Z',
                         '2026-01-01T00:00:00Z', 1)",
                [],
            )?;
            let source_id = conn.last_insert_rowid()?;
            conn.execute(
                "INSERT INTO source_media
                     (source_post_id, ordinal, blob_hash, is_video, poster_hash, sensitive)
                 VALUES (?1, 0, 'source-file', 0, 'source-poster', 0)",
                [source_id],
            )?;
            conn.execute(
                "INSERT INTO media_merge_sources
                     (post_id, ordinal, blob_hash, is_video, poster_hash, sensitive)
                 VALUES (?1, 0, 'source-file', 0, 'source-poster', 0)",
                [post_id],
            )?;
            // Compaction drops the saved post's undo rows, but the independent
            // snapshot still keeps both hashes live.
            assert!(projected_orphan_blobs(conn, &[post_id])?.is_empty());
            posts::delete(conn, post_id)?;
            assert_eq!(orphan_blob_totals(conn)?, (1, 10));
            assert_eq!(
                projected_orphan_blobs(conn, &[])?,
                [("saved-file".to_owned(), "png".to_owned())]
            );
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn video_compression_replaces_the_outgoing_item_and_keeps_the_source() {
        let f = fixture();
        let post_id = f.post(&[
            video("source-video", Some("source-poster"), true),
            still("still"),
        ]);
        let original = f.media(post_id);
        let version = f.version(post_id);
        let job = f.running_job(post_id, original[0].id, &version);

        // A send cannot snapshot the gallery while the edit is in flight.
        let error =
            f.db.with(|conn| publish_snapshot(conn, post_id))
                .unwrap_err();
        assert!(
            error.to_string().contains("gallery edit to finish"),
            "{error}"
        );

        // a second request for the same post is refused while the edit is active
        assert!(
            f.db.with(|conn| enqueue_video_compression(conn, post_id, original[0].id, &version))
                .unwrap()
                .is_none()
        );

        let path = f.dir.path().join("encoded.mp4");
        std::fs::write(&path, b"encoded video bytes").unwrap();
        let message = f.finish(VideoEdit {
            job,
            post_id,
            media_id: original[0].id,
            version: &version,
            path: &path,
            width: 1280,
            height: 720,
            poster_hash: None,
        });
        assert!(message.contains("MP4"), "got {message}");
        assert_eq!(
            message,
            format!(
                "Saved 1280×720 MP4 · {:.1} → {:.1} MiB",
                2_000_000.0 / 1_048_576.0,
                b"encoded video bytes".len() as f64 / 1_048_576.0,
            )
        );

        let outgoing = f.media(post_id);
        let expected = blake3::hash(b"encoded video bytes").to_hex().to_string();
        assert_eq!(outgoing[0].blob_hash, expected);
        assert_eq!(outgoing[0].ext, "mp4");
        assert_eq!(outgoing[0].mime.as_deref(), Some("video/mp4"));
        assert!(outgoing[0].is_video);
        assert_eq!(outgoing[0].width, Some(1280));
        assert_eq!(outgoing[0].height, Some(720));
        assert_eq!(outgoing[0].poster_hash.as_deref(), Some("source-poster"));
        assert!(outgoing[0].sensitive);
        assert_eq!(
            outgoing[0].meta_json.as_deref(),
            Some(r#"{"source":"pawchive"}"#)
        );
        // the second artwork item is untouched
        assert_eq!(outgoing[1].blob_hash, "still");

        // A second compression reads the retained original, not the derivative.
        let version = f.version(post_id);
        let again =
            f.db.with(|conn| video_compression_input(conn, post_id, outgoing[0].id, &version))
                .unwrap();
        assert_eq!(again.blob_hash, "source-video");
        assert_eq!(again.ext, "mp4");
        assert_eq!(again.poster_hash.as_deref(), Some("source-poster"));

        // the original video is retained for undo with its metadata intact
        let sources = f.db.with(|conn| sources(conn, post_id)).unwrap();
        assert_eq!(sources.len(), 2);
        assert_eq!(sources[0].blob_hash, "source-video");
        assert_eq!(sources[0].bytes, 2_000_000);
        assert_eq!(sources[0].poster_hash.as_deref(), Some("source-poster"));

        let stored = f.db.with(|conn| compressions(conn, post_id)).unwrap();
        assert_eq!(stored[&0].ext, "mp4");
        assert!(stored[&0].is_video);
        assert_eq!(stored[&0].poster_hash.as_deref(), Some("source-poster"));

        let job = f.db.with(|conn| jobs::get(conn, job)).unwrap().unwrap();
        assert_eq!(job.state, "done");
        assert_eq!(job.progress, 1);
        assert_eq!(job.total, 1);
        assert!(f.db.with(|conn| publish_snapshot(conn, post_id)).is_ok());
    }

    #[test]
    fn a_supplied_poster_survives_a_reimport_rebuild() {
        let f = fixture();
        let post_id = f.post(&[
            video("source-video", Some("source-poster"), false),
            still("still"),
        ]);
        let original = f.media(post_id);
        let version = f.version(post_id);
        let job = f.running_job(post_id, original[0].id, &version);
        f.blob("encoded-poster", "jpg", 128);

        let path = f.dir.path().join("encoded.mp4");
        std::fs::write(&path, b"another encoded video").unwrap();
        f.finish(VideoEdit {
            job,
            post_id,
            media_id: original[0].id,
            version: &version,
            path: &path,
            width: 640,
            height: 360,
            poster_hash: Some("encoded-poster"),
        });
        assert_eq!(
            f.media(post_id)[0].poster_hash.as_deref(),
            Some("encoded-poster")
        );

        // Re-importing the same source hashes with refreshed metadata rebuilds
        // the gallery; the derivative and its poster stay in place.
        let mut imported = vec![
            video("source-video", Some("source-poster"), false),
            still("still"),
        ];
        imported[0].width = Some(1080);
        imported[0].height = Some(608);
        f.db.with(|conn| refresh(conn, post_id, &imported)).unwrap();

        let outgoing = f.media(post_id);
        assert!(outgoing[0].is_video);
        assert_eq!(outgoing[0].width, Some(640));
        assert_eq!(outgoing[0].height, Some(360));
        assert_eq!(outgoing[0].poster_hash.as_deref(), Some("encoded-poster"));
        let sources = f.db.with(|conn| sources(conn, post_id)).unwrap();
        assert_eq!(sources[0].blob_hash, "source-video");
        assert_eq!(sources[0].width, Some(1080));
    }

    #[test]
    fn undo_restores_the_original_video_and_its_poster() {
        let f = fixture();
        let post_id = f.post(&[
            video("source-video", Some("source-poster"), true),
            still("still"),
        ]);
        let original = f.media(post_id);
        let version = f.version(post_id);
        let job = f.running_job(post_id, original[0].id, &version);
        let path = f.dir.path().join("encoded.mp4");
        std::fs::write(&path, b"encoded video for undo").unwrap();
        f.finish(VideoEdit {
            job,
            post_id,
            media_id: original[0].id,
            version: &version,
            path: &path,
            width: 1024,
            height: 576,
            poster_hash: None,
        });

        let derivative = f.media(post_id);
        let derivative_id = derivative[0].id;
        let version = f.version(post_id);
        f.db.with(|conn| undo_compression(conn, post_id, derivative_id, &version))
            .unwrap();

        let restored = f.media(post_id);
        assert_eq!(restored[0].blob_hash, "source-video");
        assert_eq!(restored[0].ext, "mp4");
        assert_eq!(restored[0].mime.as_deref(), Some("video/mp4"));
        assert!(restored[0].is_video);
        assert_eq!(restored[0].width, Some(1920));
        assert_eq!(restored[0].height, Some(1080));
        assert_eq!(restored[0].poster_hash.as_deref(), Some("source-poster"));
        assert!(restored[0].sensitive);
        assert_eq!(restored[1].blob_hash, "still");
        assert!(
            f.db.with(|conn| compressions(conn, post_id))
                .unwrap()
                .is_empty()
        );
        assert!(f.db.with(|conn| sources(conn, post_id)).unwrap().is_empty());
    }

    #[test]
    fn video_compression_rejects_stills_stale_versions_and_live_sends() {
        let f = fixture();
        let still_post = f.post(&[still("still")]);
        let still_media = f.media(still_post);
        let version = f.version(still_post);
        let error = f
            .db
            .with(|conn| enqueue_video_compression(conn, still_post, still_media[0].id, &version))
            .unwrap_err();
        assert!(error.to_string().contains("Select a video"), "{error}");

        let post_id = f.post(&[video("source-video", None, false)]);
        let media = f.media(post_id);
        let stale = "0".repeat(64);
        let error =
            f.db.with(|conn| enqueue_video_compression(conn, post_id, media[0].id, &stale))
                .unwrap_err();
        assert!(error.to_string().contains("gallery changed"), "{error}");

        f.db.with(|conn| {
            conn.execute(
                "INSERT INTO channels (title, tg_id, created_at) VALUES ('c', '-1', ?1)",
                [crate::db::fmt_ts(chrono::Utc::now())],
            )?;
            conn.execute(
                "INSERT INTO queue (post_id, channel_id, state, added_at)
                 VALUES (?1, last_insert_rowid(), 'sending', ?2)",
                params![post_id, crate::db::fmt_ts(chrono::Utc::now())],
            )?;
            Ok(())
        })
        .unwrap();
        let version = f.version(post_id);
        let error =
            f.db.with(|conn| enqueue_video_compression(conn, post_id, media[0].id, &version))
                .unwrap_err();
        assert!(
            error.to_string().contains("current send to finish"),
            "{error}"
        );
    }
}
