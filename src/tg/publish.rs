//! The publish pipeline: policy -> caption -> message plan -> lease -> send -> record.
use crate::db::sql::TransactionBehavior;

use std::collections::HashSet;

use chrono::{Duration, Utc};
use rand::Rng;

use super::audit;
use super::policy::RetryPolicy;
use super::transport::{MediaKind, OutgoingMedia, SendOptions, TgError, Transport};
use crate::db::{queue as queue_db, tags as tag_db};
use crate::error::{Error, Result};
use crate::media::{MessageGroup, MessageShape, cover, plan_messages};
use crate::model::{Channel, Post, QueueItem, QueueState};
use crate::nsfw::{self, Decision};
use crate::queue::scheduler;
use crate::queue::selection::{ArtistMix, Candidate, Selection};
use crate::render::{CaptionContext, RenderedCaption, build_context_with_gallery};
use crate::state::AppState;

#[derive(Debug, Clone)]
pub struct PlannedMessage {
    pub shape: MessageShape,
    pub media: Vec<OutgoingMedia>,
}

#[derive(Debug)]
pub struct PublishPlan {
    pub channel: Channel,
    pub post: Post,
    pub queue_id: i64,
    pub decision: Decision,
    pub context: CaptionContext,
    pub caption: RenderedCaption,
    pub messages: Vec<PlannedMessage>,
}

impl PublishPlan {
    pub fn media_count(&self) -> usize {
        self.messages.iter().map(|m| m.media.len()).sum()
    }

    /// Human readable summary used by `push --dry-run` and the web UI.
    pub fn describe(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "channel  #{} {} ({})\n",
            self.channel.id, self.channel.title, self.channel.tg_id
        ));
        out.push_str(&format!(
            "post     #{} {} / {}\n",
            self.post.id, self.post.source, self.post.source_id
        ));
        out.push_str(&format!("queue    #{}\n", self.queue_id));
        out.push_str(&format!(
            "policy   {} (nsfw={}, spoiler={})\n",
            self.decision.reason,
            self.decision.nsfw,
            self.caption_needs_spoiler()
        ));
        out.push_str(&format!("messages {}\n", self.messages.len()));
        for (index, message) in self.messages.iter().enumerate() {
            let kind = match message.shape {
                MessageShape::Single => "single",
                MessageShape::Album => "album",
            };
            out.push_str(&format!(
                "  {}. {kind} ({} item(s))",
                index + 1,
                message.media.len()
            ));
            if message.media.iter().any(|m| m.caption.is_some()) {
                out.push_str(" + caption");
            }
            out.push('\n');
            for media in &message.media {
                let size = std::fs::metadata(&media.path).map(|m| m.len()).unwrap_or(0);
                out.push_str(&format!(
                    "     {} {:.1} KiB{}\n",
                    media.path.display(),
                    size as f64 / 1024.0,
                    match media.kind {
                        MediaKind::Photo => "",
                        MediaKind::Video => " (video)",
                    }
                ));
            }
        }
        out.push_str(&format!(
            "caption  {}{}\n----\n{}\n----",
            self.caption.length,
            if self.caption.truncated {
                " (truncated)"
            } else {
                ""
            },
            self.caption.text
        ));
        out
    }

    fn caption_needs_spoiler(&self) -> bool {
        self.decision.spoiler()
    }
}

/// Why the archive cannot upload a post's artwork as it stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaBlocker {
    Missing {
        index: usize,
    },
    TooLarge {
        index: usize,
        bytes: u64,
        limit: u64,
        is_video: bool,
    },
}

impl MediaBlocker {
    /// The actionable sentence shown in CLI output, queue errors and the web UI.
    pub fn message(&self, post_id: i64) -> String {
        match self {
            MediaBlocker::Missing { .. } => format!(
                "post #{post_id} media is not on this machine. \
                 Restore it first: nujijushi storage restore --post {post_id}"
            ),
            MediaBlocker::TooLarge {
                index,
                bytes,
                limit,
                is_video,
            } => {
                let remedy = if *is_video {
                    "Use Fit video to Telegram, hide the video, or configure a local Bot API server for large originals."
                } else {
                    "Use Fit to Telegram or hide the image."
                };
                format!(
                    "Post #{post_id} artwork {} is {bytes} bytes; the upload limit is {limit} bytes. {remedy}",
                    index + 1
                )
            }
        }
    }
}

/// Check every outgoing artwork against the local archive and the configured
/// upload limits, without touching Telegram.
///
/// This is the single media-preflight decision: `build_plan` turns a blocker
/// into the actionable error an explicit publish returns, while the scheduler
/// uses it to skip and note a queued row so the rest of the queue can publish.
fn media_blocker(state: &AppState, post: &Post) -> Option<MediaBlocker> {
    for (index, media) in post.media.iter().enumerate() {
        let path = state.blobs.path_for(&media.blob_hash, &media.ext);
        let bytes = match std::fs::metadata(&path) {
            Ok(metadata) if metadata.is_file() => metadata.len(),
            // An inaccessible file also cannot be uploaded. Treat it as
            // unavailable instead of blocking other queued posts or previews.
            _ => return Some(MediaBlocker::Missing { index }),
        };
        let limit = if media.is_video {
            state.cfg.telegram_upload_limit()
        } else {
            crate::media::compress::photo_limit(state.cfg.max_upload_bytes)
        };
        if bytes > limit {
            return Some(MediaBlocker::TooLarge {
                index,
                bytes,
                limit,
                is_video: media.is_video,
            });
        }
    }
    None
}

fn caption_context(
    state: &AppState,
    channel: &Channel,
    post: &Post,
    decision: &Decision,
) -> CaptionContext {
    build_context_with_gallery(
        channel,
        post,
        decision.nsfw,
        decision.spoiler(),
        state.cfg.caption_limit,
        state.artist_gallery_base(),
    )
}

fn artwork_groups(post: &Post) -> Vec<MessageGroup> {
    plan_messages(
        &post
            .media
            .iter()
            .map(|media| media.is_video)
            .collect::<Vec<_>>(),
    )
}

