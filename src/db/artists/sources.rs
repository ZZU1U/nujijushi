//! Profile links found in artist descriptions wait as suggestions until an
//! operator explicitly activates them as watched feeds.

use std::collections::{BTreeMap, HashSet};

use super::super::sql::{Connection, OptionalExtension, in_list, params, params_from_iter};
use super::{Error, Result, accounts, get, locked_mutation};
use crate::source::links;
use crate::source::watch::Feed;

pub(crate) const ORIGIN_SOURCE: &str = "source";
pub(crate) const ORIGIN_PROFILE: &str = "profile";
const ACTIVE: &str = "suggested";
const DISMISSED: &str = "dismissed";

pub(crate) struct SourceSuggestion {
    pub id: i64,
    pub account_id: i64,
    pub url: String,
    pub source: String,
    pub origin: String,
}

pub(crate) struct SourceSuggestions {
    pub suggested: Vec<SourceSuggestion>,
    pub dismissed: Vec<SourceSuggestion>,
}

/// The latest public bio supplied by any account in the artist group.
pub(crate) fn source_description(conn: &Connection, artist_id: i64) -> Result<Option<String>> {
    get(conn, artist_id)?;
    let owner = super::profile::load(conn, artist_id)?.artist_id;
    let owner = get(conn, owner)?;
    let mut stmt = conn.prepare(
        "SELECT a.description FROM authors a
         WHERE a.id = ?1 OR a.id IN (
             SELECT member.author_id FROM artist_group_members anchor
             JOIN artist_group_members member ON member.group_id = anchor.group_id
             WHERE anchor.author_id = ?1
         )
         ORDER BY CASE WHEN a.id = ?1 THEN 0 ELSE 1 END, a.id",
    )?;
    let descriptions: Vec<Option<String>> = stmt
        .query_map([owner.id], |row| row.get(0))?
        .collect::<Result<Vec<_>>>()?;
    Ok(descriptions
        .into_iter()
        .flatten()
        .find(|text| !text.trim().is_empty()))
}

#[derive(Clone)]
struct Row {
    id: i64,
    account_id: i64,
    url: String,
    source: String,
    origin: String,
    state: String,
}

/// URLs that must not be suggested for this group: already watched feeds and
/// the profiles the artist's own linked accounts already represent.
fn excluded_urls(conn: &Connection, artist_id: i64) -> Result<HashSet<String>> {
    let owner = get(conn, artist_id)?;
    let mut excluded = HashSet::new();
    for account in accounts(conn, &owner)? {
        if let Some(feed) = Feed::for_author(&account) {
            excluded.insert(feed.url);
        }
    }
    let mut stmt = conn.prepare("SELECT url FROM watched_sources")?;
    for url in stmt.query_map([], |row| row.get::<_, String>(0))? {
        excluded.insert(url?);
    }
    Ok(excluded)
}

