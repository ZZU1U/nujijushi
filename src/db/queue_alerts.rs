//! Candidates and atomic delivery claims for queue notifications.

use crate::db::sql::{Connection, OptionalExtension};

use crate::error::Result;

const EMPTY: &str = "empty_alert_handled = 0 AND enabled = 1 AND paused = 0
    AND NOT EXISTS (SELECT 1 FROM queue q WHERE q.channel_id = channels.id
                    AND q.state IN ('queued', 'sending'))";
const UNCONFIRMED: &str = "state = 'unknown' AND unconfirmed_alert_handled = 0";

#[derive(Debug, Clone, Copy)]
pub enum Candidate {
    Empty(i64),
    Unconfirmed(i64),
}

#[derive(Debug)]
pub struct Alert {
    pub channel_alias: String,
    pub unconfirmed: Option<(i64, i64)>,
}

pub fn pending(conn: &Connection) -> Result<Vec<Candidate>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT 0, id FROM queue WHERE {UNCONFIRMED}
         UNION ALL SELECT 1, id FROM channels WHERE {EMPTY}
         ORDER BY 1, 2"
    ))?;
    let rows = stmt.query_map([], |row| {
        let id = row.get(1)?;
        Ok(if row.get::<_, i64>(0)? == 0 {
            Candidate::Unconfirmed(id)
        } else {
            Candidate::Empty(id)
        })
    })?;
    rows.collect::<std::result::Result<_, _>>()
}

// The SQLite schema keeps these flags current with triggers. Server backends
// have no triggers (MySQL cannot update the triggering table), so the queue
// mutators call these helpers instead. They are no-ops on SQLite to keep the
// trigger as the single writer there.

/// Re-arm the "queue is empty" alert for a channel that just received work.
pub(crate) fn rearm_empty_for_channel(conn: &Connection, channel_id: i64) -> Result<()> {
    if conn.dialect().is_sqlite() {
        return Ok(());
    }
    conn.execute(
        "UPDATE channels SET empty_alert_handled = 0
         WHERE id = ?1 AND empty_alert_handled = 1",
        [channel_id],
    )?;
    Ok(())
}

/// Same, resolved from a queue row that moved back to `queued`.
pub(crate) fn rearm_empty_for_item(conn: &Connection, queue_id: i64) -> Result<()> {
    if conn.dialect().is_sqlite() {
        return Ok(());
    }
    conn.execute(
        "UPDATE channels SET empty_alert_handled = 0
         WHERE empty_alert_handled = 1
           AND id = (SELECT channel_id FROM queue WHERE id = ?1)",
        [queue_id],
    )?;
    Ok(())
}

/// Re-arm the "unconfirmed send" alert for a row that became `unknown`.
pub(crate) fn rearm_unconfirmed(conn: &Connection, queue_id: i64) -> Result<()> {
    if conn.dialect().is_sqlite() {
        return Ok(());
    }
    conn.execute(
        "UPDATE queue SET unconfirmed_alert_handled = 0
         WHERE id = ?1 AND unconfirmed_alert_handled = 1",
        [queue_id],
    )?;
    Ok(())
}

/// Recheck eligibility while recording the claim. Another process may have
/// handled the alert, or an operator may have resolved it since discovery.
pub fn claim(conn: &Connection, candidate: Candidate) -> Result<Option<Alert>> {
    // Read, then claim with the same predicate (MySQL has no UPDATE … RETURNING
    // and PostgreSQL cannot return a joined column). A lost race returns `None`
    // and the winner delivers; the announcement is never duplicated.
    match candidate {
        Candidate::Empty(id) => {
            let alias: Option<String> = conn
                .query_row(
                    &format!("SELECT alias FROM channels WHERE id = ?1 AND {EMPTY}"),
                    [id],
                    |row| row.get(0),
                )
                .optional()?;
            let Some(channel_alias) = alias else {
                return Ok(None);
            };
            let claimed = conn.execute(
                &format!("UPDATE channels SET empty_alert_handled = 1 WHERE id = ?1 AND {EMPTY}"),
                [id],
            )?;
            Ok((claimed > 0).then_some(Alert {
                channel_alias,
                unconfirmed: None,
            }))
        }
        Candidate::Unconfirmed(id) => {
            let row: Option<(String, i64)> = conn
                .query_row(
                    &format!(
                        "SELECT (SELECT alias FROM channels WHERE channels.id = queue.channel_id), post_id
                         FROM queue WHERE id = ?1 AND {UNCONFIRMED}"
                    ),
                    [id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            let Some((channel_alias, post_id)) = row else {
                return Ok(None);
            };
            let claimed = conn.execute(
                &format!(
                    "UPDATE queue SET unconfirmed_alert_handled = 1 WHERE id = ?1 AND {UNCONFIRMED}"
                ),
                [id],
            )?;
            Ok((claimed > 0).then_some(Alert {
                channel_alias,
                unconfirmed: Some((id, post_id)),
            }))
        }
    }
}