/// Rendering a preview needs a caption and group count, not upload paths or
/// another preflight. Files can become unavailable between projection and
/// rendering; actual publishing still validates all of them before the lease.
fn preview_caption(
    state: &AppState,
    channel: &Channel,
    post: &Post,
    decision: &Decision,
) -> Result<(RenderedCaption, usize)> {
    let caption = state
        .renderer
        .render(channel, &caption_context(state, channel, post, decision))?;
    Ok((caption, artwork_groups(post).len()))
}

/// Build everything needed to publish a post, without touching Telegram.
pub fn build_plan(
    state: &AppState,
    channel: &Channel,
    post: &Post,
    queue_id: i64,
    decision: Decision,
) -> Result<PublishPlan> {
    let context = caption_context(state, channel, post, &decision);
    let caption = state.renderer.render(channel, &context)?;
    let groups = artwork_groups(post);
    let spoiler = decision.spoiler();

    // a media retention pass may have reclaimed the local files of an old
    // sent post; publishing must fail here, before the lease, instead of
    // sending half an album and leaving an unknown send behind
    if let Some(blocker) = media_blocker(state, post) {
        return Err(Error::invalid(blocker.message(post.id)));
    }

    let messages = groups
        .iter()
        .map(|group| PlannedMessage {
            shape: group.shape,
            media: group
                .indices
                .iter()
                .filter_map(|index| post.media.get(*index))
                .enumerate()
                .map(|(position, media)| OutgoingMedia {
                    path: state.blobs.path_for(&media.blob_hash, &media.ext),
                    kind: if media.is_video {
                        MediaKind::Video
                    } else {
                        MediaKind::Photo
                    },
                    // Telegram renders a single captioned album item as the album
                    // caption; captions on several items break the layout.
                    caption: if group.caption && position == 0 && !caption.is_empty() {
                        Some(caption.text.clone())
                    } else {
                        None
                    },
                    spoiler,
                    thumb: media
                        .poster_hash
                        .as_ref()
                        .map(|hash| state.blobs.path_for(hash, "jpg")),
                })
                .collect(),
        })
        .filter(|message: &PlannedMessage| !message.media.is_empty())
        .collect();

    Ok(PublishPlan {
        channel: channel.clone(),
        post: post.clone(),
        queue_id,
        decision,
        context,
        caption,
        messages,
    })
}

#[derive(Debug, Default)]
pub struct SendOutcome {
    pub message_ids: Vec<i32>,
    pub chat_id: Option<i64>,
    pub chat_username: Option<String>,
    pub error: Option<TgError>,
}

/// Send every planned message. Stops at the first failure, keeping what went out.
pub async fn send_plan(
    plan: &PublishPlan,
    transport: &dyn Transport,
    policy: RetryPolicy,
) -> SendOutcome {
    let opts = SendOptions {
        silent: plan.channel.silent,
        protect: plan.channel.protect,
    };
    let chat = plan.channel.tg_id.clone();
    let mut outcome = SendOutcome::default();

    for message in &plan.messages {
        let media = message.media.clone();
        let batch = policy
            .run(|| transport.send_batch(&chat, media.clone(), opts))
            .await;
        match batch {
            Ok(sent) => {
                outcome.chat_id = outcome.chat_id.or(sent.chat_id);
                outcome.chat_username = outcome.chat_username.or(sent.chat_username);
                outcome.message_ids.extend(sent.message_ids);
            }
            Err(err) => {
                outcome.error = Some(err);
                return outcome;
            }
        }
    }
    outcome
}

#[derive(Debug)]
pub enum PublishOutcome {
    NotDue(String),
    EmptyQueue,
    AllSkipped(Vec<String>),
    Published {
        queue_id: i64,
        post_id: i64,
        message_ids: Vec<i32>,
    },
    DryRun(Box<PublishPlan>),
}

impl PublishOutcome {
    pub fn describe(&self) -> String {
        match self {
            PublishOutcome::NotDue(reason) => format!("not due: {reason}"),
            PublishOutcome::EmptyQueue => "queue is empty".to_string(),
            PublishOutcome::AllSkipped(reasons) => {
                format!(
                    "nothing publishable ({} skipped): {}",
                    reasons.len(),
                    reasons.join("; ")
                )
            }
            PublishOutcome::Published {
                queue_id,
                post_id,
                message_ids,
            } => format!(
                "published queue #{queue_id} (post #{post_id}), message ids {:?}",
                message_ids
            ),
            PublishOutcome::DryRun(plan) => format!("dry run\n{}", plan.describe()),
        }
    }
}
/// How many queued rows one policy pass looks at before asking for more.
const CANDIDATE_PAGE: i64 = 60;

fn channel_lock_name(channel_id: i64) -> String {
    format!("publish-channel-{channel_id}.lock")
}

/// Apply the channel's automatic cover ordering to an outgoing gallery unless
/// the post has a manual saved order. Pure: never writes gallery metadata.
pub fn apply_auto_cover(channel: &Channel, post: &mut Post, manual_order: bool) {
    if channel.auto_cover && !manual_order {
        post.media = cover::sort_media(&post.media);
    }
}

/// Prepare an outgoing post for a channel's caption and message planning,
/// applying automatic cover ordering when enabled and no manual order exists.
pub async fn auto_cover_post(state: &AppState, channel: &Channel, mut post: Post) -> Result<Post> {
    if !channel.auto_cover {
        return Ok(post);
    }
    let post_id = post.id;
    let manual_order = state
        .db
        .call(move |conn| crate::db::media_merges::has_gallery_order(conn, post_id))
        .await?;
    apply_auto_cover(channel, &mut post, manual_order);
    Ok(post)
}

