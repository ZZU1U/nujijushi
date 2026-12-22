//! End-to-end flows: import from disk, queue, publish against a mock transport.

use std::sync::Arc;

use nujijushi::bot::queue_alerts;
use nujijushi::config::Config;
use nujijushi::db::posts::NewMedia;
use nujijushi::model::{Channel, NsfwPolicy, PostState, QueueState, Rating};
use nujijushi::source::{NormalizedPost, PostAuthor};
use nujijushi::state::AppState;
use nujijushi::tg::mock::MockTransport;
use nujijushi::tg::publish::{PublishOutcome, publish_channel};
use nujijushi::tg::{AdminStatus, TgError, Transport};

struct Harness {
    _dir: tempfile::TempDir,
    state: AppState,
    mock: Arc<MockTransport>,
}

fn harness(mock: MockTransport) -> Harness {
    harness_with_alerts(mock, false)
}

fn harness_with_alerts(mock: MockTransport, queue_alerts: bool) -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
    cfg.queue_alerts = queue_alerts;
    cfg.access.admins = vec![17, 9, 17, -1];
    let mock = Arc::new(mock);
    let transport: Arc<dyn Transport> = mock.clone();
    let state = AppState::open(cfg, Some(transport)).unwrap();
    Harness {
        _dir: dir,
        state,
        mock,
    }
}

impl Harness {
    async fn add_channel(&self, policy: NsfwPolicy) -> Channel {
        let mut channel = Channel::new("Test", "@test_channel");
        channel.nsfw_policy = policy;
        channel.interval_minutes = 30;
        channel.active_from = "00:00".into();
        channel.active_to = "23:59".into();
        channel.jitter_secs = 0;
        let id = self
            .state
            .db
            .call({
                let channel = channel.clone();
                move |conn| nujijushi::db::channels::insert(conn, &channel)
            })
            .await
            .unwrap();
        let mut stored = channel;
        stored.id = id;
        stored
    }

    async fn add_post(
        &self,
        label: &str,
        media: usize,
        is_video: bool,
        tags: &[&str],
        rating: Rating,
    ) -> i64 {
        let mut post = NormalizedPost::new("pixiv", label);
        post.url = Some(format!("https://www.pixiv.net/artworks/{label}"));
        post.title = Some(format!("Artwork {label}"));
        post.description = Some("A test description with <angle> brackets & ampersands.".into());
        post.rating = rating;
        post.tags = tags.iter().map(|t| t.to_string()).collect();
        post.author = Some(PostAuthor {
            source_id: format!("artist-{label}"),
            name: Some("Test Artist".into()),
            handle: Some("tester".into()),
            url: Some("https://www.pixiv.net/users/1".into()),
        });
        let media: Vec<NewMedia> = (0..media)
            .map(|index| {
                // the publish plan checks that every file exists on disk, so
                // the fixture stages real blobs like an import would
                let ext = if is_video { "mp4" } else { "png" };
                let bytes = format!("{label}-{index}").into_bytes();
                let ingested = self.state.blobs.ingest_bytes(&bytes, ext).unwrap();
                NewMedia {
                    blob_hash: ingested.hash,
                    ext: ext.into(),
                    mime: None,
                    width: Some(800),
                    height: Some(600),
                    bytes: ingested.bytes,
                    is_video,
                    poster_hash: None,
                    sensitive: false,
                    meta_json: None,
                }
            })
            .collect();
        let created = label.to_string();
        let (post_id, _) = self
            .state
            .db
            .call(move |conn| nujijushi::db::posts::upsert(conn, &post, &media))
            .await
            .unwrap();
        let _ = created;
        post_id
    }

    async fn queue(&self, post_id: i64, channel: &Channel) {
        let channel = channel.clone();
        let outcome = nujijushi::queue::enqueue_checked(&self.state, &channel, post_id, 0)
            .await
            .unwrap();
        assert!(
            matches!(outcome, nujijushi::queue::EnqueueOutcome::Queued(_)),
            "unexpected enqueue outcome: {outcome:?}"
        );
    }

