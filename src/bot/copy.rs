//! Editable user-facing bot copy: welcome, own submissions, receipts and errors.
//!
//! Keep this module plain. It holds message text and tiny builders, not routing
//! or database logic. Values from Telegram, the archive or the configuration are
//! escaped here, so callers can pass them raw.

use crate::bot::reply;
use crate::db::reputation::Suggestion;
use crate::jobs::ImportReceipt;
use crate::model::PostState;

// ------------------------------------------------------------------- welcome

/// Guest `/start`: a short introduction, where the in-app browser lives, and
/// the two shortcuts worth knowing.
///
/// Admins keep their previous start text in `handlers`; this is only for guests.
pub fn guest_start(can_import: bool) -> String {
    let mut text = String::from("<b>nujijushi</b>\nA shared artwork archive.");
    if can_import {
        text.push_str(
            "\nSend a link or forward a post to submit it. Admins review new submissions.",
        );
    }
    text.push_str(
        "\nOpen the app from Telegram's ☰ menu to browse the channels and see your submissions.",
    );
    text.push_str("\nUse /mine to check your submissions · /help lists commands.");
    text
}

// ----------------------------------------------------------- own submissions

/// `/mine` when the caller has imported nothing yet.
pub fn mine_empty() -> String {
    "<b>your submissions</b>\nNo submissions yet.".to_string()
}

/// The curation state as a guest reads it, never the raw database value.
pub fn submission_status(state: PostState) -> &'static str {
    match state {
        PostState::New => "Waiting for admin review",
        PostState::Approved => "Approved",
        PostState::Rejected => "Not approved",
        PostState::Archived => "Archived",
    }
}

/// One `/mine` row. Deliberately carries no link: guests may see their own
/// submissions, not the archive or any delivery destination.
pub fn mine_line(
    id: i64,
    state: PostState,
    title: Option<&str>,
    author: Option<&str>,
    media: i64,
) -> String {
    let label = title
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .or_else(|| author.map(str::trim).filter(|author| !author.is_empty()))
        .unwrap_or("untitled");
    format!(
        "<code>#{id}</code> · {} · {} · {}",
        submission_status(state),
        reply::esc(label),
        items(media)
    )
}

pub fn mine_listing(lines: &[String], total: i64) -> String {
    let mut text = format!("<b>your submissions</b> · {total} total");
    for line in lines {
        text.push('\n');
        text.push_str(line);
    }
    if total > lines.len() as i64 {
        text.push_str(&format!("\n\nShowing the newest {}.", lines.len()));
    }
    text
}

fn items(count: i64) -> String {
    match count {
        1 => "1 item".to_string(),
        other => format!("{other} items"),
    }
}

// ------------------------------------------------------------------ receipts

/// Initial receipt for a batch of pasted links or `/import`.
pub fn links_received(admin: bool, links: &[String], notes: &[String]) -> String {
    let list = reply::esc(&links.join("\n"));
    let count = links.len();
    let mut text = if admin {
        format!(
            "Importing {count} link(s).\nI will message you as each one finishes.\n<pre>{list}</pre>"
        )
    } else {
        format!(
            "Thanks — I've received {count} link(s) and will check them one by one.\n<pre>{list}</pre>\n/mine shows your submissions."
        )
    };
    for note in notes {
        text.push_str("\n\n");
        text.push_str(note);
    }
    text
}

/// Completion message for the submitter. Admins keep the previous wording; a
/// guest is told what really happened to the submission.
pub fn import_finished(
    admin: bool,
    receipt: ImportReceipt,
    summary: &str,
    target: Option<&str>,
) -> String {
    if admin {
        let target = target.unwrap_or_default();
        return format!(
            "✅ <b>imported</b>\n{}\n<code>{}</code>",
            reply::esc(summary),
            reply::esc(target)
        );
    }
    // Guest texts never echo `summary`: a suggestion summary can carry a
    // delivery link, including a private one. The data enum says enough.
    let mut text = match receipt {
        ImportReceipt::Submitted => {
            "✅ <b>submitted</b>\nWaiting for an admin review. /mine shows the status.".to_string()
        }
        ImportReceipt::Added => {
            "✅ <b>added</b>\nYour link is in the archive. /mine shows your submissions."
                .to_string()
        }
        ImportReceipt::ArchivedSource => {
            "✅ <b>archived</b>\nThe source and its media were archived without creating or updating a saved post."
                .to_string()
        }
        ImportReceipt::Updated => {
            "No new post was added — the existing archive entry was updated. \
             /mine shows your submissions."
                .to_string()
        }
        ImportReceipt::AwaitingReview => {
            "No new post was added — this artwork is already waiting for an admin review."
                .to_string()
        }
        ImportReceipt::AlreadyKnown => {
            "No new post was added — this post is already in the archive.".to_string()
        }
    };
    if let Some(target) = target.filter(|target| !target.is_empty()) {
        text.push_str(&format!("\n<code>{}</code>", reply::esc(target)));
    }
    text
}