/// Snapshot the outgoing gallery, or `None` while a gallery edit is pending.
///
/// `publish_snapshot` refuses an active merge/compression. The publisher treats
/// that as a normal "not now" instead of a flush-stopping error; re-reading the
/// typed job state after any failure also covers an edit that started while the
/// snapshot was being taken.
async fn outgoing_snapshot(
    state: &AppState,
    channel: &Channel,
    post_id: i64,
) -> Result<Option<(Post, String)>> {
    let snapshot = state
        .db
        .call(move |conn| crate::db::media_merges::publish_snapshot(conn, post_id))
        .await;
    match snapshot {
        Ok((post, revision)) => Ok(Some((
            auto_cover_post(state, channel, post).await?,
            revision,
        ))),
        Err(error) => {
            let editing = state
                .db
                .call(move |conn| crate::db::media_merges::active_gallery_edit(conn, post_id))
                .await?;
            if editing { Ok(None) } else { Err(error) }
        }
    }
}

async fn mixed_queue(state: &AppState, channel_id: i64) -> Result<(ArtistMix, Option<i64>)> {
    state
        .db
        .call(move |conn| {
            let items = queue_db::candidates_by_artist(conn, channel_id)?;
            Ok((
                ArtistMix::new(items),
                queue_db::last_sent_artist(conn, channel_id)?,
            ))
        })
        .await
}

/// Publish the next post for a channel (dry run still selects and renders).
pub async fn publish_channel(
    state: &AppState,
    channel: &Channel,
    dry_run: bool,
    force: bool,
) -> Result<PublishOutcome> {
    state.resolve_artist_gallery_base().await;
    let now = Utc::now();
    let sent_today = {
        let since = scheduler::local_day_start(channel, now);
        let channel_id = channel.id;
        state
            .db
            .call(move |conn| queue_db::sends_since(conn, channel_id, since))
            .await?
    };
    if !force && !scheduler::slot_allowed(channel, now, sent_today) {
        return Ok(PublishOutcome::NotDue(scheduler::slot_reason(
            channel, now, sent_today,
        )));
    }

    let _send_lock = if dry_run {
        None
    } else {
        let Some(lock) = state
            .try_staging_shared_lock(&channel_lock_name(channel.id))
            .await?
        else {
            return Ok(PublishOutcome::NotDue(
                "a queue flush is in progress".into(),
            ));
        };
        Some(lock)
    };

    let rules = state.db.call(|conn| tag_db::TagRules::load(conn)).await?;
    let shuffle = channel.shuffle_queue && !channel.balance_queue;
    let mut mixed = if shuffle {
        Some(mixed_queue(state, channel.id).await?)
    } else {
        None
    };
    let want = if mixed.is_some() {
        1
    } else if channel.balance_queue {
        200usize.max(channel.posts_per_slot.max(1) as usize)
    } else {
        channel.posts_per_slot.max(1) as usize
    };
    let mut candidates: Vec<(crate::model::QueueItem, Post, Decision, String)> = Vec::new();
    let mut skipped: Vec<String> = Vec::new();
    let mut saw_queued = false;
    let mut after = None;
    // The page query is repeated until the slot is full; without this, a small
    // queue would be added several times and bias the weighted selection.
    let mut seen: HashSet<i64> = HashSet::new();

    // Fill the slot across pages. Unready items remain queued, so a keyset
    // cursor must advance past them instead of repeatedly loading page one.
    while candidates.len() < want {
        let page = if let Some((mix, last)) = &mut mixed {
            std::iter::from_fn(|| mix.next(*last).map(|(item, _)| item))
                .take(CANDIDATE_PAGE as usize)
                .collect()
        } else {
            let channel_id = channel.id;
            state
                .db
                .call(move |conn| queue_db::queued_after(conn, channel_id, after, CANDIDATE_PAGE))
                .await?
        };
        if page.is_empty() {
            break;
        }
        after = page.last().map(|item| item.id);
        saw_queued = true;
        let mut progressed = false;
        for item in page {
            if !seen.insert(item.id) {
                continue;
            }
            let post_id = item.post_id;
            let (post, revision) = match outgoing_snapshot(state, channel, post_id).await {
                Ok(Some(snapshot)) => snapshot,
                Ok(None) => {
                    skipped.push(format!(
                        "queue #{}: a gallery edit is still in progress",
                        item.id
                    ));
                    progressed = true;
                    continue;
                }
                Err(err) => {
                    tracing::warn!(post = post_id, "cannot load queued post: {err}");
                    continue;
                }
            };

            let decision = if post.state == crate::model::PostState::Rejected {
                Decision {
                    verdict: nsfw::Verdict::Reject("post was rejected by the curator".into()),
                    nsfw: post.rating.is_nsfw(),
                    reason: "post was rejected by the curator".into(),
                }
            } else {
                nsfw::evaluate(&post, channel, &rules)
            };

            if let nsfw::Verdict::Reject(reason) = &decision.verdict {
                let queue_id = item.id;
                let reason_owned = reason.clone();
                state
                    .db
                    .call(move |conn| queue_db::skip_with_reason(conn, queue_id, &reason_owned))
                    .await?;
                skipped.push(format!("queue #{queue_id}: {reason}"));
                progressed = true;
                continue;
            }
            // Unpublishable media stays queued: fitting or restoring it must be
            // able to make the row eligible later. Note the reason and let the
            // rest of the page (and later pages) provide a publishable candidate.
            if let Some(blocker) = media_blocker(state, &post) {
                let queue_id = item.id;
                let note = blocker.message(post.id);
                if !dry_run {
                    let stored = note.clone();
                    state
                        .db
                        .call(move |conn| queue_db::note_unready(conn, queue_id, &stored))
                        .await?;
                }
                skipped.push(format!("queue #{queue_id}: {note}"));
                progressed = true;
                continue;
            }
            candidates.push((item, post, decision, revision));
            progressed = true;
            if candidates.len() >= want {
                break;
            }
        }
        if !progressed && mixed.is_none() {
            break;
        }
    }

    if !saw_queued {
        return Ok(PublishOutcome::EmptyQueue);
    }
    if candidates.is_empty() {
        return Ok(PublishOutcome::AllSkipped(skipped));
    }
    if mixed.is_some()
        && let Some((item, post, decision, revision)) = candidates.pop()
    {
        let plan = build_plan(state, channel, &post, item.id, decision)?;
        return execute_plan(state, plan, revision, dry_run).await;
    }

    let cooldown = channel.artist_cooldown.max(0) as usize;
    let (recent_authors, recent_tags) = {
        let channel_id = channel.id;
        state
            .db
            .call(move |conn| {
                let authors = queue_db::recent_authors(conn, channel_id, cooldown.max(1) as i64)?;
                let tags = queue_db::recent_tags(conn, channel_id, 3)?;
                Ok((authors, tags))
            })
            .await?
    };
    let selection = Selection {
        artist_cooldown: cooldown,
        balanced: channel.balance_queue,
        ..Selection::default()
    }
    .with_history(recent_authors, recent_tags);

    let snapshot: Vec<Candidate> = candidates
        .iter()
        .map(|(item, post, _, _)| Candidate {
            queue_id: item.id,
            post_id: item.post_id,
            author_id: post.author.as_ref().map(|a| a.id),
            tags: post.tags.clone(),
            priority: item.priority,
            pinned: item.pinned,
            added_at: item.added_at,
        })
        .collect();

    // keep the thread rng out of the await chain so the future stays Send
    let index = {
        let mut rng = rand::rng();
        selection.choose(&snapshot, &mut rng)
    };
    let Some(index) = index else {
        return Ok(PublishOutcome::EmptyQueue);
    };
    let (item, post, decision, revision) = candidates.swap_remove(index);

    let plan = build_plan(state, channel, &post, item.id, decision)?;
    execute_plan(state, plan, revision, dry_run).await
}