    async fn queue_state(&self, channel: &Channel) -> Vec<(QueueState, Option<String>)> {
        let channel_id = channel.id;
        self.state
            .db
            .call(move |conn| {
                let mut stmt = conn.prepare(
                    "SELECT state, last_error FROM queue WHERE channel_id = ?1 ORDER BY id",
                )?;
                let rows = stmt.query_map([channel_id], |row| {
                    Ok((
                        QueueState::parse(&row.get::<_, String>(0)?),
                        row.get::<_, Option<String>>(1)?,
                    ))
                })?;
                let mut out = Vec::new();
                for row in rows {
                    out.push(row?);
                }
                Ok(out)
            })
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn explicit_publish_of_an_oversized_video_reports_the_limit_before_any_send() {
    let mut harness = harness(MockTransport::new());
    let channel = harness.add_channel(NsfwPolicy::Allow).await;
    let post_id = harness
        .add_post("large-video", 2, true, &[], Rating::Sfw)
        .await;
    harness.queue(post_id, &channel).await;
    let post = harness
        .state
        .db
        .with(|conn| nujijushi::db::posts::get(conn, post_id))
        .unwrap();
    let video = &post.media[1];
    let path = harness.state.blobs.path_for(&video.blob_hash, &video.ext);
    // Sparse fixture: prove that preflight checks actual files, not stale DB sizes.
    std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len(300 * 1024 * 1024)
        .unwrap();
    Arc::make_mut(&mut harness.state.cfg).max_upload_bytes = 500_000_000;
    let queue_id = queue_id_for(&harness, &channel, post_id).await;
    let error = nujijushi::tg::publish::publish_item(&harness.state, queue_id, false)
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("Fit video to Telegram"),
        "{error}"
    );
    assert_eq!(harness.mock.send_count(), 0, "no partial post must be sent");
    assert_eq!(harness.queue_state(&channel).await[0].0, QueueState::Queued);

    Arc::make_mut(&mut harness.state.cfg).telegram_api_url =
        Some("http://127.0.0.1:8081".parse().unwrap());
    let outcome = nujijushi::tg::publish::publish_item(&harness.state, queue_id, false)
        .await
        .unwrap();
    assert!(matches!(outcome, PublishOutcome::Published { .. }));
    assert_eq!(harness.mock.send_count(), 2);
}

#[tokio::test]
async fn scheduled_publish_skips_an_oversized_video_and_publishes_the_next_post() {
    let mut harness = harness(MockTransport::new());
    let channel = harness.add_channel(NsfwPolicy::Allow).await;
    let large = harness
        .add_post("large-video", 2, true, &[], Rating::Sfw)
        .await;
    harness.queue(large, &channel).await;
    let post = harness
        .state
        .db
        .with(|conn| nujijushi::db::posts::get(conn, large))
        .unwrap();
    let video = &post.media[1];
    let video_path = harness.state.blobs.path_for(&video.blob_hash, &video.ext);
    std::fs::OpenOptions::new()
        .write(true)
        .open(&video_path)
        .unwrap()
        .set_len(300 * 1024 * 1024)
        .unwrap();
    Arc::make_mut(&mut harness.state.cfg).max_upload_bytes = 500_000_000;
    let normal = harness.add_post("normal", 1, false, &[], Rating::Sfw).await;
    harness.queue(normal, &channel).await;

    let outcome = publish_channel(&harness.state, &channel, false, true)
        .await
        .unwrap();
    match outcome {
        PublishOutcome::Published { post_id, .. } => assert_eq!(post_id, normal),
        other => panic!("expected the normal post to publish, got {other:?}"),
    }
    assert_eq!(
        harness.mock.send_count(),
        1,
        "the oversized video must not send anything"
    );
    let states = harness.queue_state(&channel).await;
    assert_eq!(states[0].0, QueueState::Queued);
    assert!(
        states[0]
            .1
            .as_deref()
            .unwrap()
            .contains("Fit video to Telegram"),
        "the queue row carries the visible reason: {:?}",
        states[0].1
    );
    assert_eq!(states[1].0, QueueState::Sent);

    // Fitting the video later makes the still-queued row eligible.
    std::fs::OpenOptions::new()
        .write(true)
        .open(&video_path)
        .unwrap()
        .set_len(1024)
        .unwrap();
    let outcome = publish_channel(&harness.state, &channel, false, true)
        .await
        .unwrap();
    match outcome {
        PublishOutcome::Published { post_id, .. } => assert_eq!(post_id, large),
        other => panic!("expected the fitted post to publish, got {other:?}"),
    }
    assert_eq!(harness.mock.send_count(), 3, "one video message per item");
}

#[tokio::test]
async fn scheduled_publish_advances_past_a_full_page_of_unready_videos() {
    let h = harness(MockTransport::new());
    let channel = h.add_channel(NsfwPolicy::Allow).await;
    for index in 0..65 {
        let post_id = h
            .add_post(&format!("unready-{index}"), 1, true, &[], Rating::Sfw)
            .await;
        h.queue(post_id, &channel).await;
        let post = h
            .state
            .db
            .with(|conn| nujijushi::db::posts::get(conn, post_id))
            .unwrap();
        let video = &post.media[0];
        std::fs::OpenOptions::new()
            .write(true)
            .open(h.state.blobs.path_for(&video.blob_hash, &video.ext))
            .unwrap()
            .set_len(50_000_001)
            .unwrap();
    }
    let ready = h
        .add_post("ready-after-videos", 1, false, &[], Rating::Sfw)
        .await;
    h.queue(ready, &channel).await;
    let outcome = publish_channel(&h.state, &channel, false, true)
        .await
        .unwrap();
    assert!(matches!(outcome, PublishOutcome::Published { post_id, .. } if post_id == ready));
    assert_eq!(h.mock.send_count(), 1);
    let queued = h.queue_state(&channel).await;
    assert_eq!(
        queued
            .iter()
            .filter(|(state, _)| *state == QueueState::Queued)
            .count(),
        65
    );
}

#[tokio::test]
async fn a_scheduled_pass_with_only_oversized_media_is_a_normal_skip() {
    let mut harness = harness(MockTransport::new());
    let channel = harness.add_channel(NsfwPolicy::Allow).await;
    let post_id = harness
        .add_post("large-video", 2, true, &[], Rating::Sfw)
        .await;
    harness.queue(post_id, &channel).await;
    let post = harness
        .state
        .db
        .with(|conn| nujijushi::db::posts::get(conn, post_id))
        .unwrap();
    let video = &post.media[1];
    std::fs::OpenOptions::new()
        .write(true)
        .open(harness.state.blobs.path_for(&video.blob_hash, &video.ext))
        .unwrap()
        .set_len(300 * 1024 * 1024)
        .unwrap();
    Arc::make_mut(&mut harness.state.cfg).max_upload_bytes = 500_000_000;

    let outcome = publish_channel(&harness.state, &channel, false, true)
        .await
        .unwrap();
    match outcome {
        PublishOutcome::AllSkipped(reasons) => {
            assert_eq!(reasons.len(), 1);
            assert!(
                reasons[0].contains("Fit video to Telegram"),
                "the skip reason is actionable: {reasons:?}"
            );
        }
        other => panic!("expected a normal skip, got {other:?}"),
    }
    assert_eq!(harness.mock.send_count(), 0);
    let states = harness.queue_state(&channel).await;
    assert_eq!(
        states[0].0,
        QueueState::Queued,
        "unpublishable media stays queued for a later fit"
    );
    assert!(
        states[0]
            .1
            .as_deref()
            .unwrap()
            .contains("Fit video to Telegram")
    );
    let audits = harness
        .state
        .db
        .call(|conn| conn.query_row("SELECT COUNT(*) FROM sends", [], |row| row.get::<_, i64>(0)))
        .await
        .unwrap();
    assert_eq!(audits, 0, "a skip is not a send and is not unknown");
}

#[tokio::test]
async fn local_bot_api_does_not_bypass_photo_limits() {
    let mut harness = harness(MockTransport::new());
    let cfg = Arc::make_mut(&mut harness.state.cfg);
    cfg.telegram_api_url = Some("http://127.0.0.1:8081".parse().unwrap());
    cfg.max_upload_bytes = 2_000_000_000;
    let channel = harness.add_channel(NsfwPolicy::Allow).await;
    let post_id = harness
        .add_post("large-photo", 2, false, &[], Rating::Sfw)
        .await;
    harness.queue(post_id, &channel).await;
    let post = harness
        .state
        .db
        .with(|conn| nujijushi::db::posts::get(conn, post_id))
        .unwrap();
    let photo = &post.media[1];
    std::fs::OpenOptions::new()
        .write(true)
        .open(harness.state.blobs.path_for(&photo.blob_hash, &photo.ext))
        .unwrap()
        .set_len(10_000_001)
        .unwrap();
    let outcome = publish_channel(&harness.state, &channel, false, true)
        .await
        .unwrap();
    match outcome {
        PublishOutcome::AllSkipped(reasons) => {
            assert!(
                reasons[0].contains("Fit to Telegram"),
                "the skip reason is actionable: {reasons:?}"
            );
        }
        other => panic!("expected a normal skip, got {other:?}"),
    }
    assert_eq!(harness.mock.send_count(), 0);
    let states = harness.queue_state(&channel).await;
    assert_eq!(states[0].0, QueueState::Queued);
    assert!(states[0].1.as_deref().unwrap().contains("Fit to Telegram"));
}

#[tokio::test]
async fn publishes_an_album_with_a_rendered_caption() {
    let harness = harness(MockTransport::new());
    let channel = harness.add_channel(NsfwPolicy::Allow).await;
    let post_id = harness
        .add_post("1", 3, false, &["original", "landscape"], Rating::Sfw)
        .await;
    harness.queue(post_id, &channel).await;

    let outcome = publish_channel(&harness.state, &channel, false, true)
        .await
        .unwrap();
    assert!(
        matches!(outcome, PublishOutcome::Published { .. }),
        "got {outcome:?}"
    );

    let sends = harness.mock.sends();
    assert_eq!(sends.len(), 1, "one album for three photos");
    let send = &sends[0];
    assert_eq!(send.chat, "@test_channel");
    assert_eq!(send.media.len(), 3);
    // exactly one caption, on the first item
    assert!(send.media[0].caption.is_some());
    assert!(send.media[1..].iter().all(|m| m.caption.is_none()));
    let caption = send.media[0].caption.clone().unwrap();
    assert!(
        caption.contains("<b>Test Artist</b> (tester)"),
        "caption: {caption}"
    );
    assert!(
        !caption.contains('@'),
        "no Telegram mention in a caption: {caption}"
    );
    assert!(
        caption.contains("#original #landscape"),
        "caption: {caption}"
    );
    assert!(
        caption.contains("&lt;angle&gt;"),
        "html must be escaped: {caption}"
    );
    assert!(caption.contains("via <a href=\"https://www.pixiv.net/artworks/1\">Pixiv</a>"));

    let states = harness.queue_state(&channel).await;
    assert_eq!(states[0].0, QueueState::Sent);

    let audits = harness
        .state
        .db
        .call(|conn| {
            conn.query_row("SELECT COUNT(*) FROM sends WHERE ok = 1", [], |row| {
                row.get::<_, i64>(0)
            })
        })
        .await
        .unwrap();
    assert_eq!(
        audits, 1,
        "the send audit commits with the queue state (daily cap)"
    );

    let channel_id = channel.id;
    let stored = harness
        .state
        .db
        .call(move |conn| nujijushi::db::channels::get(conn, channel_id))
        .await
        .unwrap();
    assert!(stored.last_sent_at.is_some());
    assert!(stored.next_due_at.is_some());
}

#[tokio::test]
async fn dry_run_writes_nothing() {
    let harness = harness(MockTransport::new());
    let channel = harness.add_channel(NsfwPolicy::Allow).await;
    let post_id = harness
        .add_post("1", 2, false, &["original"], Rating::Sfw)
        .await;
    harness.queue(post_id, &channel).await;

    let outcome = publish_channel(&harness.state, &channel, true, true)
        .await
        .unwrap();
    match outcome {
        PublishOutcome::DryRun(plan) => {
            assert_eq!(plan.media_count(), 2);
            assert!(plan.describe().contains("channel  #"));
        }
        other => panic!("expected a dry run, got {other:?}"),
    }
    assert_eq!(harness.mock.send_count(), 0);
    assert_eq!(harness.queue_state(&channel).await[0].0, QueueState::Queued);
}

#[tokio::test]
async fn nsfw_policy_reject_skips_the_item() {
    let harness = harness(MockTransport::new());
    let channel = harness.add_channel(NsfwPolicy::Reject).await;
    let post_id = harness
        .add_post("1", 1, false, &["explicit_content"], Rating::Explicit)
        .await;
    // force it into the queue despite policy, to test the send-time gate
    let channel_id = channel.id;
    harness
        .state
        .db
        .call(move |conn| nujijushi::db::queue::enqueue(conn, post_id, channel_id, 0))
        .await
        .unwrap();

    let outcome = publish_channel(&harness.state, &channel, false, true)
        .await
        .unwrap();
    assert!(
        matches!(outcome, PublishOutcome::AllSkipped(_)),
        "got {outcome:?}"
    );
    assert_eq!(harness.mock.send_count(), 0);
    let states = harness.queue_state(&channel).await;
    assert_eq!(states[0].0, QueueState::Skipped);
    assert!(states[0].1.as_deref().unwrap().contains("nsfw"));
}

#[tokio::test]
async fn spoiler_is_set_for_nsfw_channels_that_ask_for_it() {
    let harness = harness(MockTransport::new());
    let channel = harness.add_channel(NsfwPolicy::Spoil).await;
    let post_id = harness
        .add_post("1", 1, false, &["nude"], Rating::Explicit)
        .await;
    harness.queue(post_id, &channel).await;

    publish_channel(&harness.state, &channel, false, true)
        .await
        .unwrap();
    let sends = harness.mock.sends();
    assert!(sends[0].media[0].spoiler, "spoiler flag must be set");
    let caption = sends[0].media[0].caption.clone().unwrap();
    assert!(caption.contains("#nsfw"), "caption: {caption}");
}

#[tokio::test]
async fn transient_failures_keep_the_item_queued() {
    // RetryPolicy::default() makes 4 attempts; give it 4 transient failures.
    let mock = MockTransport::with_failures(vec![
        TgError::Transient("blip".into()),
        TgError::Transient("blip".into()),
        TgError::Transient("blip".into()),
        TgError::Transient("blip".into()),
    ]);
    let harness = harness(mock);
    let channel = harness.add_channel(NsfwPolicy::Allow).await;
    let post_id = harness
        .add_post("1", 1, false, &["original"], Rating::Sfw)
        .await;
    harness.queue(post_id, &channel).await;

    let result = publish_channel(&harness.state, &channel, false, true).await;
    assert!(result.is_err(), "publish should surface the failure");
    let states = harness.queue_state(&channel).await;
    assert_eq!(
        states[0].0,
        QueueState::Queued,
        "transient failures retry later"
    );

    let channel_id = channel.id;
    let stored = harness
        .state
        .db
        .call(move |conn| nujijushi::db::channels::get(conn, channel_id))
        .await
        .unwrap();
    assert_eq!(stored.consecutive_failures, 1);
    assert!(!stored.paused);
}

#[tokio::test]
async fn ambiguous_send_failures_become_unknown_and_are_not_retried() {
    // A timeout after Telegram accepted the request must not be re-sent: the
    // item is unconfirmed, and only an operator can resolve it.
    let mock = MockTransport::with_script(vec![Some(TgError::Uncertain(
        "timeout after the request was sent".into(),
    ))]);
    let harness = harness(mock);
    let channel = harness.add_channel(NsfwPolicy::Allow).await;
    let post_id = harness
        .add_post("1", 1, false, &["original"], Rating::Sfw)
        .await;
    harness.queue(post_id, &channel).await;

    let result = publish_channel(&harness.state, &channel, false, true).await;
    assert!(result.is_err(), "an unconfirmed send is not a success");
    assert_eq!(
        harness.mock.send_calls(),
        1,
        "the ambiguous send must be attempted exactly once"
    );
    assert_eq!(
        harness.mock.send_count(),
        0,
        "no message id was confirmed, so nothing is recorded as sent"
    );
    let states = harness.queue_state(&channel).await;
    assert_eq!(
        states[0].0,
        QueueState::Unknown,
        "an unconfirmed send is surfaced for review"
    );
    assert!(
        states[0]
            .1
            .as_deref()
            .unwrap()
            .contains("send state unknown"),
        "got {:?}",
        states[0].1
    );

    let before = harness.mock.send_calls();
    let again = publish_channel(&harness.state, &channel, false, true)
        .await
        .unwrap();
    assert!(matches!(again, PublishOutcome::EmptyQueue), "got {again:?}");
    assert_eq!(
        harness.mock.send_calls(),
        before,
        "a later pass must never pick the unconfirmed item up again"
    );
}

#[tokio::test]
async fn permanent_failures_mark_the_item_failed_and_pause_after_three() {
    let mock = MockTransport::with_failures(vec![
        TgError::Permanent("chat not found".into()),
        TgError::Permanent("chat not found".into()),
        TgError::Permanent("chat not found".into()),
    ]);
    let harness = harness(mock);
    let channel = harness.add_channel(NsfwPolicy::Allow).await;
    for index in 0..3 {
        let post_id = harness
            .add_post(&index.to_string(), 1, false, &["original"], Rating::Sfw)
            .await;
        harness.queue(post_id, &channel).await;
        let _ = publish_channel(&harness.state, &channel, false, true).await;
    }
    let states = harness.queue_state(&channel).await;
    assert!(states.iter().all(|(state, _)| *state == QueueState::Failed));

    let channel_id = channel.id;
    let stored = harness
        .state
        .db
        .call(move |conn| nujijushi::db::channels::get(conn, channel_id))
        .await
        .unwrap();
    assert_eq!(stored.consecutive_failures, 3);
    assert!(stored.paused, "circuit breaker must pause the channel");
}

#[tokio::test]
async fn partial_delivery_is_never_resent_blindly() {
    // 12 photos = album of 10 + album of 2. The second message fails permanently.
    let mock = MockTransport::with_script(vec![None, Some(TgError::Permanent("too long".into()))]);
    let harness = harness_with_alerts(mock, true);
    let channel = harness.add_channel(NsfwPolicy::Allow).await;
    let post_id = harness
        .add_post("1", 12, false, &["original"], Rating::Sfw)
        .await;
    harness.queue(post_id, &channel).await;

    let result = publish_channel(&harness.state, &channel, false, true).await;
    assert!(result.is_err());
    let states = harness.queue_state(&channel).await;
    assert_eq!(
        states[0].0,
        QueueState::Unknown,
        "partial delivery must surface as unknown, not sent or failed"
    );
    assert!(states[0].1.as_deref().unwrap().contains("partial delivery"));
    let channel_id = channel.id;
    let queue_id = harness
        .state
        .db
        .call(move |conn| {
            nujijushi::db::channels::set_paused(conn, channel_id, true)?;
            Ok(nujijushi::db::queue::for_post(conn, post_id)?[0].0)
        })
        .await
        .unwrap();

    queue_alerts::check(&harness.state).await;
    let restarted = AppState::open(
        (*harness.state.cfg).clone(),
        harness.state.transport.clone(),
    )
    .unwrap();
    queue_alerts::check(&restarted).await;
    let texts = harness.mock.texts();
    assert_eq!(texts.len(), 2);
    for (_, text) in texts {
        assert!(text.contains("Unconfirmed send"));
        assert!(text.contains(&channel.alias));
        assert!(text.contains(&format!("Queue #{queue_id} · post #{post_id}")));
        assert!(text.contains("admin dashboard under Unconfirmed sends"));
    }
    assert_eq!(
        harness.queue_state(&channel).await[0].0,
        QueueState::Unknown
    );

    // and a later pass must not pick it up again
    let before = harness.mock.send_count();
    let again = publish_channel(&harness.state, &channel, false, true)
        .await
        .unwrap();
    assert!(matches!(again, PublishOutcome::EmptyQueue), "got {again:?}");
    assert_eq!(harness.mock.send_count(), before);

    harness
        .state
        .db
        .call(move |conn| nujijushi::db::queue::resolve_unknown(conn, queue_id, true, None))
        .await
        .unwrap();
    assert_eq!(harness.queue_state(&channel).await[0].0, QueueState::Sent);
    queue_alerts::check(&harness.state).await;
    assert_eq!(harness.mock.texts().len(), 2);
}

#[tokio::test]
async fn interruped_send_is_reconciled_as_unknown_and_not_resent() {
    let harness = harness_with_alerts(MockTransport::new(), true);
    let channel = harness.add_channel(NsfwPolicy::Allow).await;
    let post_id = harness
        .add_post("1", 1, false, &["original"], Rating::Sfw)
        .await;
    harness.queue(post_id, &channel).await;

    // simulate a crash between "sending" and "sent": stale lease in the past
    let channel_id = channel.id;
    harness
        .state
        .db
        .call(move |conn| {
            conn.execute(
                "UPDATE queue SET state = 'sending', lease_token = 'dead', lease_at = ?1
                 WHERE channel_id = ?2",
                nujijushi::params![
                    nujijushi::db::fmt_ts(chrono::Utc::now() - chrono::Duration::hours(1)),
                    channel_id
                ],
            )?;
            Ok(())
        })
        .await
        .unwrap();

    queue_alerts::check(&harness.state).await;
    assert!(
        harness.mock.texts().is_empty(),
        "a send in flight keeps the queue from alerting"
    );
    let fixed = nujijushi::queue::lease::reconcile_stale(&harness.state)
        .await
        .unwrap();
    assert_eq!(fixed, 1);
    assert_eq!(
        harness.queue_state(&channel).await[0].0,
        QueueState::Unknown
    );
    queue_alerts::check(&harness.state).await;
    assert_eq!(
        harness
            .mock
            .texts()
            .iter()
            .filter(|(_, text)| text.contains("Unconfirmed send"))
            .count(),
        2
    );

    let outcome = publish_channel(&harness.state, &channel, false, true)
        .await
        .unwrap();
    assert!(
        matches!(outcome, PublishOutcome::EmptyQueue),
        "got {outcome:?}"
    );
    assert_eq!(
        harness.mock.send_count(),
        0,
        "never re-send an unconfirmed message"
    );

    harness
        .state
        .db
        .call(move |conn| {
            use nujijushi::db::queue;
            let queue_id = queue::for_post(conn, post_id)?[0].0;
            queue::resolve_unknown(conn, queue_id, false, None)?;
            assert!(queue::acquire(conn, queue_id, "new-attempt")?);
            assert_eq!(
                queue::reconcile_stale(conn, chrono::Utc::now() + chrono::Duration::seconds(1))?,
                1
            );
            Ok(())
        })
        .await
        .unwrap();
    queue_alerts::check(&harness.state).await;
    let review_alerts = harness
        .mock
        .texts()
        .iter()
        .filter(|(_, text)| text.contains("Unconfirmed send"))
        .count();
    assert_eq!(
        review_alerts, 4,
        "a later unconfirmed send on the same item gets a new alert"
    );
}

#[tokio::test]
async fn empty_queue_alerts_survive_restart_and_rearm_even_between_checks() {
    let h = harness_with_alerts(MockTransport::new(), true);
    let channel = h.add_channel(NsfwPolicy::Allow).await;
    h.state
        .db
        .call(|conn| {
            let mut paused = Channel::new("Paused", "@paused");
            paused.paused = true;
            nujijushi::db::channels::insert(conn, &paused)?;
            let mut disabled = Channel::new("Disabled", "@disabled");
            disabled.enabled = false;
            nujijushi::db::channels::insert(conn, &disabled)?;
            Ok(())
        })
        .await
        .unwrap();
    let reopened = AppState::open((*h.state.cfg).clone(), h.state.transport.clone()).unwrap();

    let mut opted_out = reopened.clone();
    Arc::make_mut(&mut opted_out.cfg).queue_alerts = false;
    queue_alerts::check(&opted_out).await;
    assert!(h.mock.texts().is_empty());

    tokio::join!(
        queue_alerts::check(&h.state),
        queue_alerts::check(&reopened)
    );
    queue_alerts::check(&reopened).await;
    let texts = h.mock.texts();
    assert_eq!(texts.len(), 2);
    assert_eq!(texts[0].0, "9");
    assert_eq!(texts[1].0, "17");
    assert!(
        texts
            .iter()
            .all(|(_, text)| text.contains("Empty queue") && text.contains(&channel.alias))
    );

    let post_id = h.add_post("42", 1, false, &[], Rating::Sfw).await;
    h.queue(post_id, &channel).await;
    let published = publish_channel(&h.state, &channel, false, true)
        .await
        .unwrap();
    assert!(matches!(published, PublishOutcome::Published { .. }));
    drop(reopened);
    let restarted = AppState::open((*h.state.cfg).clone(), h.state.transport.clone()).unwrap();
    queue_alerts::check(&restarted).await;
    queue_alerts::check(&restarted).await;
    assert_eq!(h.mock.texts().len(), 4);
}

#[tokio::test]
async fn failed_alert_is_handled_once_and_other_admins_still_get_it() {
    let mock = MockTransport::new().with_text_failure(TgError::Permanent("chat not found".into()));
    let h = harness_with_alerts(mock, true);
    let channel = h.add_channel(NsfwPolicy::Allow).await;

    queue_alerts::check(&h.state).await;
    queue_alerts::check(&h.state).await;
    let texts = h.mock.texts();
    assert_eq!(texts.len(), 1);
    assert_eq!(texts[0].0, "17");

    let post_id = h.add_post("42", 1, false, &[], Rating::Sfw).await;
    h.queue(post_id, &channel).await;
    let published = publish_channel(&h.state, &channel, false, true)
        .await
        .unwrap();
    assert!(matches!(published, PublishOutcome::Published { .. }));
}

#[tokio::test]
async fn auto_fit_stores_a_telegram_safe_derivative_and_keeps_working() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("config.toml"),
        "[import]\nauto_fit_telegram = true\n[limits]\nmax_upload_bytes = 2000\n",
    )
    .unwrap();
    let cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
    let state = AppState::open(cfg, None).unwrap();

    let folder = dir.path().join("fit");
    std::fs::create_dir_all(&folder).unwrap();
    // Incompressible pixels: this PNG is far above the 2 KB test limit.
    let mut seed = 1u64;
    let mut image = image::RgbImage::new(128, 128);
    for pixel in image.pixels_mut() {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        *pixel = image::Rgb([(seed >> 33) as u8, (seed >> 41) as u8, (seed >> 49) as u8]);
    }
    image.save(folder.join("noise.png")).unwrap();
    // One undecodable import must not prevent the other images from being fitted.
    let corrupt = vec![0; 3000];
    std::fs::write(folder.join("broken.png"), &corrupt).unwrap();
    std::fs::write(
        folder.join("post.json"),
        serde_json::json!({"id": "fit-1", "artist": "Auto Fit"}).to_string(),
    )
    .unwrap();

    let outcome = nujijushi::jobs::import_target(&state, folder.to_str().unwrap(), None)
        .await
        .unwrap();
    assert_eq!(outcome.fitted, 1, "summary: {}", outcome.summary());
    assert!(outcome.summary().contains("fitted for Telegram"));

    let post_id = outcome.post_ids[0];
    let post = state
        .db
        .call(move |conn| nujijushi::db::media_merges::outgoing_post(conn, post_id))
        .await
        .unwrap();
    let limit = nujijushi::media::compress::photo_limit(2000);
    assert_eq!(post.media.len(), 2);
    assert_eq!(post.media[0].ext, "png");
    assert_eq!(
        state.blobs.read(&post.media[0].blob_hash, "png").unwrap(),
        corrupt
    );
    assert_eq!(post.media[1].ext, "jpg");
    assert!(post.media[1].bytes <= limit as i64);
    let compressed = state
        .db
        .call(move |conn| nujijushi::db::media_merges::compressed_positions(conn, post_id))
        .await
        .unwrap();
    assert_eq!(compressed, [1]);
}

