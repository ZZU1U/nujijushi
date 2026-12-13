//! ZIP provenance from the retained source gallery, not the rendered tiles.

use std::collections::{HashMap, HashSet};

use super::{
    Connection, MediaItem, NewMedia, Result, gallery_sources, hidden_source_keys, layout, merges,
    source_keys,
};

#[derive(serde::Deserialize)]
struct Entry {
    archive: String,
    archive_index: Option<usize>,
    entry: String,
}

pub(super) struct Group {
    pub id: usize,
    name: String,
    pub members: Vec<usize>,
}

pub(super) fn groups(sources: &[NewMedia]) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    let mut by_archive = HashMap::new();
    for (ordinal, source) in sources.iter().enumerate() {
        let Some(entry) = source
            .meta_json
            .as_deref()
            .and_then(|meta| serde_json::from_str::<Entry>(meta).ok())
            .filter(|meta| !meta.archive.trim().is_empty() && !meta.entry.trim().is_empty())
        else {
            continue;
        };
        // New imports disambiguate same-named ZIPs. Legacy imports only have
        // the ZIP filename, so use it as the group identity when no index exists.
        let index = *by_archive
            .entry((entry.archive_index, entry.archive.clone()))
            .or_insert_with(|| {
                groups.push(Group {
                    id: ordinal + 1,
                    name: entry.archive,
                    members: Vec::new(),
                });
                groups.len() - 1
            });
        groups[index].members.push(ordinal);
    }
    groups
}

#[derive(serde::Serialize)]
pub(crate) struct GalleryArchive {
    id: usize,
    name: String,
    count: usize,
    hidden_count: usize,
}

pub(crate) fn gallery_archives(
    conn: &Connection,
    post_id: i64,
    media: &[MediaItem],
) -> Result<(Vec<GalleryArchive>, Vec<Vec<usize>>)> {
    let original = gallery_sources(conn, post_id, media)?;
    let groups = groups(&original);
    if groups.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    let hidden = hidden_source_keys(conn, post_id)?;
    let hidden: HashSet<_> = hidden
        .iter()
        .map(|(hash, occurrence)| (hash.as_str(), *occurrence))
        .collect();
    let keys = source_keys(&original);
    let mut by_source = vec![None; original.len()];
    let archives = groups
        .into_iter()
        .map(|group| {
            let mut hidden_count = 0;
            for &member in &group.members {
                by_source[member] = Some(group.id);
                if hidden.contains(&keys[member]) {
                    hidden_count += 1;
                }
            }
            GalleryArchive {
                id: group.id,
                name: group.name,
                count: group.members.len(),
                hidden_count,
            }
        })
        .collect();
    let membership = layout(conn, post_id, &original, &merges(conn, post_id)?)?
        .into_iter()
        .map(|members| {
            let mut ids: Vec<_> = members
                .into_iter()
                .filter_map(|index| by_source[index])
                .collect();
            ids.sort_unstable();
            ids.dedup();
            ids
        })
        .collect();
    Ok((archives, membership))
}