/// Publish one specific queue item, ignoring the channel's schedule.
///
/// Used by the web "publish now" button; the policy checks still apply and a
/// successful send advances `next_due_at` exactly like a scheduled slot.
pub async fn publish_item(
    state: &AppState,
    queue_id: i64,
    dry_run: bool,
) -> Result<PublishOutcome> {
    let item = state
        .db
        .call(move |conn| queue_db::get(conn, queue_id))
        .await?;
    if item.state != QueueState::Queued {
        return Ok(PublishOutcome::NotDue(format!(
            "queue #{queue_id} is {}, not queued",
            item.state
        )));
    }
    let channel = {
        let id = item.channel_id;
        state
            .db
            .call(move |conn| crate::db::channels::get(conn, id))
            .await?
    };
    let _send_lock = if dry_run {
        None
    } else {
        let Some(lock) = state
            .try_staging_shared_lock(&channel_lock_name(channel.id))
            .await?
        else {
            return Ok(PublishOutcome::NotDue(
                "a queue flush is in progress".into(),
            ));
        };
        Some(lock)
    };
    publish_queued_item(state, &channel, &item, dry_run).await
}

async fn publish_queued_item(
    state: &AppState,
    channel: &Channel,
    item: &QueueItem,
    dry_run: bool,
) -> Result<PublishOutcome> {
    state.resolve_artist_gallery_base().await;
    let queue_id = item.id;
    let Some((post, revision)) = outgoing_snapshot(state, channel, item.post_id).await? else {
        return Ok(PublishOutcome::AllSkipped(vec![format!(
            "queue #{queue_id}: a gallery edit is still in progress for post #{}",
            item.post_id
        )]));
    };
    let rules = state.db.call(|conn| tag_db::TagRules::load(conn)).await?;
    let decision = nsfw::evaluate(&post, channel, &rules);
    let rejection = if post.state == crate::model::PostState::Rejected {
        Some("post was rejected by the curator".to_string())
    } else if let nsfw::Verdict::Reject(reason) = &decision.verdict {
        Some(reason.clone())
    } else {
        None
    };
    if let Some(reason) = rejection {
        let note = format!("queue #{queue_id}: {reason}");
        state
            .db
            .call(move |conn| queue_db::skip_with_reason(conn, queue_id, &reason))
            .await?;
        return Ok(PublishOutcome::AllSkipped(vec![note]));
    }

    let plan = build_plan(state, channel, &post, queue_id, decision)?;
    execute_plan(state, plan, revision, dry_run).await
}

pub struct FlushReport {
    pub total: i64,
    published: i64,
    skipped: i64,
}

impl FlushReport {
    pub fn describe(&self) -> String {
        format!("{} published · {} skipped", self.published, self.skipped)
    }
}

/// Publish the queue as it stands at the start, in channel order, without slot checks.
pub async fn flush_channel(
    state: &AppState,
    channel_id: i64,
    job_id: Option<i64>,
) -> Result<FlushReport> {
    let Some(_lock) = state
        .try_staging_lock(&channel_lock_name(channel_id))
        .await?
    else {
        return Err(Error::other(
            "A publish is already in progress for this channel",
        ));
    };
    let channel = state
        .db
        .call(move |conn| crate::db::channels::get(conn, channel_id))
        .await?;
    if channel.balance_queue {
        return flush_balanced(state, &channel, job_id).await;
    }
    let (target, items, mut last) = state
        .db
        .call(move |conn| {
            let channel = crate::db::channels::get(conn, channel_id)?;
            let (items, last) = if channel.shuffle_queue {
                (
                    queue_db::candidates_by_artist(conn, channel_id)?,
                    queue_db::last_sent_artist(conn, channel_id)?,
                )
            } else {
                (
                    queue_db::candidates(conn, channel_id)?
                        .into_iter()
                        .map(|item| (item, None))
                        .collect(),
                    None,
                )
            };
            if let Some(id) = job_id {
                crate::db::jobs::progress(conn, id, 0, items.len() as i64)?;
            }
            Ok((channel.tg_id, items, last))
        })
        .await?;
    let mut report = FlushReport {
        total: items.len() as i64,
        published: 0,
        skipped: 0,
    };
    let mut items = ArtistMix::new(items);
    while let Some((queued, artist)) = items.next(last) {
        let id = queued.id;
        let result = flush_item(state, &target, queued).await;
        match result {
            Ok(true) => {
                report.published += 1;
                last = artist;
            }
            Ok(false) => report.skipped += 1,
            Err(error) => {
                return Err(Error::other(format!(
                    "Flush stopped at queue #{id} ({}): {error}",
                    report.describe()
                )));
            }
        }
        if let Some(job_id) = job_id {
            let done = report.published + report.skipped;
            let total = report.total;
            state
                .db
                .call(move |conn| crate::db::jobs::progress(conn, job_id, done, total))
                .await?;
        }
    }
    Ok(report)
}

