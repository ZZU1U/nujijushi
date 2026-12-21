//! Profile edits belong to the account that started the group. Imports only
//! refresh the underlying accounts; old URLs into any member still resolve.

use super::{Connection, Error, Result, locked_mutation, params};
use crate::model::Author;
use crate::source::{safe_author_url, watch::inferred_profile};

pub(crate) struct Profile {
    pub artist_id: i64,
    pub name: Option<String>,
    pub description: String,
    pub main_account_id: Option<i64>,
    pub main_watch_id: Option<i64>,
}

pub(crate) fn load(conn: &Connection, account_id: i64) -> Result<Profile> {
    conn.query_row(
        "SELECT i.artist_id, ap.name, COALESCE(ap.description, ''), ap.main_account_id, ap.main_watch_id
         FROM artist_identities i LEFT JOIN artist_profiles ap ON ap.author_id = i.artist_id
         WHERE i.author_id = ?1",
        [account_id],
        |row| {
            Ok(Profile {
                artist_id: row.get(0)?,
                name: row.get(1)?,
                description: row.get(2)?,
                main_account_id: row.get(3)?,
                main_watch_id: row.get(4)?,
            })
        },
    )
}

pub(crate) fn account_url(account: &Author) -> Option<String> {
    safe_author_url(account.url.as_deref()).or_else(|| {
        inferred_profile(
            &account.source,
            &account.source_id,
            account.handle.as_deref(),
        )
    })
}

pub(crate) enum MainSource {
    Default,
    Account(i64),
    Watch(i64),
}

pub(crate) fn save(
    conn: &Connection,
    account_id: i64,
    name: &str,
    description: &str,
    main: MainSource,
) -> Result<i64> {
    let name = name.trim();
    let description = description.trim();
    if name.chars().count() > super::MAX_MANUAL_NAME || name.contains(char::is_control) {
        return Err(Error::invalid(
            "Use a single-line name of at most 100 characters",
        ));
    }
    if description.chars().count() > 2000 || description.contains('\0') {
        return Err(Error::invalid(
            "Use a description of at most 2000 characters",
        ));
    }
    locked_mutation(conn, |conn| {
        let account = super::get(conn, account_id)?;
        let members = super::accounts(conn, &account)?;
        let owner = load(conn, account_id)?.artist_id;
        let invalid =
            || Error::invalid("Choose a linked account or watched source for this artist");
        let (account, watch) = match main {
            MainSource::Default => (None, None),
            MainSource::Account(id) => {
                if !members
                    .iter()
                    .any(|a| a.id == id && account_url(a).is_some())
                {
                    return Err(invalid());
                }
                (Some(id), None)
            }
            MainSource::Watch(id) => {
                let watch = crate::db::watches::get(conn, id).map_err(|err| match err {
                    Error::NotFound(_) => invalid(),
                    other => other,
                })?;
                if !members.iter().any(|a| Some(a.id) == watch.author_id)
                    || safe_author_url(Some(&watch.url)).is_none()
                {
                    return Err(invalid());
                }
                (None, Some(id))
            }
        };
        conn.execute(
            "INSERT INTO artist_profiles (author_id, name, description, main_account_id, main_watch_id)
             VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT (author_id) DO UPDATE SET
                name = excluded.name, description = excluded.description,
                main_account_id = excluded.main_account_id, main_watch_id = excluded.main_watch_id",
            params![owner, (!name.is_empty()).then_some(name), description, account, watch],
        )?;
        super::sources::sync_description(
            conn,
            owner,
            super::sources::ORIGIN_PROFILE,
            Some(description),
        )?;
        Ok(owner)
    })
}