/// Keep one account's suggestions for one description origin in step with the
/// description. New links are inserted as inactive suggestions; dismissed
/// links stay dismissed while the link remains in the description.
pub(crate) fn sync_description(
    conn: &Connection,
    account_id: i64,
    origin: &str,
    description: Option<&str>,
) -> Result<()> {
    let profile = super::profile::load(conn, account_id)?;
    let excluded = excluded_urls(conn, profile.artist_id)?;
    let desired: Vec<(String, &'static str)> = description
        .map(links::in_description)
        .unwrap_or_default()
        .into_iter()
        .filter(|link| !excluded.contains(&link.url))
        .map(|link| (link.url, link.source))
        .collect();
    let desired_urls: HashSet<&str> = desired.iter().map(|(url, _)| url.as_str()).collect();
    let existing: Vec<(i64, String)> = {
        let mut stmt = conn.prepare(
            "SELECT id, url FROM artist_source_suggestions
             WHERE account_id = ?1 AND origin = ?2",
        )?;
        stmt.query_map(params![account_id, origin], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?
        .collect::<Result<Vec<_>>>()?
    };
    for (id, url) in existing {
        if !desired_urls.contains(url.as_str()) {
            conn.execute("DELETE FROM artist_source_suggestions WHERE id = ?1", [id])?;
        }
    }
    let now = super::super::fmt_ts(chrono::Utc::now());
    for (url, source) in desired {
        conn.execute(
            "INSERT OR IGNORE INTO artist_source_suggestions
                (account_id, url, source, origin, state, created_at)
             VALUES (?1, ?2, ?3, ?4, 'suggested', ?5)",
            params![account_id, url, source, origin, now],
        )?;
    }
    Ok(())
}

pub(crate) fn for_artist(conn: &Connection, artist_id: i64) -> Result<SourceSuggestions> {
    get(conn, artist_id)?;
    let profile = super::profile::load(conn, artist_id)?;
    let owner = get(conn, profile.artist_id)?;
    let excluded = excluded_urls(conn, profile.artist_id)?;
    let mut stmt = conn.prepare(
        "SELECT s.id, s.account_id, s.url, s.source, s.origin, s.state
         FROM artist_source_suggestions s
         JOIN artist_identities i ON i.author_id = s.account_id
         WHERE i.artist_id = ?1 ORDER BY s.id",
    )?;
    let rows: Vec<Row> = stmt
        .query_map([owner.id], |row| {
            Ok(Row {
                id: row.get(0)?,
                account_id: row.get(1)?,
                url: row.get(2)?,
                source: row.get(3)?,
                origin: row.get(4)?,
                state: row.get(5)?,
            })
        })?
        .collect::<Result<Vec<_>>>()?
        .into_iter()
        .filter(|row| !excluded.contains(&row.url))
        .collect();
    let mut by_url: BTreeMap<String, Vec<Row>> = BTreeMap::new();
    for row in rows {
        by_url.entry(row.url.clone()).or_default().push(row);
    }
    let mut result = SourceSuggestions {
        suggested: Vec::new(),
        dismissed: Vec::new(),
    };
    for rows in by_url.into_values() {
        let dismissed = rows.iter().any(|row| row.state == DISMISSED);
        // Stable ordering by URL key above is not desired; suggestions use
        // discovery order (their first row id).
        let Some(row) = rows.into_iter().next() else {
            continue;
        };
        let item = SourceSuggestion {
            id: row.id,
            account_id: row.account_id,
            url: row.url,
            source: row.source,
            origin: row.origin,
        };
        if dismissed {
            result.dismissed.push(item);
        } else {
            result.suggested.push(item);
        }
    }
    result.suggested.sort_by_key(|row| row.id);
    result.dismissed.sort_by_key(|row| row.id);
    Ok(result)
}

fn in_group(
    conn: &Connection,
    artist_id: i64,
    suggestion_id: i64,
) -> Result<(super::profile::Profile, Vec<i64>, Row)> {
    get(conn, artist_id)?;
    let profile = super::profile::load(conn, artist_id)?;
    let owner = get(conn, profile.artist_id)?;
    let ids: Vec<i64> = accounts(conn, &owner)?
        .into_iter()
        .map(|account| account.id)
        .collect();
    let row = conn
        .query_row(
            "SELECT s.id, s.account_id, s.url, s.source, s.origin, s.state
             FROM artist_source_suggestions s WHERE s.id = ?1",
            [suggestion_id],
            |row| {
                Ok(Row {
                    id: row.get(0)?,
                    account_id: row.get(1)?,
                    url: row.get(2)?,
                    source: row.get(3)?,
                    origin: row.get(4)?,
                    state: row.get(5)?,
                })
            },
        )
        .optional()?
        .filter(|row| ids.contains(&row.account_id))
        .ok_or_else(|| Error::NotFound("source suggestion not found".into()))?;
    Ok((profile, ids, row))
}

/// Turn a suggestion into an enabled watched feed for the artist's
/// representative account. The suggestion rows for the same URL disappear.
pub(crate) fn activate(
    conn: &mut Connection,
    artist_id: i64,
    suggestion_id: i64,
) -> Result<String> {
    locked_mutation(conn, |conn| {
        let (profile, ids, row) = in_group(conn, artist_id, suggestion_id)?;
        if row.state != ACTIVE {
            return Err(Error::invalid(
                "Restore this source suggestion before activating it",
            ));
        }
        let feed = Feed::parse(&row.url)?;
        if feed.url != row.url || feed.source() != row.source {
            return Err(Error::other("Stored source suggestion is invalid"));
        }
        let exists: Option<i64> = conn
            .query_row(
                "SELECT id FROM watched_sources WHERE url = ?1",
                [&feed.url],
                |row| row.get(0),
            )
            .optional()?;
        if exists.is_some() {
            return Err(Error::invalid("This feed is already watched"));
        }
        let name: String = feed.url.chars().take(100).collect();
        if !super::super::watches::create_with_author(
            conn,
            &name,
            &feed.url,
            10,
            Some(profile.artist_id),
        )? {
            return Err(Error::invalid("This feed is already watched"));
        }
        let list = in_list(2, ids.len());
        let mut values = vec![crate::db::sql::Value::Text(feed.url.clone())];
        values.extend(ids.into_iter().map(crate::db::sql::Value::Integer));
        conn.execute(
            &format!(
                "DELETE FROM artist_source_suggestions
                 WHERE url = ?1 AND account_id IN {list}"
            ),
            params_from_iter(values),
        )?;
        Ok("Source activated".into())
    })
}

/// Hide every suggestion for the chosen URL across the group, or restore it.
pub(crate) fn set_dismissed(
    conn: &mut Connection,
    artist_id: i64,
    suggestion_id: i64,
    dismissed: bool,
) -> Result<String> {
    locked_mutation(conn, |conn| {
        let (_, ids, row) = in_group(conn, artist_id, suggestion_id)?;
        let state = if dismissed { DISMISSED } else { ACTIVE };
        let list = in_list(3, ids.len());
        let mut values = vec![
            crate::db::sql::Value::Text(state.to_owned()),
            crate::db::sql::Value::Text(row.url.clone()),
        ];
        values.extend(ids.into_iter().map(crate::db::sql::Value::Integer));
        conn.execute(
            &format!(
                "UPDATE artist_source_suggestions SET state = ?1
                 WHERE url = ?2 AND account_id IN {list}"
            ),
            params_from_iter(values),
        )?;
        Ok(if dismissed {
            "Source dismissed".into()
        } else {
            "Source suggestion restored".into()
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::posts;
    use crate::source::{NormalizedPost, PostAuthor};

    fn add_artist_post(
        conn: &mut Connection,
        post_id: &str,
        account_id: &str,
        name: &str,
        bio: Option<&str>,
    ) -> Result<i64> {
        let mut post = NormalizedPost::new("pixiv", post_id);
        post.author = Some(PostAuthor {
            source_id: account_id.into(),
            name: Some(name.into()),
            handle: None,
            url: None,
        });
        post.author_description = bio.map(str::to_owned);
        let (id, _) = posts::upsert(conn, &post, &[])?;
        Ok(posts::get(conn, id)?.author.expect("artist").id)
    }

    #[test]
    fn source_bios_sync_inactive_suggestions_without_creating_watches_or_jobs() -> Result<()> {
        let db = crate::db::Db::open_in_memory()?;
        db.with(|conn| {
            let bio = "Drawings: https://www.pixiv.net/users/777 \
                       Support: https://other.fanbox.cc/ \
                       Already watched: https://x.com/already_here \
                       Me: https://www.pixiv.net/users/123 \
                       Shop: https://example.com/shop";
            let artist = add_artist_post(conn, "1", "123", "Paper Bird", Some(bio))?;
            let description: Option<String> = conn.query_row(
                "SELECT description FROM authors WHERE id = ?1",
                [artist],
                |row| row.get(0),
            )?;
            assert_eq!(description.as_deref(), Some(bio));
            crate::db::watches::create(conn, "Existing", "https://x.com/already_here/media", 10)?;
            let feeds = crate::db::watches::list(conn)?;
            assert_eq!(feeds.len(), 1);
            let jobs: i64 = conn.query_row("SELECT COUNT(*) FROM jobs", [], |row| row.get(0))?;
            assert_eq!(jobs, 0);

            // Re-sync now that the bio mentions the existing watch; it and the
            // artist's own profile stay out of the suggestions.
            sync_description(conn, artist, ORIGIN_SOURCE, Some(bio))?;
            let suggestions = for_artist(conn, artist)?;
            let urls: Vec<&str> = suggestions
                .suggested
                .iter()
                .map(|item| item.url.as_str())
                .collect();
            assert_eq!(
                urls,
                [
                    "https://www.pixiv.net/users/777/artworks",
                    "https://other.fanbox.cc/posts",
                ]
            );
            assert!(suggestions.dismissed.is_empty());
            assert_eq!(crate::db::watches::list(conn)?.len(), 1);
            assert_eq!(crate::db::jobs::list(conn, 10)?.len(), 0);

            let kept = suggestions.suggested[0].id;
            assert_eq!(set_dismissed(conn, artist, kept, true)?, "Source dismissed");
            // A later import of the same bio keeps the decision.
            sync_description(conn, artist, ORIGIN_SOURCE, Some(bio))?;
            let suggestions = for_artist(conn, artist)?;
            assert_eq!(suggestions.suggested.len(), 1);
            assert_eq!(suggestions.dismissed.len(), 1);
            assert_eq!(suggestions.dismissed[0].url, urls[0]);
            assert!(activate(conn, artist, kept).is_err());

            let activated = suggestions.suggested[0].id;
            assert_eq!(activate(conn, artist, activated)?, "Source activated");
            let watches = crate::db::watches::list(conn)?;
            assert_eq!(watches.len(), 2);
            let new_watch = watches
                .iter()
                .find(|watch| watch.url == "https://other.fanbox.cc/posts")
                .expect("activated watch");
            assert!(new_watch.enabled);
            assert_eq!(new_watch.author_id, Some(artist));
            assert_eq!(new_watch.last_job_id, None);
            assert_eq!(crate::db::jobs::list(conn, 10)?.len(), 0);
            // The dismissed link remains available to restore, the activated
            // link is no longer a suggestion.
            let suggestions = for_artist(conn, artist)?;
            assert!(suggestions.suggested.is_empty());
            assert_eq!(suggestions.dismissed.len(), 1);
            let restored = suggestions.dismissed[0].id;
            assert_eq!(
                set_dismissed(conn, artist, restored, false)?,
                "Source suggestion restored"
            );
            assert_eq!(for_artist(conn, artist)?.suggested.len(), 1);

            // Removing a link from the bio withdraws only that suggestion.
            sync_description(
                conn,
                artist,
                ORIGIN_SOURCE,
                Some("Now https://www.pixiv.net/users/777 only"),
            )?;
            let suggestions = for_artist(conn, artist)?;
            assert_eq!(
                suggestions
                    .suggested
                    .iter()
                    .map(|item| item.url.as_str())
                    .collect::<Vec<_>>(),
                ["https://www.pixiv.net/users/777/artworks"]
            );
            Ok(())
        })
    }

    #[test]
    fn curated_profile_descriptions_suggest_links_for_the_owner() -> Result<()> {
        let db = crate::db::Db::open_in_memory()?;
        db.with(|conn| {
            let artist = super::super::create_manual(conn, "Manual Artist")?;
            super::super::profile::save(
                conn,
                artist,
                "Manual Artist",
                "Pixiv: https://www.pixiv.net/users/4242\nFanbox: https://manual.fanbox.cc",
                super::super::profile::MainSource::Default,
            )?;
            let suggestions = for_artist(conn, artist)?;
            assert_eq!(suggestions.suggested.len(), 2);
            assert!(
                suggestions
                    .suggested
                    .iter()
                    .all(|item| item.origin == ORIGIN_PROFILE)
            );
            assert_eq!(crate::db::watches::list(conn)?.len(), 0);
            let id = suggestions.suggested[0].id;
            assert_eq!(activate(conn, artist, id)?, "Source activated");
            let watches = crate::db::watches::list(conn)?;
            assert_eq!(watches.len(), 1);
            assert!(watches[0].enabled);
            assert_eq!(watches[0].author_id, Some(artist));

            // Clearing the description removes active profile suggestions but
            // never removes the watched feed that was activated from one.
            super::super::profile::save(
                conn,
                artist,
                "Manual Artist",
                "",
                super::super::profile::MainSource::Default,
            )?;
            assert!(for_artist(conn, artist)?.suggested.is_empty());
            assert_eq!(crate::db::watches::list(conn)?.len(), 1);
            Ok(())
        })
    }

    #[test]
    fn suggestions_follow_merged_accounts_and_attach_to_the_group_owner() -> Result<()> {
        let db = crate::db::Db::open_in_memory()?;
        db.with(|conn| {
            let first = add_artist_post(
                conn,
                "a1",
                "111",
                "Shared Name",
                Some("https://www.pixiv.net/users/9001 https://shared.fanbox.cc"),
            )?;
            let second = add_artist_post(
                conn,
                "a2",
                "222",
                "Shared Name",
                Some("https://www.pixiv.net/users/9001"),
            )?;
            super::super::link_account(conn, first, second)?;
            let suggestions = for_artist(conn, second)?;
            assert_eq!(suggestions.suggested.len(), 2);
            let shared = suggestions
                .suggested
                .iter()
                .find(|item| item.url == "https://www.pixiv.net/users/9001/artworks")
                .expect("shared suggestion");
            assert_eq!(activate(conn, second, shared.id)?, "Source activated");
            let watches = crate::db::watches::list(conn)?;
            assert_eq!(watches.len(), 1);
            assert_eq!(
                watches[0].author_id,
                Some(first),
                "attached to the group owner"
            );
            assert_eq!(for_artist(conn, first)?.suggested.len(), 1);
            Ok(())
        })
    }
}