/// Flush through the balanced selector, updating its sent history as posts
/// succeed. Skipped items never count as sent.
async fn flush_balanced(
    state: &AppState,
    channel: &Channel,
    job_id: Option<i64>,
) -> Result<FlushReport> {
    let channel_id = channel.id;
    let target = channel.tg_id.clone();
    let cooldown = channel.artist_cooldown.max(0) as usize;
    let (items, posts, recent_authors, recent_tags) = state
        .db
        .call(move |conn| {
            let items = queue_db::candidates(conn, channel_id)?;
            let post_ids: Vec<i64> = items.iter().map(|item| item.post_id).collect();
            let posts = crate::db::media_merges::outgoing_posts(conn, &post_ids)?;
            let authors = queue_db::recent_authors(conn, channel_id, cooldown.max(1) as i64)?;
            let tags = queue_db::recent_tags(conn, channel_id, 3)?;
            Ok((items, posts, authors, tags))
        })
        .await?;
    let total = items.len() as i64;
    let mut remaining: Vec<(QueueItem, Option<i64>, Vec<String>)> = items
        .into_iter()
        .map(|item| {
            let post = posts.get(&item.post_id);
            (
                item,
                post.and_then(|post| post.author.as_ref().map(|author| author.id)),
                post.map(|post| post.tags.clone()).unwrap_or_default(),
            )
        })
        .collect();
    if let Some(id) = job_id {
        state
            .db
            .call(move |conn| crate::db::jobs::progress(conn, id, 0, total))
            .await?;
    }
    let mut report = FlushReport {
        total,
        published: 0,
        skipped: 0,
    };
    let mut selection = Selection::default()
        .with_balanced(true)
        .with_history(recent_authors, recent_tags);
    while !remaining.is_empty() {
        let snapshot: Vec<Candidate> = remaining
            .iter()
            .map(|(item, author_id, tags)| Candidate {
                queue_id: item.id,
                post_id: item.post_id,
                author_id: *author_id,
                tags: tags.clone(),
                priority: item.priority,
                pinned: item.pinned,
                added_at: item.added_at,
            })
            .collect();
        let index = {
            let mut rng = rand::rng();
            selection.choose(&snapshot, &mut rng)
        };
        let Some(index) = index else {
            break;
        };
        let (queued, author_id, tags) = remaining.remove(index);
        let id = queued.id;
        let result = flush_item(state, &target, queued).await;
        match result {
            Ok(true) => {
                report.published += 1;
                if let Some(author) = author_id {
                    selection.recent_authors.insert(0, author);
                    selection.recent_authors.truncate(cooldown.max(1));
                }
                selection.recent_tags.extend(tags);
                let keep = selection.recent_tags.len().saturating_sub(12);
                selection.recent_tags.drain(0..keep);
            }
            Ok(false) => report.skipped += 1,
            Err(error) => {
                return Err(Error::other(format!(
                    "Flush stopped at queue #{id} ({}): {error}",
                    report.describe()
                )));
            }
        }
        if let Some(job_id) = job_id {
            let done = report.published + report.skipped;
            let total = report.total;
            state
                .db
                .call(move |conn| crate::db::jobs::progress(conn, job_id, done, total))
                .await?;
        }
    }
    Ok(report)
}

async fn flush_item(state: &AppState, target: &str, queued: QueueItem) -> Result<bool> {
    let id = queued.id;
    let channel_id = queued.channel_id;
    let (channel, item) = state
        .db
        .call(move |conn| {
            let channel = crate::db::channels::get(conn, channel_id)?;
            match queue_db::get(conn, id) {
                Ok(item) => Ok((channel, Some(item))),
                Err(Error::NotFound(_)) => Ok((channel, None)),
                Err(error) => Err(error),
            }
        })
        .await?;
    if channel.tg_id != target {
        return Err(Error::other("The Telegram destination changed"));
    }
    let Some(item) = item.filter(|item| {
        item.channel_id == channel_id
            && item.post_id == queued.post_id
            && item.added_at == queued.added_at
            && item.state == QueueState::Queued
    }) else {
        return Ok(false);
    };
    match publish_queued_item(state, &channel, &item, false).await? {
        PublishOutcome::Published { .. } => Ok(true),
        // A policy veto, an active gallery edit, or a lease/revision race is a
        // normal skip; only a real send failure stops the flush.
        PublishOutcome::AllSkipped(_) | PublishOutcome::NotDue(_) => Ok(false),
        outcome => Err(Error::other(outcome.describe())),
    }
}