#[tokio::test]
async fn auto_fit_handles_photo_geometry_without_editing_known_guest_submissions() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
    cfg.access.guests.push(42);
    cfg.guest_reputation = true;

    let folder = dir.path().join("panorama");
    std::fs::create_dir_all(&folder).unwrap();
    let original = folder.join("panorama.png");
    image::RgbImage::from_pixel(420, 14, image::Rgb([10, 20, 30]))
        .save(&original)
        .unwrap();
    let original = std::fs::read(original).unwrap();
    let original_hash = blake3::hash(&original).to_hex().to_string();
    let fit = |enabled| {
        let mut cfg = cfg.clone();
        cfg.auto_fit_telegram = enabled;
        AppState::open(cfg, None).unwrap()
    };

    // A known guest suggestion must not edit an existing saved post, even
    // after the operator enables fitting.
    let target = folder.to_str().unwrap();
    let disabled = fit(false);
    let first = nujijushi::jobs::import_target(&disabled, target, Some(42))
        .await
        .unwrap();
    assert_eq!(first.fitted, 0);
    let previous_id = first.post_ids[0];
    let enabled = fit(true);
    let repeat = nujijushi::jobs::import_target(&enabled, target, Some(42))
        .await
        .unwrap();
    assert_eq!(repeat.fitted, 0);
    let gallery = |post_id| {
        enabled
            .db
            .with(|conn| nujijushi::db::media_merges::outgoing_post(conn, post_id))
            .unwrap()
            .media
    };
    assert_eq!(gallery(previous_id)[0].blob_hash, original_hash);

    // A new guest submission creates a saved post and should fit like an
    // operator import. Use different pixels to avoid a fingerprint match.
    let folder = dir.path().join("new-panorama");
    std::fs::create_dir_all(&folder).unwrap();
    image::RgbImage::from_pixel(420, 14, image::Rgb([10, 20, 40]))
        .save(folder.join("new-panorama.png"))
        .unwrap();
    let target = folder.to_str().unwrap();
    let fresh = nujijushi::jobs::import_target(&enabled, target, Some(42))
        .await
        .unwrap();
    assert_eq!(fresh.created, 1);
    assert_eq!(fresh.fitted, 1);
    let saved = &gallery(fresh.post_ids[0])[0];
    assert_eq!(saved.ext, "jpg");
    assert_eq!((saved.width, saved.height), (Some(420), Some(21)));
}