/// Neutral duplicate answer for a forwarded post or a link matched before an
/// import. It deliberately omits the suggestion's delivery URL: that can be a
/// private `t.me/c/...` link the guest must not be shown.
pub fn already_known(status: &Suggestion) -> String {
    let detail = match status {
        Suggestion::Pending => "It is already waiting for an admin review.",
        Suggestion::AlreadyArchived | Suggestion::Rediscovered => "It is already in the archive.",
        Suggestion::Published(_) => "It has already been published.",
        Suggestion::Unconfirmed => "It is already in the archive; its delivery is unconfirmed.",
    };
    format!("No new post was added. {detail}")
}

/// Failure message for the submitter, with the reason and a next step.
pub fn import_failed(admin: bool, target: &str, reason: &str) -> String {
    if admin {
        return format!(
            "⚠️ <b>import failed</b>\n{}\n<code>{}</code>",
            reply::esc(reason),
            reply::esc(target)
        );
    }
    format!(
        "⚠️ <b>not imported</b>\n{}\n<code>{}</code>\nNothing was added. Try again later; if it keeps failing, ask an admin.",
        reply::esc(reason),
        reply::esc(target)
    )
}

/// The daily import cap, with what to do about it.
pub fn daily_import_limit(used: u32, limit: u32) -> String {
    format!(
        "Daily import limit reached ({used}/{limit}).\nTry again tomorrow, or ask an admin if you need a higher limit."
    )
}

// -------------------------------------------------------------------- errors

pub fn not_allowed(user_id: i64) -> String {
    format!(
        "This bot is private.\nYour id is <code>{user_id}</code> — ask an admin to add it, or send /whoami."
    )
}

pub fn publish_denied_guest(user_id: i64, config_path: &str) -> String {
    format!(
        "Publishing from Telegram is for admins.\n\
         Your id is <code>{user_id}</code> — an admin adds it to <code>[access] admins</code> \
         and sets <code>allow_publish = true</code>.\n\
         Config file: <code>{}</code>",
        reply::esc(config_path)
    )
}

pub fn publish_denied_admin(config_path: &str) -> String {
    format!(
        "Publishing is switched off: set <code>[access] allow_publish = true</code> \
         in <code>{}</code> and restart.",
        reply::esc(config_path)
    )
}

pub fn permission_denied(permission: &str) -> String {
    format!("You are not allowed to use <code>{permission}</code> here.")
}

pub fn admin_only() -> String {
    "That command is for the bot admin.".to_string()
}

pub fn guest_only() -> String {
    "That command is for guests.".to_string()
}

pub fn unknown_command(name: &str) -> String {
    format!(
        "Unknown command <code>/{}</code>. Try /help.",
        reply::esc(name)
    )
}

// ------------------------------------------------------------- admin notices

/// A guest submitted links. The admins get the handle, the id and what to look
/// at; failures to deliver are the caller's concern.
pub fn admin_submission_notice(
    who: &str,
    user_id: i64,
    targets: &[String],
    create_saved_post: bool,
) -> String {
    let list = targets
        .iter()
        .map(|target| format!("• <code>{}</code>", reply::esc(target)))
        .collect::<Vec<_>>()
        .join("\n");
    let purpose = if create_saved_post {
        "review"
    } else {
        "archiving"
    };
    format!(
        "📥 <b>{}</b> (<code>{user_id}</code>) submitted {} link(s) for {purpose}:\n{list}",
        reply::esc(who),
        targets.len()
    )
}

// ---------------------------------------------------------------- reputation