/// Lease a queue item, send its planned messages and record the outcome.
async fn execute_plan(
    state: &AppState,
    plan: PublishPlan,
    revision: String,
    dry_run: bool,
) -> Result<PublishOutcome> {
    if dry_run {
        return Ok(PublishOutcome::DryRun(Box::new(plan)));
    }
    let _storage = state.storage_read().await?;
    let channel = &plan.channel;
    let queue_id = plan.queue_id;
    let post_id = plan.post.id;
    let transport = state.require_transport()?;
    let Some(_token) = crate::queue::lease::acquire_for_gallery(
        state,
        queue_id,
        channel.tg_id.clone(),
        post_id,
        revision,
    )
    .await?
    else {
        return Ok(PublishOutcome::NotDue(
            "the queue item, Telegram destination, or outgoing gallery changed".to_string(),
        ));
    };

    let outcome = send_plan(&plan, transport.as_ref(), RetryPolicy::default()).await;
    let channel_id = channel.id;
    let caption_text = plan.caption.text.clone();

    if outcome.error.is_none() {
        let ids = outcome.message_ids.clone();
        let joined = ids
            .iter()
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let sent_at = Utc::now();
        let jitter = rand::rng().random_range(0..=channel.jitter_secs.max(0));
        let due_channel = channel.clone();
        let published_ids = ids.clone();
        let target = channel.tg_id.clone();
        let chat_id = outcome.chat_id;
        let chat_username = outcome.chat_username;
        let username_for_db = chat_username.clone();
        state
            .db
            .call(move |conn| {
                let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
                queue_db::mark_sent_to(
                    &tx,
                    queue_id,
                    &joined,
                    sent_at,
                    Some(queue_db::DeliveryDestination {
                        target: &target,
                        chat_id,
                        username: username_for_db.as_deref(),
                    }),
                )?;
                let queued_after =
                    queue_db::count_state(&tx, channel_id, crate::model::QueueState::Queued)?;
                let next_due = scheduler::next_due(&due_channel, sent_at, jitter, queued_after);
                crate::db::channels::record_success(&tx, channel_id, sent_at, next_due)?;
                crate::db::reputation::record_publication(
                    &tx,
                    &plan.post,
                    &target,
                    chat_id,
                    username_for_db.as_deref(),
                    &published_ids,
                )?;
                // The daily-cap counter and delivery links read `sends`, so the
                // audit row commits with the queue state; never after it.
                queue_db::log_send(
                    &tx,
                    queue_db::SendRecord {
                        channel_id,
                        queue_id,
                        post_id,
                        ok: true,
                        message_ids: Some(&joined),
                        caption: Some(&caption_text),
                        error: None,
                        destination: Some(queue_db::DeliveryDestination {
                            target: &target,
                            chat_id,
                            username: chat_username.as_deref(),
                        }),
                    },
                )?;
                tx.commit()?;
                Ok(())
            })
            .await?;
        return Ok(PublishOutcome::Published {
            queue_id,
            post_id,
            message_ids: ids,
        });
    }

    let error = outcome.error.clone().expect("checked above");
    let partial = !outcome.message_ids.is_empty();

    if partial {
        // Some messages are live: the result is ambiguous, never re-send blindly.
        let detail = format!(
            "partial delivery: {} message(s) sent before: {error}",
            outcome.message_ids.len()
        );
        let ids = outcome
            .message_ids
            .iter()
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(",");
        state
            .db
            .call(move |conn| {
                queue_db::mark_partial(
                    conn,
                    queue_id,
                    &detail,
                    &ids,
                    outcome.chat_id,
                    outcome.chat_username.as_deref(),
                )
            })
            .await?;
    } else if matches!(&error, TgError::Uncertain(_)) {
        // The request may have reached Telegram, but we have no IDs to prove it.
        // Treat it exactly like an interrupted send: surface it for manual review.
        let detail = error.to_string();
        state
            .db
            .call(move |conn| {
                queue_db::mark_uncertain(
                    conn,
                    queue_id,
                    &detail,
                    outcome.chat_id,
                    outcome.chat_username.as_deref(),
                )
            })
            .await?;
    } else if error.is_retryable() {
        crate::queue::lease::release(state, queue_id).await?;
    } else {
        let detail = error.to_string();
        state
            .db
            .call(move |conn| queue_db::mark_failed(conn, queue_id, &detail))
            .await?;
    }

    let failures =
        audit::record_failure(state, channel_id, queue_id, post_id, &error.to_string()).await?;
    if failures >= 3 {
        tracing::error!(
            channel = channel_id,
            "pausing channel after {failures} consecutive failures"
        );
    }
    Err(crate::error::Error::Telegram(error.to_string()))
}

#[derive(Debug, Clone)]
pub struct PreviewItem {
    pub queue_id: i64,
    pub post_id: i64,
    pub title: String,
    pub caption: String,
    pub nsfw: bool,
    pub spoiler: bool,
    pub media: usize,
    pub thumbs: Vec<String>,
    pub messages: usize,
    pub reason: String,
    /// When this slot would fire if nobody interferes.
    pub eta: chrono::DateTime<Utc>,
}

/// One queued item with the slot the scheduler would give it.
#[derive(Debug, Clone, PartialEq)]
pub struct Projected {
    pub queue_id: i64,
    pub post_id: i64,
    pub slot: chrono::DateTime<Utc>,
}

/// What would go out, and when, if nobody interferes.
///
/// The order is the same as `preview` (artist interleaving or seeded draw); the
/// slots come from `scheduler::upcoming_slots` (interval, active window, daily
/// cap). Posts vetoed by policy or blocked by media preflight never take a slot:
/// an ETA is a plan, not a promise.
pub async fn project_queue(
    state: &AppState,
    channel: &Channel,
    count: usize,
) -> Result<Vec<Projected>> {
    Ok(plan_ahead(state, channel, count)
        .await?
        .into_iter()
        .map(|(item, _post, _decision, slot)| Projected {
            queue_id: item.id,
            post_id: item.post_id,
            slot,
        })
        .collect())
}

/// The queued items that would go out, in order, each with its slot.
async fn plan_ahead(
    state: &AppState,
    channel: &Channel,
    count: usize,
) -> Result<
    Vec<(
        crate::model::QueueItem,
        Post,
        Decision,
        chrono::DateTime<Utc>,
    )>,
> {
    if count == 0 {
        return Ok(Vec::new());
    }
    let order = preview_order(state, channel, count).await?;
    let now = Utc::now();
    let sent_today = {
        let since = scheduler::local_day_start(channel, now);
        let channel_id = channel.id;
        state
            .db
            .call(move |conn| queue_db::sends_since(conn, channel_id, since))
            .await?
    };
    let queued = {
        let channel_id = channel.id;
        state
            .db
            .call(move |conn| queue_db::count_state(conn, channel_id, QueueState::Queued))
            .await?
    };
    let slots = scheduler::upcoming_slots(channel, now, sent_today, queued, order.len());
    Ok(order
        .into_iter()
        .zip(slots)
        .map(|((item, post, decision), slot)| (item, post, decision, slot))
        .collect())
}