#[tokio::test]
async fn import_from_disk_then_publish() {
    let harness = harness(MockTransport::new());
    let channel = harness.add_channel(NsfwPolicy::Allow).await;

    // fixture: two images + a set-level post.json
    let dir = tempfile::tempdir().unwrap();
    for name in ["a.png", "b.png"] {
        let img = image::RgbImage::from_pixel(16, 16, image::Rgb([10, 20, 30]));
        img.save(dir.path().join(name)).unwrap();
    }
    std::fs::write(
        dir.path().join("post.json"),
        serde_json::json!({
            "id": "disk-1",
            "artist": "Disk Artist",
            "caption": "imported from a folder",
            "tags": ["original", "test"],
            "source": "pixiv",
            "source_url": "https://www.pixiv.net/artworks/9"
        })
        .to_string(),
    )
    .unwrap();

    let outcome =
        nujijushi::jobs::import_target(&harness.state, dir.path().to_str().unwrap(), None)
            .await
            .unwrap();
    assert_eq!(outcome.post_ids.len(), 1);
    assert_eq!(outcome.files, 2);

    // blobs are content addressed and thumbnails exist
    let post = harness
        .state
        .db
        .call(move |conn| nujijushi::db::posts::get(conn, outcome.post_ids[0]))
        .await
        .unwrap();
    assert_eq!(post.media.len(), 2);
    assert_eq!(post.state, PostState::Approved);
    for media in &post.media {
        assert!(
            harness
                .state
                .blobs
                .path_for(&media.blob_hash, &media.ext)
                .exists(),
            "blob file missing for {}",
            media.blob_hash
        );
        assert!(harness.state.blobs.thumb_exists(&media.blob_hash));
    }

    harness.queue(post.id, &channel).await;
    let published = publish_channel(&harness.state, &channel, false, true)
        .await
        .unwrap();
    assert!(matches!(published, PublishOutcome::Published { .. }));
    let sends = harness.mock.sends();
    assert_eq!(sends[0].media.len(), 2);
    let caption = sends[0].media[0].caption.clone().unwrap();
    assert!(caption.contains("Disk Artist"));
    assert!(caption.contains("imported from a folder"));
    assert!(caption.contains("#original #test"));
}

#[tokio::test]
async fn duplicate_import_updates_instead_of_duplicating() {
    let harness = harness(MockTransport::new());
    let dir = tempfile::tempdir().unwrap();
    let img = image::RgbImage::from_pixel(8, 8, image::Rgb([1, 2, 3]));
    img.save(dir.path().join("only.png")).unwrap();
    std::fs::write(
        dir.path().join("post.json"),
        serde_json::json!({"id": "dup-1", "artist": "A", "tags": ["x"]}).to_string(),
    )
    .unwrap();

    let first = nujijushi::jobs::import_target(&harness.state, dir.path().to_str().unwrap(), None)
        .await
        .unwrap();
    let second = nujijushi::jobs::import_target(&harness.state, dir.path().to_str().unwrap(), None)
        .await
        .unwrap();
    assert_eq!(first.created, 1);
    assert_eq!(second.created, 0);
    assert_eq!(second.updated, 1);
    assert_eq!(first.post_ids, second.post_ids);

    let total = harness
        .state
        .db
        .call(|conn| nujijushi::db::posts::count(conn, None))
        .await
        .unwrap();
    assert_eq!(total, 1);
}

#[tokio::test]
async fn blocked_tag_never_reaches_the_queue() {
    let harness = harness(MockTransport::new());
    let channel = harness.add_channel(NsfwPolicy::Allow).await;
    harness
        .state
        .db
        .call(|conn| {
            nujijushi::db::tags::set_rule(conn, "guro", nujijushi::model::TagRuleAction::Block)
        })
        .await
        .unwrap();
    let post_id = harness
        .add_post("1", 1, false, &["guro"], Rating::Sfw)
        .await;

    let outcome = nujijushi::queue::enqueue_checked(&harness.state, &channel, post_id, 0)
        .await
        .unwrap();
    assert!(matches!(
        outcome,
        nujijushi::queue::EnqueueOutcome::Skipped(_)
    ));
    assert!(harness.queue_state(&channel).await.is_empty());
    let _ = PostState::New;
}