/// A committed reputation change, optionally with the delivered message link.
pub fn reputation_change(reason: &str, amount: &str, balance: &str, url: Option<&str>) -> String {
    let mut text = format!(
        "{}\nReputation {amount} · balance {balance}",
        reply::esc(reason)
    );
    if let Some(url) = url {
        text.push_str(&format!("\n{}", reply::esc(url)));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guest_start_points_at_the_app_without_a_link() {
        let welcome = guest_start(true);
        assert!(welcome.contains("A shared artwork archive"));
        assert!(welcome.contains("Telegram's ☰ menu"));
        assert!(welcome.contains("browse the channels"));
        assert!(welcome.contains("submit it"));
        assert!(welcome.contains("/mine"));
        assert!(welcome.contains("/help"));
        assert!(!welcome.contains("href"));
        assert!(!welcome.contains("http"));
        assert!(!welcome.contains("Browse channel"));

        let read_only = guest_start(false);
        assert!(!read_only.contains("Send a link"));
        assert!(read_only.contains("Telegram's ☰ menu"));
    }

    #[test]
    fn statuses_are_written_for_guests() {
        assert_eq!(
            submission_status(PostState::New),
            "Waiting for admin review"
        );
        assert_eq!(submission_status(PostState::Approved), "Approved");
        assert_eq!(submission_status(PostState::Rejected), "Not approved");
    }

    #[test]
    fn mine_lines_carry_no_links_and_fall_back_to_the_author() {
        let line = mine_line(12, PostState::New, None, Some("Test <Artist>"), 2);
        assert!(line.contains("Waiting for admin review"));
        assert!(line.contains("Test &lt;Artist&gt;"));
        assert!(line.contains("2 items"));
        assert!(!line.contains("t.me"));
        assert!(!line.contains("http"));
        let untitled = mine_line(13, PostState::Approved, Some("  "), None, 1);
        assert!(untitled.contains("untitled"));
    }

    #[test]
    fn receipts_never_claim_review_for_a_duplicate() {
        let added = import_finished(
            false,
            ImportReceipt::Added,
            "new post · 1 file",
            Some("https://example.com/1"),
        );
        assert!(added.contains("added"));
        assert!(added.contains("/mine"));
        assert!(!added.contains("review"));
        assert!(!added.contains("new post ·"));

        let known = import_finished(
            false,
            ImportReceipt::AlreadyKnown,
            "Already published: https://t.me/c/456/2",
            None,
        );
        assert!(known.contains("No new post was added"));
        assert!(known.contains("already in the archive"));
        assert!(!known.contains("Waiting for an admin review"));
        assert!(
            !known.contains("t.me") && !known.contains("http"),
            "a guest receipt must not echo a delivery link: {known}"
        );

        let pending = import_finished(
            false,
            ImportReceipt::AwaitingReview,
            "Suggestion awaiting admin review.",
            None,
        );
        assert!(pending.contains("already waiting"));
        assert!(!pending.contains("<b>submitted</b>"));
    }

    #[test]
    fn duplicate_answers_do_not_echo_private_delivery_links() {
        for status in [
            Suggestion::Pending,
            Suggestion::AlreadyArchived,
            Suggestion::Rediscovered,
            Suggestion::Published(Some("https://t.me/c/456/2".into())),
            Suggestion::Published(None),
            Suggestion::Unconfirmed,
        ] {
            let text = already_known(&status);
            assert!(text.contains("No new post was added"), "{text}");
            assert!(!text.contains("t.me"), "{text}");
            assert!(!text.contains("http"), "{text}");
        }
        assert!(
            already_known(&Suggestion::Published(Some("https://t.me/c/456/2".into())))
                .contains("already been published")
        );
    }

    #[test]
    fn failure_says_nothing_was_added() {
        let failed = import_failed(false, "https://example.com/1", "cannot read that post");
        assert!(failed.contains("not imported"));
        assert!(failed.contains("cannot read that post"));
        assert!(failed.contains("Nothing was added"));
        assert!(!failed.contains("review"));
    }

    #[test]
    fn archive_only_receipts_do_not_point_to_saved_submissions() {
        let text = import_finished(false, ImportReceipt::ArchivedSource, "", None);
        assert!(text.contains("without creating or updating a saved post"));
        assert!(!text.contains("/mine"));
        assert!(!text.contains("review"));
    }

    #[test]
    fn admin_wording_is_unchanged() {
        let text = import_finished(
            true,
            ImportReceipt::Added,
            "new post · 1 file",
            Some("https://example.com/1"),
        );
        assert_eq!(
            text,
            "✅ <b>imported</b>\nnew post · 1 file\n<code>https://example.com/1</code>"
        );
        assert!(import_failed(true, "x", "boom").contains("import failed"));
    }

    #[test]
    fn admin_notice_names_the_submitter_and_the_links() {
        let text = admin_submission_notice(
            "@guest",
            99,
            &[
                "https://example.com/1".to_string(),
                "https://example.com/2".to_string(),
            ],
            true,
        );
        assert!(text.contains("@guest"));
        assert!(text.contains("99"));
        assert!(text.contains("2 link(s) for review"));
        assert!(text.contains("https://example.com/2"));
        let archive = admin_submission_notice("@guest", 99, &[], false);
        assert!(archive.contains("for archiving"));
        assert!(!archive.contains("review"));
    }
}