async fn preview_order(
    state: &AppState,
    channel: &Channel,
    count: usize,
) -> Result<Vec<(QueueItem, Post, Decision)>> {
    let rules = state.db.call(|conn| tag_db::TagRules::load(conn)).await?;
    let mut candidates = Vec::new();
    if channel.shuffle_queue && !channel.balance_queue {
        let (mut mix, mut last) = mixed_queue(state, channel.id).await?;
        while candidates.len() < count {
            let Some((item, artist)) = mix.next(last) else {
                break;
            };
            let post_id = item.post_id;
            let post = state
                .db
                .call(move |conn| {
                    use crate::db::media_merges::{
                        active_gallery_edit, has_gallery_order, outgoing_post,
                    };
                    if active_gallery_edit(conn, post_id)? {
                        return Ok(None);
                    }
                    let post = outgoing_post(conn, post_id)?;
                    Ok(Some((post, has_gallery_order(conn, post_id)?)))
                })
                .await;
            let (mut post, manual_order) = match post {
                Ok(Some(found)) => found,
                Ok(None) | Err(Error::NotFound(_)) => continue,
                Err(error) => return Err(error),
            };
            apply_auto_cover(channel, &mut post, manual_order);
            if post.state == crate::model::PostState::Rejected {
                continue;
            }
            let decision = nsfw::evaluate(&post, channel, &rules);
            if decision.is_allowed() && media_blocker(state, &post).is_none() {
                candidates.push((item, post, decision));
                last = artist;
            }
        }
        return Ok(candidates);
    }

    let items = {
        let channel_id = channel.id;
        state
            .db
            .call(move |conn| queue_db::list(conn, channel_id, &[QueueState::Queued], 200))
            .await?
    };
    let post_ids: Vec<i64> = items.iter().map(|item| item.post_id).collect();
    let posts = state
        .db
        .call(move |conn| {
            let loaded = crate::db::media_merges::outgoing_posts(conn, &post_ids)?;
            let mut out = std::collections::HashMap::with_capacity(loaded.len());
            for (id, post) in loaded {
                let manual = crate::db::media_merges::has_gallery_order(conn, id)?;
                out.insert(id, (post, manual));
            }
            Ok(out)
        })
        .await?;

    for item in items {
        let Some((post, manual_order)) = posts.get(&item.post_id) else {
            continue;
        };
        let mut post = post.clone();
        apply_auto_cover(channel, &mut post, *manual_order);
        let decision = nsfw::evaluate(&post, channel, &rules);
        if decision.is_allowed() && media_blocker(state, &post).is_none() {
            candidates.push((item, post, decision));
        }
    }

    let cooldown = channel.artist_cooldown.max(0) as usize;
    let (recent_authors, recent_tags) = {
        let channel_id = channel.id;
        state
            .db
            .call(move |conn| {
                let authors = queue_db::recent_authors(conn, channel_id, cooldown.max(1) as i64)?;
                let tags = queue_db::recent_tags(conn, channel_id, 3)?;
                Ok((authors, tags))
            })
            .await?
    };
    let selection = Selection {
        artist_cooldown: cooldown,
        balanced: channel.balance_queue,
        ..Selection::default()
    }
    .with_history(recent_authors, recent_tags);

    let snapshot: Vec<Candidate> = candidates
        .iter()
        .map(|(item, post, _)| Candidate {
            queue_id: item.id,
            post_id: item.post_id,
            author_id: post.author.as_ref().map(|a| a.id),
            tags: post.tags.clone(),
            priority: item.priority,
            pinned: item.pinned,
            added_at: item.added_at,
        })
        .collect();

    let seed = channel.id as u64 ^ 0x5eed;
    let order = selection.simulate(&snapshot, seed, count.min(candidates.len()));
    let mut candidates: std::collections::HashMap<_, _> = candidates
        .into_iter()
        .map(|candidate| (candidate.0.id, candidate))
        .collect();
    Ok(order
        .into_iter()
        .filter_map(|id| candidates.remove(&id))
        .collect())
}

/// Render what the next `count` slots would publish (deterministic per channel).
pub async fn preview_channel(
    state: &AppState,
    channel: &Channel,
    count: usize,
) -> Result<Vec<PreviewItem>> {
    state.resolve_artist_gallery_base().await;
    let mut out = Vec::new();
    for (item, post, decision, slot) in plan_ahead(state, channel, count).await? {
        let (caption, messages) = preview_caption(state, channel, &post, &decision)?;
        out.push(PreviewItem {
            queue_id: item.id,
            post_id: post.id,
            title: post
                .title
                .clone()
                .or_else(|| post.description.clone())
                .unwrap_or_else(|| format!("{} / {}", post.source, post.source_id)),
            caption: caption.text,
            nsfw: decision.nsfw,
            spoiler: decision.spoiler(),
            media: post.media.len(),
            thumbs: post
                .media
                .iter()
                .take(4)
                .map(|item| {
                    item.poster_hash
                        .clone()
                        .unwrap_or_else(|| item.blob_hash.clone())
                })
                .collect(),
            messages,
            reason: decision.reason.clone(),
            eta: slot,
        });
    }
    Ok(out)
}

/// What the channel would post next, rendered with its current template fields
/// (including unsaved edits from the editor). Fields mirror `RenderedCaption`
/// plus the outgoing message count.
#[derive(Debug, Clone, PartialEq)]
pub struct TemplatePreview {
    pub caption: String,
    pub length: usize,
    pub truncated: bool,
    pub messages: usize,
    /// True when a queued post was used; false means the synthetic sample.
    pub queued: bool,
    pub reason: Option<String>,
    pub spoiler: bool,
}

pub async fn preview_template(state: &AppState, channel: &Channel) -> Result<TemplatePreview> {
    state.resolve_artist_gallery_base().await;
    if let Some((_, post, decision, _)) = plan_ahead(state, channel, 1).await?.into_iter().next() {
        let (caption, messages) = preview_caption(state, channel, &post, &decision)?;
        return Ok(TemplatePreview {
            caption: caption.text,
            length: caption.length,
            truncated: caption.truncated,
            messages,
            queued: true,
            spoiler: decision.spoiler(),
            reason: Some(decision.reason),
        });
    }
    let rendered = state
        .renderer
        .render(channel, &crate::render::caption::sample_context())?;
    Ok(TemplatePreview {
        caption: rendered.text,
        length: rendered.length,
        truncated: rendered.truncated,
        messages: 0,
        queued: false,
        reason: None,
        spoiler: false,
    })
}