#[tokio::test]
async fn admin_check_reports_rights() {
    let mock = MockTransport::new().with_admin(AdminStatus {
        title: Some("Test".into()),
        kind: "administrator".into(),
        is_admin: true,
        can_post: false,
    });
    let harness = harness(mock);
    let status = harness.mock.check_chat("@test_channel").await.unwrap();
    assert!(!status.can_post);
    assert_eq!(harness.mock.me().await.unwrap(), "@mock_bot");
}

async fn queue_id_for(harness: &Harness, channel: &Channel, post_id: i64) -> i64 {
    let channel_id = channel.id;
    harness
        .state
        .db
        .call(move |conn| {
            conn.query_row(
                "SELECT id FROM queue WHERE channel_id = ?1 AND post_id = ?2",
                nujijushi::params![channel_id, post_id],
                |row| row.get::<_, i64>(0),
            )
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn publish_item_sends_that_specific_post() {
    let harness = harness(MockTransport::new());
    let channel = harness.add_channel(NsfwPolicy::Allow).await;
    let first = harness
        .add_post("1", 1, false, &["original"], Rating::Sfw)
        .await;
    let second = harness
        .add_post("2", 2, false, &["original"], Rating::Sfw)
        .await;
    harness.queue(first, &channel).await;
    harness.queue(second, &channel).await;

    // publish the OLDER queued post explicitly, not whatever the selector picks
    let queue_id = queue_id_for(&harness, &channel, first).await;
    let outcome = nujijushi::tg::publish::publish_item(&harness.state, queue_id, false)
        .await
        .unwrap();
    match &outcome {
        PublishOutcome::Published {
            queue_id: id,
            post_id,
            ..
        } => {
            assert_eq!(*id, queue_id);
            assert_eq!(*post_id, first);
        }
        other => panic!("expected a publish, got {other:?}"),
    }
    let sends = harness.mock.sends();
    assert_eq!(sends.len(), 1);
    assert_eq!(
        sends[0].media.len(),
        1,
        "post 1 has one image, post 2 has two"
    );

    let states = harness.queue_state(&channel).await;
    assert_eq!(states[0].0, QueueState::Sent);
    assert_eq!(
        states[1].0,
        QueueState::Queued,
        "the other item is untouched"
    );
}

#[tokio::test]
async fn flush_publishes_queued_posts_in_order_and_keeps_policy_and_held_items() {
    let h = harness(MockTransport::new());
    let mut channel = h.add_channel(NsfwPolicy::Allow).await;
    let channel_id = channel.id;
    channel.next_due_at = Some(chrono::Utc::now() + chrono::Duration::days(3));
    channel.daily_cap = 1;
    channel.blocked_tags = "blocked".into();
    h.state
        .db
        .with(|conn| nujijushi::db::channels::update(conn, &channel))
        .unwrap();

    let mut queue_ids = Vec::new();
    for (label, priority, tags) in [
        ("first", 0, &[][..]),
        ("priority", 50, &[][..]),
        ("pinned", 0, &[][..]),
        ("veto", 100, &["blocked"][..]),
    ] {
        let post = h.add_post(label, 1, false, tags, Rating::Sfw).await;
        let id = h
            .state
            .db
            .with(|conn| nujijushi::db::queue::enqueue_new(conn, post, channel_id, priority))
            .unwrap()
            .unwrap();
        queue_ids.push(id);
    }
    h.state
        .db
        .with(|conn| nujijushi::db::queue::set_pinned(conn, queue_ids[2], true))
        .unwrap();
    let held = h.add_post("held", 1, false, &[], Rating::Sfw).await;
    assert!(matches!(
        nujijushi::queue::hold_for_preview(&h.state, &channel, held)
            .await
            .unwrap(),
        nujijushi::queue::EnqueueOutcome::Queued(_)
    ));

    let report = nujijushi::tg::publish::flush_channel(&h.state, channel_id, None)
        .await
        .unwrap();
    assert_eq!(report.describe(), "3 published · 1 skipped");
    let sends = h.mock.sends();
    assert_eq!(sends.len(), 3);
    for (send, label) in sends.iter().zip(["pinned", "priority", "first"]) {
        // the fixture stages each post's first media as blake3("{label}-0")
        let hash = blake3::hash(format!("{label}-0").as_bytes())
            .to_hex()
            .to_string();
        assert!(
            send.media[0]
                .path
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(&hash),
            "expected the blob of {label}"
        );
    }
    let states: Vec<_> = h
        .queue_state(&channel)
        .await
        .into_iter()
        .map(|(state, _)| state)
        .collect();
    assert_eq!(
        states,
        [
            QueueState::Sent,
            QueueState::Sent,
            QueueState::Sent,
            QueueState::Skipped,
            QueueState::Held
        ]
    );
}

#[tokio::test]
async fn flush_stops_after_a_partial_delivery_and_never_resends_it() {
    let h = harness(MockTransport::with_script(vec![
        None,
        None,
        Some(TgError::Permanent("upload rejected".into())),
    ]));
    let channel = h.add_channel(NsfwPolicy::Allow).await;
    for (label, media) in [("first", 1), ("partial", 12), ("last", 1)] {
        let post = h.add_post(label, media, false, &[], Rating::Sfw).await;
        h.queue(post, &channel).await;
    }
    let error = nujijushi::tg::publish::flush_channel(&h.state, channel.id, None)
        .await
        .err()
        .unwrap();
    assert!(error.to_string().contains("1 published · 0 skipped"));
    assert_eq!(h.mock.send_count(), 2);
    let states = h.queue_state(&channel).await;
    assert_eq!(states[0].0, QueueState::Sent);
    assert_eq!(states[1].0, QueueState::Unknown);
    assert_eq!(states[2].0, QueueState::Queued);

    let report = nujijushi::tg::publish::flush_channel(&h.state, channel.id, None)
        .await
        .unwrap();
    assert_eq!(report.describe(), "1 published · 0 skipped");
    assert_eq!(h.mock.send_count(), 3);
    assert_eq!(h.queue_state(&channel).await[1].0, QueueState::Unknown);
}

#[tokio::test]
async fn flush_skips_a_post_with_an_active_gallery_edit_and_publishes_the_next() {
    let h = harness(MockTransport::new());
    let channel = h.add_channel(NsfwPolicy::Allow).await;
    let edited = h.add_post("edited", 1, true, &[], Rating::Sfw).await;
    h.queue(edited, &channel).await;
    let normal = h.add_post("normal", 1, false, &[], Rating::Sfw).await;
    h.queue(normal, &channel).await;

    let (media_id, version) = h
        .state
        .db
        .with(|conn| -> nujijushi::error::Result<(i64, String)> {
            let post = nujijushi::db::posts::get(conn, edited)?;
            let version = nujijushi::db::media_merges::current_revision(conn, edited)?;
            Ok((post.media[0].id, version))
        })
        .unwrap();
    let job_id = nujijushi::jobs::create_compress_video_job(&h.state, edited, media_id, version)
        .await
        .unwrap()
        .unwrap();

    let report = nujijushi::tg::publish::flush_channel(&h.state, channel.id, None)
        .await
        .unwrap();
    assert_eq!(report.describe(), "1 published · 1 skipped");
    assert_eq!(h.mock.send_count(), 1);
    let states = h.queue_state(&channel).await;
    assert_eq!(
        states[0].0,
        QueueState::Queued,
        "the edited post keeps its queue seat and lease state"
    );
    assert_eq!(states[1].0, QueueState::Sent);

    // An explicit publish treats the same active edit as a normal skip.
    let queue_id = queue_id_for(&h, &channel, edited).await;
    let outcome = nujijushi::tg::publish::publish_item(&h.state, queue_id, false)
        .await
        .unwrap();
    assert!(
        matches!(outcome, PublishOutcome::AllSkipped(_)),
        "the active edit is not a flush-stopping error: {outcome:?}"
    );
    assert_eq!(h.mock.send_count(), 1);

    // Once the gallery edit finishes, the still-queued post publishes normally.
    h.state
        .db
        .call(move |conn| nujijushi::db::jobs::set_state(conn, job_id, "done", Some("fitted")))
        .await
        .unwrap();
    let outcome = nujijushi::tg::publish::publish_item(&h.state, queue_id, false)
        .await
        .unwrap();
    assert!(
        matches!(outcome, PublishOutcome::Published { .. }),
        "the edit no longer blocks publishing: {outcome:?}"
    );
    assert_eq!(h.mock.send_count(), 2);
}

#[tokio::test]
async fn publish_item_ignores_the_schedule_but_respects_policy() {
    let harness = harness(MockTransport::new());
    let mut channel = harness.add_channel(NsfwPolicy::Allow).await;
    // far in the future: the scheduler would never pick anything right now
    channel.next_due_at = Some(chrono::Utc::now() + chrono::Duration::days(3));
    // a tag this channel refuses, so the policy gate is what stops that post
    channel.blocked_tags = "explicit_content".into();
    harness
        .state
        .db
        .call({
            let channel = channel.clone();
            move |conn| nujijushi::db::channels::update(conn, &channel)
        })
        .await
        .unwrap();

    let vetoed = harness
        .add_post("bad", 1, false, &["explicit_content"], Rating::Sfw)
        .await;
    // queued by hand: enqueue_checked would already have refused it
    let channel_id = channel.id;
    harness
        .state
        .db
        .call(move |conn| nujijushi::db::queue::enqueue(conn, vetoed, channel_id, 0))
        .await
        .unwrap();
    let queue_id = queue_id_for(&harness, &channel, vetoed).await;
    let outcome = nujijushi::tg::publish::publish_item(&harness.state, queue_id, false)
        .await
        .unwrap();
    assert!(
        matches!(outcome, PublishOutcome::AllSkipped(_)),
        "channel policy still applies: {outcome:?}"
    );
    assert_eq!(harness.mock.send_count(), 0);

    // a policy-clean post goes out even though the channel is not due
    let clean = harness
        .add_post("ok", 1, false, &["original"], Rating::Sfw)
        .await;
    harness.queue(clean, &channel).await;
    let queue_id = queue_id_for(&harness, &channel, clean).await;
    let outcome = nujijushi::tg::publish::publish_item(&harness.state, queue_id, false)
        .await
        .unwrap();
    assert!(
        matches!(outcome, PublishOutcome::Published { .. }),
        "manual publish ignores the schedule: {outcome:?}"
    );
    assert_eq!(harness.mock.send_count(), 1);

    // and a successful slot advances next_due_at like a scheduled one
    let channel_id = channel.id;
    let stored = harness
        .state
        .db
        .call(move |conn| nujijushi::db::channels::get(conn, channel_id))
        .await
        .unwrap();
    assert!(stored.next_due_at.is_some());
    assert!(
        stored.next_due_at.unwrap() < chrono::Utc::now() + chrono::Duration::days(2),
        "next slot was recomputed"
    );
}

/// A page full of vetoes must not starve the slot: the run has to look further
/// than the first batch of queued rows before giving up.
#[tokio::test]
async fn a_slot_reaches_past_a_full_page_of_vetoed_posts() {
    let harness = harness(MockTransport::new());
    let channel = harness.add_channel(NsfwPolicy::Allow).await;

    let mut vetoed = Vec::new();
    for index in 0..60 {
        let post = harness
            .add_post(&format!("veto-{index}"), 1, false, &["art"], Rating::Sfw)
            .await;
        nujijushi::queue::enqueue_checked(&harness.state, &channel, post, 0)
            .await
            .unwrap();
        vetoed.push(post);
    }
    // negative priority sorts it behind the whole page of vetoes
    let keeper = harness
        .add_post("keeper", 1, false, &["art"], Rating::Sfw)
        .await;
    nujijushi::queue::enqueue_checked(&harness.state, &channel, keeper, -1)
        .await
        .unwrap();

    harness
        .state
        .db
        .call(move |conn| {
            for id in vetoed {
                nujijushi::db::posts::set_state(conn, id, PostState::Rejected)?;
            }
            Ok(())
        })
        .await
        .unwrap();

    let outcome = publish_channel(&harness.state, &channel, false, true)
        .await
        .unwrap();
    match outcome {
        PublishOutcome::Published { post_id, .. } => assert_eq!(post_id, keeper),
        other => panic!("expected the 61st post to publish, got {other:?}"),
    }
    assert_eq!(harness.mock.send_count(), 1);
}

#[tokio::test]
async fn shuffled_queue_mixes_linked_artists_in_projection_sends_and_flush() {
    use nujijushi::db::{channels, posts, queue};
    use nujijushi::tg::publish::{flush_channel, project_queue};

    let h = harness(MockTransport::new());
    let mut channel = h.add_channel(NsfwPolicy::Allow).await;
    channel.shuffle_queue = true;
    channel.artist_cooldown = 0;
    let mut ids = Vec::new();
    for label in ["pinned", "a1", "a2", "a3", "rejected", "b1", "b2"] {
        let post = h.add_post(label, 1, false, &[], Rating::Sfw).await;
        h.queue(post, &channel).await;
        ids.push(post);
    }
    let [pinned, a1, a2, a3, rejected, b1, b2] = ids.try_into().unwrap();
    let pinned_queue = queue_id_for(&h, &channel, pinned).await;
    h.state
        .db
        .with(|conn| {
            channels::update(conn, &channel)?;
            queue::set_pinned(conn, pinned_queue, true)?;
            posts::set_state(conn, rejected, PostState::Rejected)?;
            let group = conn
                .insert_returning_id("INSERT INTO artist_groups DEFAULT VALUES RETURNING id", [])?;
            for post in [pinned, a1, a2, a3] {
                conn.execute(
                    "INSERT INTO artist_group_members (group_id, author_id)
                     SELECT ?1, author_id FROM posts WHERE id = ?2",
                    [group, post],
                )?;
            }
            conn.execute(
                "UPDATE posts SET author_id = (SELECT author_id FROM posts WHERE id = ?1)
                 WHERE id = ?2",
                [b1, b2],
            )?;
            Ok(())
        })
        .unwrap();

    let order: Vec<_> = project_queue(&h.state, &channel, 10)
        .await
        .unwrap()
        .into_iter()
        .map(|item| item.post_id)
        .collect();
    assert_eq!(order, [pinned, b1, a1, b2, a2, a3]);
    assert_eq!(h.mock.send_count(), 0);

    for expected in [pinned, b1] {
        let outcome = publish_channel(&h.state, &channel, false, true)
            .await
            .unwrap();
        assert!(
            matches!(outcome, PublishOutcome::Published { post_id, .. } if post_id == expected)
        );
    }
    let result = flush_channel(&h.state, channel.id, None).await.unwrap();
    assert_eq!(result.describe(), "4 published · 0 skipped");
    let delivered: Vec<i64> = h
        .state
        .db
        .with(|conn| {
            conn.prepare("SELECT post_id FROM sends WHERE ok = 1 ORDER BY id")?
                .query_map([], |row| row.get(0))?
                .collect()
        })
        .unwrap();
    assert_eq!(delivered, order);
    assert_eq!(h.queue_state(&channel).await[4].0, QueueState::Skipped);
}

/// The projection is the plan: order from the selection, times from the
/// scheduler. A 30-minute channel with no jitter puts three posts exactly 30
/// minutes apart, starting now — and reading it must not send or mark anything.
#[tokio::test]
async fn the_projection_says_when_each_queued_post_would_go_out() {
    let harness = harness(MockTransport::new());
    let channel = harness.add_channel(NsfwPolicy::Allow).await;
    for label in ["1", "2", "3"] {
        let post_id = harness
            .add_post(label, 1, false, &["original"], Rating::Sfw)
            .await;
        harness.queue(post_id, &channel).await;
    }

    let plan = nujijushi::tg::publish::project_queue(&harness.state, &channel, 10)
        .await
        .unwrap();
    assert_eq!(plan.len(), 3, "every queued item is projected");
    let now = chrono::Utc::now();
    assert!(
        (plan[0].slot - now).num_minutes().abs() <= 1,
        "a due channel starts now: {:?}",
        plan[0].slot
    );
    for pair in plan.windows(2) {
        assert_eq!(
            (pair[1].slot - pair[0].slot).num_minutes(),
            30,
            "one slot every 30 minutes"
        );
    }
    assert_eq!(harness.mock.send_count(), 0, "a projection never sends");
    let states = harness.queue_state(&channel).await;
    assert!(
        states.iter().all(|(state, _)| *state == QueueState::Queued),
        "and never marks anything"
    );
}

#[tokio::test]
async fn adaptive_pacing_uses_the_remaining_queue_for_the_next_slot() {
    let harness = harness(MockTransport::new());
    let mut channel = harness.add_channel(NsfwPolicy::Allow).await;
    channel.interval_minutes = 480; // 1439 active minutes / 480 = 2 posts is a normal day
    channel.adaptive_pacing = true;
    let channel_for_db = channel.clone();
    harness
        .state
        .db
        .call(move |conn| nujijushi::db::channels::update(conn, &channel_for_db))
        .await
        .unwrap();
    for label in ["1", "2", "3", "4"] {
        let post_id = harness
            .add_post(label, 1, false, &["original"], Rating::Sfw)
            .await;
        harness.queue(post_id, &channel).await;
    }

    let projected = nujijushi::tg::publish::project_queue(&harness.state, &channel, 10)
        .await
        .unwrap();
    assert_eq!(projected.len(), 4);
    let gaps: Vec<_> = projected
        .windows(2)
        .map(|pair| (pair[1].slot - pair[0].slot).num_minutes())
        .collect();
    assert!(
        gaps.windows(2).all(|pair| pair[1] > pair[0]) && gaps[0] < 480 && gaps[2] > 480,
        "the projection slows down as each slot consumes one post: {gaps:?}"
    );

    let channel_id = channel.id;
    let mut stored = channel;
    for (remaining, expected_minutes) in [(3, 320), (2, 480), (1, 960)] {
        let outcome = publish_channel(&harness.state, &stored, false, true)
            .await
            .unwrap();
        assert!(matches!(outcome, PublishOutcome::Published { .. }));
        stored = harness
            .state
            .db
            .call(move |conn| nujijushi::db::channels::get(conn, channel_id))
            .await
            .unwrap();
        let sent_at = stored.last_sent_at.unwrap();
        assert_eq!(
            nujijushi::queue::scheduler::paced_interval_minutes(&stored, remaining),
            expected_minutes,
            "the interval follows the depth of the remaining queue"
        );
        assert_eq!(
            stored.next_due_at,
            Some(nujijushi::queue::scheduler::next_due(
                &stored, sent_at, 0, remaining
            )),
            "the send records the adaptive next slot"
        );
    }
}

/// A paused channel has no ETA at all: nothing would go out.
#[tokio::test]
async fn a_paused_channel_projects_nothing() {
    let harness = harness(MockTransport::new());
    let mut channel = harness.add_channel(NsfwPolicy::Allow).await;
    channel.paused = true;
    let post_id = harness
        .add_post("1", 1, false, &["original"], Rating::Sfw)
        .await;
    harness.queue(post_id, &channel).await;
    let plan = nujijushi::tg::publish::project_queue(&harness.state, &channel, 10)
        .await
        .unwrap();
    assert!(plan.is_empty());
}

#[tokio::test]
async fn balanced_queue_puts_pinned_first_then_avoids_last_artist_and_falls_back() {
    use nujijushi::db::{channels, queue};
    use nujijushi::tg::publish::{preview_channel, project_queue};

    let h = harness(MockTransport::new());
    let mut channel = h.add_channel(NsfwPolicy::Allow).await;
    channel.balance_queue = true;
    channel.artist_cooldown = 0;
    let stored_channel = channel.clone();
    h.state
        .db
        .call(move |conn| channels::update(conn, &stored_channel))
        .await
        .unwrap();

    let seed_post = h
        .add_post("seed", 1, false, &["original"], Rating::Sfw)
        .await;
    h.queue(seed_post, &channel).await;
    let first = publish_channel(&h.state, &channel, false, true)
        .await
        .unwrap();
    assert!(matches!(first, PublishOutcome::Published { post_id, .. } if post_id == seed_post));

    let pin = h
        .add_post("pin", 1, false, &["original"], Rating::Sfw)
        .await;
    let a2 = h.add_post("a2", 1, false, &["sunset"], Rating::Sfw).await;
    let b1 = h.add_post("b1", 1, false, &["forest"], Rating::Sfw).await;
    // Pin and a2 belong to the artist who just sent; b1 is another artist.
    let same_author = vec![pin, a2];
    h.state
        .db
        .call(move |conn| {
            for id in same_author {
                conn.execute(
                    "UPDATE posts SET author_id = (SELECT author_id FROM posts WHERE id = ?1)
                     WHERE id = ?2",
                    [seed_post, id],
                )?;
            }
            Ok(())
        })
        .await
        .unwrap();
    for post in [pin, a2, b1] {
        h.queue(post, &channel).await;
    }
    let pin_queue = queue_id_for(&h, &channel, pin).await;
    let a2_queue = queue_id_for(&h, &channel, a2).await;
    h.state
        .db
        .with(|conn| {
            queue::set_pinned(conn, pin_queue, true)?;
            queue::set_priority(conn, a2_queue, 100)?;
            Ok(())
        })
        .unwrap();

    let projected: Vec<i64> = project_queue(&h.state, &channel, 10)
        .await
        .unwrap()
        .into_iter()
        .map(|item| item.post_id)
        .collect();
    assert_eq!(
        projected,
        vec![pin, b1, a2],
        "pinned first, then the other artist, then the fallback"
    );
    let previews = preview_channel(&h.state, &channel, 3).await.unwrap();
    assert_eq!(
        previews.iter().map(|item| item.post_id).collect::<Vec<_>>(),
        projected
    );

    for expected in [pin, b1, a2] {
        let outcome = publish_channel(&h.state, &channel, false, true)
            .await
            .unwrap();
        assert!(
            matches!(outcome, PublishOutcome::Published { post_id, .. } if post_id == expected),
            "expected post {expected}, got {outcome:?}"
        );
    }
    let sent = h
        .queue_state(&channel)
        .await
        .iter()
        .filter(|(state, _)| *state == QueueState::Sent)
        .count();
    assert_eq!(sent, 4);
}

#[tokio::test]
async fn balanced_queue_preview_uses_rarity_weighted_tags_and_stays_seeded() {
    use nujijushi::db::{channels, media_merges, queue as queue_db};
    use nujijushi::queue::{Candidate, Selection};
    use nujijushi::tg::publish::project_queue;

    let h = harness(MockTransport::new());
    let mut channel = h.add_channel(NsfwPolicy::Allow).await;
    channel.balance_queue = true;
    channel.shuffle_queue = true; // balance wins when both switches are on
    channel.artist_cooldown = 0;
    let stored_channel = channel.clone();
    h.state
        .db
        .call(move |conn| channels::update(conn, &stored_channel))
        .await
        .unwrap();

    let seed_post = h
        .add_post("seed", 1, false, &["original", "sunset"], Rating::Sfw)
        .await;
    h.queue(seed_post, &channel).await;
    let first = publish_channel(&h.state, &channel, false, true)
        .await
        .unwrap();
    assert!(matches!(first, PublishOutcome::Published { post_id, .. } if post_id == seed_post));

    let mut ids = Vec::new();
    for label in ["ubiq", "distinct", "fresh", "old", "hot"] {
        let tags: &[&str] = match label {
            "ubiq" => &["original", "landscape"],
            "distinct" => &["sunset"],
            "fresh" => &["forest"],
            "old" => &["ocean"],
            "hot" => &["original"],
            _ => &[],
        };
        let post = h.add_post(label, 1, false, tags, Rating::Sfw).await;
        h.queue(post, &channel).await;
        ids.push(post);
        let queue_id = queue_id_for(&h, &channel, post).await;
        let priority = match label {
            "hot" => 50,
            "ubiq" | "distinct" => 5,
            _ => 0,
        };
        h.state
            .db
            .call(move |conn| {
                queue_db::set_priority(conn, queue_id, priority)?;
                Ok(())
            })
            .await
            .unwrap();
    }
    let fresh_queue = queue_id_for(&h, &channel, ids[2]).await;
    let old_queue = queue_id_for(&h, &channel, ids[3]).await;
    let fresh_at = (chrono::Utc::now() - chrono::Duration::days(10)).to_rfc3339();
    let old_at = (chrono::Utc::now() - chrono::Duration::days(5)).to_rfc3339();
    h.state
        .db
        .with(|conn| {
            conn.execute(
                "UPDATE queue SET added_at = ?1 WHERE id = ?2",
                nujijushi::params![fresh_at, fresh_queue],
            )?;
            conn.execute(
                "UPDATE queue SET added_at = ?1 WHERE id = ?2",
                nujijushi::params![old_at, old_queue],
            )?;
            Ok(())
        })
        .unwrap();

    let queue_items = h
        .state
        .db
        .with(|conn| queue_db::list(conn, channel.id, &[QueueState::Queued], 200))
        .unwrap();
    let post_ids: Vec<i64> = queue_items.iter().map(|item| item.post_id).collect();
    let posts = h
        .state
        .db
        .with(|conn| media_merges::outgoing_posts(conn, &post_ids))
        .unwrap();
    let (recent_authors, recent_tags) = h
        .state
        .db
        .with(|conn| {
            Ok((
                queue_db::recent_authors(conn, channel.id, 1)?,
                queue_db::recent_tags(conn, channel.id, 3)?,
            ))
        })
        .unwrap();
    let snapshot: Vec<Candidate> = queue_items
        .iter()
        .map(|item| {
            let post = &posts[&item.post_id];
            Candidate {
                queue_id: item.id,
                post_id: item.post_id,
                author_id: post.author.as_ref().map(|author| author.id),
                tags: post.tags.clone(),
                priority: item.priority,
                pinned: item.pinned,
                added_at: item.added_at,
            }
        })
        .collect();
    let seed = channel.id as u64 ^ 0x5eed;
    let balanced = Selection::default()
        .with_cooldown(0)
        .with_balanced(true)
        .with_history(recent_authors.clone(), recent_tags.clone())
        .simulate(&snapshot, seed, snapshot.len());
    let legacy = Selection::default()
        .with_cooldown(0)
        .with_balanced(false)
        .with_history(recent_authors, recent_tags)
        .simulate(&snapshot, seed, snapshot.len());
    let actual: Vec<i64> = project_queue(&h.state, &channel, 20)
        .await
        .unwrap()
        .into_iter()
        .map(|item| item.queue_id)
        .collect();
    assert_ne!(
        balanced, legacy,
        "fixture must distinguish balanced from legacy selection"
    );
    assert_eq!(actual, balanced);
}

#[tokio::test]
async fn balanced_flush_keeps_pinned_first_and_alternates_artists_with_fallback() {
    use nujijushi::db::{channels, queue as queue_db};
    use nujijushi::tg::publish::flush_channel;

    let h = harness(MockTransport::new());
    let mut channel = h.add_channel(NsfwPolicy::Allow).await;
    channel.balance_queue = true;
    channel.shuffle_queue = true; // balance wins
    let stored_channel = channel.clone();
    h.state
        .db
        .call(move |conn| channels::update(conn, &stored_channel))
        .await
        .unwrap();

    let a_pin = h
        .add_post("a-pin", 1, false, &["original"], Rating::Sfw)
        .await;
    let a1 = h.add_post("a1", 1, false, &["sunset"], Rating::Sfw).await;
    let a2 = h.add_post("a2", 1, false, &["original"], Rating::Sfw).await;
    let b1 = h.add_post("b1", 1, false, &["forest"], Rating::Sfw).await;
    let b2 = h.add_post("b2", 1, false, &["ocean"], Rating::Sfw).await;
    for (keeper, group) in [(a_pin, vec![a_pin, a1, a2]), (b1, vec![b1, b2])] {
        h.state
            .db
            .call(move |conn| {
                for id in group {
                    conn.execute(
                        "UPDATE posts SET author_id = (SELECT author_id FROM posts WHERE id = ?1)
                         WHERE id = ?2",
                        [keeper, id],
                    )?;
                }
                Ok(())
            })
            .await
            .unwrap();
    }
    for post in [a_pin, a1, a2, b1, b2] {
        h.queue(post, &channel).await;
    }
    let pin_queue = queue_id_for(&h, &channel, a_pin).await;
    h.state
        .db
        .with(|conn| queue_db::set_pinned(conn, pin_queue, true))
        .unwrap();

    let report = flush_channel(&h.state, channel.id, None).await.unwrap();
    assert_eq!(report.describe(), "5 published · 0 skipped");
    let delivered: Vec<i64> = h
        .state
        .db
        .with(|conn| {
            conn.prepare("SELECT post_id FROM sends WHERE ok = 1 ORDER BY id")?
                .query_map([], |row| row.get(0))?
                .collect()
        })
        .unwrap();
    assert_eq!(delivered[0], a_pin, "pinned post goes first");
    assert_eq!(delivered.len(), 5);
    let author_of = |post: i64| if post == b1 || post == b2 { 2 } else { 1 };
    for pair in delivered[1..].windows(2) {
        assert_ne!(
            author_of(pair[0]),
            author_of(pair[1]),
            "balanced flush alternates artists where possible: {delivered:?}"
        );
    }
}

async fn add_media_post(harness: &Harness, label: &str, specs: &[(u32, u32, bool)]) -> i64 {
    let mut post = NormalizedPost::new("pixiv", label);
    post.url = Some(format!("https://www.pixiv.net/artworks/{label}"));
    post.title = Some(format!("Artwork {label}"));
    post.rating = Rating::Sfw;
    post.tags = vec!["original".into()];
    post.author = Some(PostAuthor {
        source_id: format!("artist-{label}"),
        name: Some("Test Artist".into()),
        handle: Some("tester".into()),
        url: None,
    });
    let media: Vec<NewMedia> = specs
        .iter()
        .enumerate()
        .map(|(index, (width, height, is_video))| {
            let ext = if *is_video { "mp4" } else { "png" };
            let bytes = format!("{label}-{index}").into_bytes();
            let ingested = harness.state.blobs.ingest_bytes(&bytes, ext).unwrap();
            NewMedia {
                blob_hash: ingested.hash,
                ext: ext.into(),
                mime: None,
                width: Some(*width),
                height: Some(*height),
                bytes: ingested.bytes,
                is_video: *is_video,
                poster_hash: None,
                sensitive: false,
                meta_json: None,
            }
        })
        .collect();
    let (post_id, _) = harness
        .state
        .db
        .call(move |conn| nujijushi::db::posts::upsert(conn, &post, &media))
        .await
        .unwrap();
    post_id
}

#[tokio::test]
async fn auto_cover_orders_plans_previews_and_sends_but_respects_manual_order() {
    use nujijushi::db::{channels, media_merges, mirrors, posts};
    use nujijushi::media::cover;
    use nujijushi::tg::publish::{preview_channel, preview_template};

    let h = harness(MockTransport::new());
    let mut channel = h.add_channel(NsfwPolicy::Allow).await;
    channel.auto_cover = true;
    let stored_channel = channel.clone();
    h.state
        .db
        .call(move |conn| channels::update(conn, &stored_channel))
        .await
        .unwrap();

    // 0 portrait, 1 landscape, 2 video, 3 large landscape, 4 square
    let specs = [
        (600, 900, false),
        (800, 600, false),
        (4000, 3000, true),
        (1600, 1200, false),
        (1000, 1000, false),
    ];
    let post = add_media_post(&h, "cover", &specs).await;
    h.queue(post, &channel).await;
    let queue_id = queue_id_for(&h, &channel, post).await;
    let original = h.state.db.with(|conn| posts::get(conn, post)).unwrap();
    let expected_media = cover::sort_media(&original.media);
    let expected_paths: Vec<_> = expected_media
        .iter()
        .map(|media| h.state.blobs.path_for(&media.blob_hash, &media.ext))
        .collect();
    let expected_hashes: Vec<_> = expected_media
        .iter()
        .map(|media| media.blob_hash.clone())
        .collect();

    let revision = h
        .state
        .db
        .with(|conn| media_merges::current_revision(conn, post))
        .unwrap();
    h.state
        .db
        .with(|conn| mirrors::enqueue(conn, post, "local"))
        .unwrap();
    let mirror_rows = |post_id: i64| -> Vec<(String, String, String, i64)> {
        h.state
            .db
            .with(|conn| {
                conn.prepare(
                    "SELECT sink, state, updated_at, attempts FROM mirrors
                     WHERE post_id = ?1 ORDER BY sink",
                )?
                .query_map([post_id], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
                })?
                .collect::<Result<Vec<_>, _>>()
            })
            .unwrap()
    };
    let archive_before: Vec<_> = original
        .media
        .iter()
        .map(|media| (media.id, media.blob_hash.clone()))
        .collect();
    let mirrors_before = mirror_rows(post);

    let outcome = nujijushi::tg::publish::publish_item(&h.state, queue_id, true)
        .await
        .unwrap();
    let plan = match outcome {
        PublishOutcome::DryRun(plan) => plan,
        other => panic!("expected dry run, got {other:?}"),
    };
    let planned_paths: Vec<_> = plan
        .messages
        .iter()
        .flat_map(|message| message.media.iter().map(|media| media.path.clone()))
        .collect();
    assert_eq!(planned_paths, expected_paths);
    assert_eq!(
        plan.post
            .media
            .iter()
            .map(|media| media.blob_hash.clone())
            .collect::<Vec<_>>(),
        expected_hashes
    );

    let preview = preview_channel(&h.state, &channel, 1).await.unwrap();
    assert_eq!(preview[0].thumbs, expected_hashes[..4].to_vec());
    let template = preview_template(&h.state, &channel).await.unwrap();
    assert!(template.queued);
    assert_eq!(template.messages, plan.messages.len());

    assert_eq!(
        h.state
            .db
            .with(|conn| media_merges::current_revision(conn, post))
            .unwrap(),
        revision,
        "auto cover leaves the gallery revision unchanged"
    );
    assert!(
        !h.state
            .db
            .with(|conn| media_merges::has_gallery_order(conn, post))
            .unwrap()
    );
    let after_media = h.state.db.with(|conn| posts::get(conn, post)).unwrap();
    assert_eq!(
        after_media
            .media
            .iter()
            .map(|media| (media.id, media.blob_hash.clone()))
            .collect::<Vec<_>>(),
        archive_before
    );
    assert_eq!(mirror_rows(post), mirrors_before);

    let published = publish_channel(&h.state, &channel, false, true)
        .await
        .unwrap();
    assert!(matches!(published, PublishOutcome::Published { post_id, .. } if post_id == post));
    let sent_paths: Vec<_> = h
        .mock
        .sends()
        .iter()
        .flat_map(|send| send.media.iter().map(|media| media.path.clone()))
        .collect();
    assert_eq!(sent_paths, expected_paths);
    assert_eq!(
        h.state
            .db
            .with(|conn| media_merges::current_revision(conn, post))
            .unwrap(),
        revision
    );
    assert_eq!(mirror_rows(post), mirrors_before);

    // A saved manual gallery order always wins over automatic cover ordering.
    let manual_post = add_media_post(&h, "manual", &specs).await;
    h.queue(manual_post, &channel).await;
    let manual_queue = queue_id_for(&h, &channel, manual_post).await;
    let manual_original = h
        .state
        .db
        .with(|conn| posts::get(conn, manual_post))
        .unwrap();
    let manual_order: Vec<i64> = manual_original
        .media
        .iter()
        .rev()
        .map(|media| media.id)
        .collect();
    let manual_version = h
        .state
        .db
        .with(|conn| media_merges::current_revision(conn, manual_post))
        .unwrap();
    h.state
        .db
        .with(|conn| media_merges::reorder(conn, manual_post, &manual_order, &manual_version))
        .unwrap();
    assert!(
        h.state
            .db
            .with(|conn| media_merges::has_gallery_order(conn, manual_post))
            .unwrap()
    );
    let manual_sorted = h
        .state
        .db
        .with(|conn| posts::get(conn, manual_post))
        .unwrap()
        .media;
    let manual_paths: Vec<_> = manual_sorted
        .iter()
        .map(|media| h.state.blobs.path_for(&media.blob_hash, &media.ext))
        .collect();
    let manual_hashes: Vec<_> = manual_sorted
        .iter()
        .map(|media| media.blob_hash.clone())
        .collect();
    let manual_revision = h
        .state
        .db
        .with(|conn| media_merges::current_revision(conn, manual_post))
        .unwrap();
    let manual_mirrors = mirror_rows(manual_post);

    let manual_outcome = nujijushi::tg::publish::publish_item(&h.state, manual_queue, true)
        .await
        .unwrap();
    let manual_plan = match manual_outcome {
        PublishOutcome::DryRun(plan) => plan,
        other => panic!("expected dry run, got {other:?}"),
    };
    let manual_planned: Vec<_> = manual_plan
        .messages
        .iter()
        .flat_map(|message| message.media.iter().map(|media| media.path.clone()))
        .collect();
    assert_eq!(manual_planned, manual_paths, "manual order wins");
    assert_ne!(manual_planned, expected_paths);
    let manual_preview = preview_channel(&h.state, &channel, 1).await.unwrap();
    assert_eq!(manual_preview[0].thumbs, manual_hashes[..4].to_vec());
    let sent_before = h.mock.sends().len();
    let manual_sent = nujijushi::tg::publish::publish_item(&h.state, manual_queue, false)
        .await
        .unwrap();
    assert!(
        matches!(manual_sent, PublishOutcome::Published { post_id, .. } if post_id == manual_post)
    );
    let manual_sent_paths: Vec<_> = h.mock.sends()[sent_before..]
        .iter()
        .flat_map(|send| send.media.iter().map(|media| media.path.clone()))
        .collect();
    assert_eq!(manual_sent_paths, manual_paths);
    assert_eq!(
        h.state
            .db
            .with(|conn| media_merges::current_revision(conn, manual_post))
            .unwrap(),
        manual_revision
    );
    assert_eq!(mirror_rows(manual_post), manual_mirrors);
}