/// A short label for the channel list: how long until the next publish slot.
///
/// `next_due_at` alone is not enough: a paused or disabled channel will never
/// reach it, an empty queue has nothing to publish, and `next_due_at` may sit
/// outside the active window or after today's cap. The web list uses this next
/// to the queue depth, so those cases must not read as a live countdown.
pub fn next_slot_hint(
    channel: &Channel,
    now: chrono::DateTime<Utc>,
    sent_today: i64,
    queued: i64,
) -> String {
    if !channel.enabled {
        return "disabled".into();
    }
    if channel.paused {
        return "paused".into();
    }
    if queued <= 0 {
        return "queue empty".into();
    }
    if !crate::queue::scheduler::within_daily_cap(channel, sent_today) {
        return "daily cap reached".into();
    }
    match crate::queue::scheduler::upcoming_slots(channel, now, sent_today, queued, 1)
        .into_iter()
        .next()
    {
        Some(slot) if slot > now => format!("in {}", format_duration(slot - now)),
        Some(_) => "due now".into(),
        None => "outside active hours".into(),
    }
}

pub fn format_duration(delta: Duration) -> String {
    let minutes = delta.num_minutes();
    if minutes < 1 {
        return format!("{}s", delta.num_seconds().max(0));
    }
    let hours = minutes / 60;
    if hours < 1 {
        return format!("{minutes}m");
    }
    let days = hours / 24;
    if days < 1 {
        return format!("{}h {:02}m", hours, minutes % 60);
    }
    format!("{}d {}h", days, hours % 24)
}

/// How an estimated slot reads in a listing, in **local** time: `14:30` for
/// today, `Tue 14:30` within a week, `03-04 14:30` beyond it.
///
/// One formatter, so the queue page, the post page, the preview and the CLI all
/// put the same instant in front of the user.
pub fn slot_label(slot: chrono::DateTime<Utc>, now: chrono::DateTime<Utc>) -> String {
    let local = slot.with_timezone(&chrono::Local);
    let today = now.with_timezone(&chrono::Local).date_naive();
    let days = (local.date_naive() - today).num_days();
    match days {
        // Today (and anything already past) is just the time, so the column stays narrow.
        ..=0 => local.format("%H:%M").to_string(),
        1..=6 => local.format("%a %H:%M").to_string(),
        _ => local.format("%m-%d %H:%M").to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[tokio::test]
    async fn a_flush_and_a_regular_publish_cannot_share_a_channel_lock() {
        let dir = tempfile::tempdir().unwrap();
        let config = crate::config::Config::load_from_home(dir.path().to_path_buf()).unwrap();
        let state = AppState::open(config.clone(), None).unwrap();
        let other = AppState::open(config, None).unwrap();
        let mut channel = Channel::new("Test", "@test_channel");
        channel.id = state
            .db
            .with(|conn| crate::db::channels::insert(conn, &channel))
            .unwrap();
        let lock_name = channel_lock_name(channel.id);

        let publish = state
            .try_staging_shared_lock(&lock_name)
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(flush_channel(&other, channel.id, None).await,
            Err(Error::Other(message)) if message.contains("already in progress")));
        drop(publish);

        let flush = state.try_staging_lock(&lock_name).await.unwrap().unwrap();
        assert!(
            matches!(publish_channel(&other, &channel, false, true).await.unwrap(),
            PublishOutcome::NotDue(message) if message.contains("flush is in progress"))
        );
        drop(flush);
        assert!(matches!(
            publish_channel(&other, &channel, false, true)
                .await
                .unwrap(),
            PublishOutcome::EmptyQueue
        ));
    }

    #[test]
    fn next_slot_hint_respects_paused_disabled_empty_and_capped_queues() {
        let now = Utc.with_ymd_and_hms(2025, 5, 1, 12, 0, 0).unwrap();
        let mut channel = Channel::new("Test", "@test");
        channel.active_from = "00:00".into();
        channel.active_to = "23:59".into();
        channel.tz = "UTC".into();
        channel.daily_cap = 0;
        channel.next_due_at = Some(now + Duration::minutes(5));

        assert_eq!(next_slot_hint(&channel, now, 0, 0), "queue empty");
        channel.enabled = false;
        assert_eq!(next_slot_hint(&channel, now, 0, 1), "disabled");
        channel.enabled = true;
        channel.paused = true;
        assert_eq!(next_slot_hint(&channel, now, 0, 1), "paused");
        channel.paused = false;
        assert_eq!(next_slot_hint(&channel, now, 0, 1), "in 5m");

        channel.daily_cap = 1;
        assert_eq!(next_slot_hint(&channel, now, 1, 1), "daily cap reached");
    }

    #[test]
    fn slot_labels_are_relative_to_today() {
        let now = Utc.with_ymd_and_hms(2025, 5, 1, 12, 0, 0).unwrap();
        let today = now + Duration::hours(2);
        let tomorrow = now + Duration::days(1);
        let next_week = now + Duration::days(9);

        // today is just the time, so the column stays narrow
        assert_eq!(slot_label(today, now).len(), 5, "HH:MM");
        assert_ne!(slot_label(tomorrow, now).len(), 5, "a day is named");
        assert_eq!(slot_label(next_week, now).len(), 11, "MM-DD HH:MM");
        // a slot that is already past must not turn into a date string
        let past = now - Duration::days(1);
        assert_eq!(slot_label(past, now).len(), 5, "past days keep the time");
        // the label is the *local* time, not the UTC instant
        assert_eq!(
            slot_label(today, now),
            today
                .with_timezone(&chrono::Local)
                .format("%H:%M")
                .to_string()
        );
    }
}
