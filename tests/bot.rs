//! Bot interface: access control, commands, discovery and Telegram-post ingest.
//! Everything runs against the mock transport, so no network and no real token.

use std::sync::Arc;

use nujijushi::bot::Bot;
use nujijushi::config::Config;
use nujijushi::db::posts::NewMedia;
use nujijushi::model::{Channel, NsfwPolicy, QueueState, Rating};
use nujijushi::source::{NormalizedPost, PostAuthor};
use nujijushi::state::AppState;
use nujijushi::tg::mock::MockTransport;
use nujijushi::tg::{
    BotFile, BotMessage, ChatInfo, CopiedMessage, FileKind, ForwardOrigin, MemberChange, TgError,
    Transport, UpdateKind,
};

const ADMIN: i64 = 1;
const GUEST: i64 = 99;

struct Harness {
    _dir: tempfile::TempDir,
    state: AppState,
    mock: Arc<MockTransport>,
}

fn harness(mock: MockTransport, config: &str) -> Harness {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("config.toml"), config).unwrap();
    let cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
    let mock = Arc::new(mock);
    let transport: Arc<dyn Transport> = mock.clone();
    let state = AppState::open(cfg, Some(transport)).unwrap();
    Harness {
        _dir: dir,
        state,
        mock,
    }
}

const OPEN_CONFIG: &str = r#"
[telegram]
bot_token = "1:test"
[access]
admins = [1]
public = true
allow_import = true
allow_browse = true
allow_queue = true
allow_publish = true
allow_curate = true
import_quota_per_day = 20
"#;

fn user(id: i64) -> nujijushi::tg::BotUser {
    nujijushi::tg::BotUser {
        id,
        username: Some(format!("user{id}")),
        first_name: Some("Test".into()),
        is_bot: false,
    }
}

fn private_message(from: i64, id: i32, body: &str) -> BotMessage {
    BotMessage {
        chat_id: from,
        chat_is_private: true,
        message_id: id,
        from: Some(user(from)),
        text: Some(body.to_string()),
        caption: None,
        files: Vec::new(),
        media_group_id: None,
        forward_origin: None,
    }
}

fn photo(file_id: &str) -> BotFile {
    BotFile {
        file_id: file_id.to_string(),
        size: 1024,
        kind: FileKind::Photo,
        mime: Some("image/jpeg".into()),
    }
}

/// Directories left behind by the forwarded-media importer.
fn forwarding_staging_dirs(harness: &Harness) -> Vec<std::path::PathBuf> {
    std::fs::read_dir(harness.state.cfg.staging_dir())
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("tg-"))
        })
        .collect()
}

impl Harness {
    async fn send(&self, message: BotMessage) {
        let bot = Bot::new(&self.state).await.unwrap();
        bot.handle(nujijushi::tg::BotUpdate {
            id: 1,
            kind: UpdateKind::Message(message),
        })
        .await
        .unwrap();
    }

    async fn send_update(&self, kind: UpdateKind) {
        let bot = Bot::new(&self.state).await.unwrap();
        bot.handle(nujijushi::tg::BotUpdate { id: 1, kind })
            .await
            .unwrap();
    }

    fn last_text(&self) -> String {
        self.mock.last_text().unwrap_or_default()
    }

    fn command_names(&self, id: i64) -> Vec<&'static str> {
        self.mock
            .command_menu(Some(id))
            .unwrap()
            .into_iter()
            .map(|(name, _)| name)
            .collect()
    }

    async fn job(&self) -> Option<nujijushi::db::jobs::Job> {
        let jobs = self
            .state
            .db
            .call(|conn| nujijushi::db::jobs::list(conn, 5))
            .await
            .unwrap();
        jobs.into_iter().next()
    }

    async fn job_count(&self) -> usize {
        self.state
            .db
            .call(|conn| nujijushi::db::jobs::list(conn, 20))
            .await
            .unwrap()
            .len()
    }

    async fn claim_next_job(&self) -> nujijushi::db::jobs::Job {
        self.state
            .db
            .call(|conn| nujijushi::db::jobs::claim_pending(conn, 1))
            .await
            .unwrap()
            .pop()
            .expect("a pending job")
    }

    async fn add_channel(&self, alias: &str, policy: NsfwPolicy) -> Channel {
        let mut channel = Channel::new("Test Channel", "@test_channel");
        channel.alias = alias.into();
        channel.nsfw_policy = policy;
        channel.active_from = "00:00".into();
        channel.active_to = "23:59".into();
        channel.tz = "UTC".into();
        channel.jitter_secs = 0;
        let to_insert = channel.clone();
        let id = self
            .state
            .db
            .call(move |conn| nujijushi::db::channels::insert(conn, &to_insert))
            .await
            .unwrap();
        let mut stored = channel;
        stored.id = id;
        stored
    }

    async fn add_post(&self, label: &str, media: usize, tags: &[&str]) -> i64 {
        let mut post = NormalizedPost::new("pixiv", label);
        post.title = Some(format!("Artwork {label}"));
        post.description = Some("A test description.".into());
        post.rating = Rating::Sfw;
        post.tags = tags.iter().map(|t| t.to_string()).collect();
        post.author = Some(PostAuthor {
            source_id: format!("artist-{label}"),
            name: Some("Test Artist".into()),
            handle: None,
            url: None,
        });
        let media: Vec<NewMedia> = (0..media)
            .map(|index| {
                // the publish plan checks that every file exists on disk, so
                // the fixture stages real blobs like an import would
                let bytes = format!("{label}-{index}").into_bytes();
                let ingested = self.state.blobs.ingest_bytes(&bytes, "png").unwrap();
                NewMedia {
                    blob_hash: ingested.hash,
                    ext: "png".into(),
                    mime: None,
                    width: Some(800),
                    height: Some(600),
                    bytes: ingested.bytes,
                    is_video: false,
                    poster_hash: None,
                    sensitive: false,
                    meta_json: None,
                }
            })
            .collect();
        let (post_id, _) = self
            .state
            .db
            .call(move |conn| nujijushi::db::posts::upsert(conn, &post, &media))
            .await
            .unwrap();
        post_id
    }
}

#[tokio::test]
async fn reputation_reviews_and_queueing_use_admin_permissions() {
    use nujijushi::db::{posts, reputation, users};
    use nujijushi::model::PostState;

    let h = harness(
        MockTransport::new(),
        &format!("{OPEN_CONFIG}\n[bot]\nguest_reputation = true"),
    );
    h.send(private_message(GUEST, 1, "/whoami")).await;
    assert!(h.last_text().contains("Reputation: 0"));
    let post = h.add_post("5", 1, &["original"]).await;
    h.state
        .db
        .call(move |conn| reputation::register_new(conn, post, GUEST))
        .await
        .unwrap();
    let channel = h.add_channel("main", NsfwPolicy::Reject).await;

    h.send(private_message(GUEST, 2, &format!("/approve {post}")))
        .await;
    assert!(h.last_text().contains("only an admin"));
    h.send(private_message(GUEST, 3, &format!("/push main {post}")))
        .await;
    assert!(h.last_text().contains("approve the post first"));
    h.state
        .db
        .call(move |conn| posts::set_rating(conn, post, Rating::Explicit))
        .await
        .unwrap();
    h.send(private_message(ADMIN, 4, &format!("/push main {post}")))
        .await;
    assert!(h.last_text().contains("skipped"));
    assert_eq!(
        h.state
            .db
            .with(|conn| Ok(posts::get(conn, post)?.state))
            .unwrap(),
        PostState::New
    );
    assert_eq!(
        h.state
            .db
            .with(|conn| reputation::balance(conn, GUEST))
            .unwrap(),
        0
    );

    h.state
        .db
        .call(move |conn| posts::set_rating(conn, post, Rating::Sfw))
        .await
        .unwrap();
    h.send(private_message(ADMIN, 5, &format!("/push main {post}")))
        .await;
    assert!(h.last_text().contains("queued as"));
    assert_eq!(
        h.state
            .db
            .with(|conn| Ok(posts::get(conn, post)?.state))
            .unwrap(),
        PostState::Approved
    );
    assert_eq!(
        h.state
            .db
            .with(|conn| reputation::balance(conn, GUEST))
            .unwrap(),
        1000
    );
    assert_eq!(h.mock.send_count(), 0);

    nujijushi::bot::reputation_notifications::check(&h.state).await;
    assert!(
        h.mock
            .texts()
            .iter()
            .any(|(chat, text)| chat == &GUEST.to_string() && text.contains("+10 · balance 10"))
    );

    h.send(private_message(
        ADMIN,
        6,
        &format!("/approve --points 12 {post}"),
    ))
    .await;
    assert_eq!(
        h.state
            .db
            .with(|conn| reputation::balance(conn, GUEST))
            .unwrap(),
        1200
    );
    h.mock
        .as_ref()
        .clone()
        .with_text_failure(TgError::Permanent("DM failed".into()));
    let before = h.mock.texts().len();
    nujijushi::bot::reputation_notifications::check(&h.state).await;
    nujijushi::bot::reputation_notifications::check(&h.state).await;
    assert_eq!(h.mock.texts().len(), before);
    assert_eq!(
        h.state
            .db
            .with(|conn| reputation::balance(conn, GUEST))
            .unwrap(),
        1200
    );

    h.state
        .db
        .call(move |conn| users::set_role(conn, GUEST, "admin"))
        .await
        .unwrap();
    h.send(private_message(GUEST, 7, "/whoami")).await;
    assert!(h.last_text().contains("Reputation: ∞"));
    assert_eq!(
        h.state
            .db
            .with(|conn| reputation::balance(conn, GUEST))
            .unwrap(),
        1200
    );
    assert_eq!(
        h.state
            .db
            .with(|conn| nujijushi::db::queue::count_state(conn, channel.id, QueueState::Queued))
            .unwrap(),
        1
    );
}

#[tokio::test]
async fn bot_review_commands_record_manual_decisions_with_telegram_actor() {
    use nujijushi::db::posts;
    use nujijushi::db::review_decisions::{self, ORIGIN_MANUAL, ReviewDecision};
    use nujijushi::model::PostState;

    let h = harness(MockTransport::new(), OPEN_CONFIG);
    let post = h.add_post("bot-decisions", 0, &[]).await;
    h.send(private_message(ADMIN, 1, &format!("/approve {post}")))
        .await;
    assert!(h.last_text().contains("approved"), "got: {}", h.last_text());
    // Repeating the same verdict is a no-op.
    h.send(private_message(ADMIN, 2, &format!("/approve {post}")))
        .await;
    h.send(private_message(ADMIN, 3, &format!("/reject {post}")))
        .await;
    h.send(private_message(ADMIN, 4, &format!("/reject {post}")))
        .await;
    h.state
        .db
        .with(|conn| {
            let events = review_decisions::for_post(conn, post)?;
            assert_eq!(events.len(), 2);
            assert_eq!(events[0].decision, ReviewDecision::Approved);
            assert_eq!(events[1].decision, ReviewDecision::Rejected);
            assert!(
                events
                    .iter()
                    .all(|event| event.actor.as_deref() == Some("telegram:1")
                        && event.origin == ORIGIN_MANUAL)
            );
            Ok(())
        })
        .unwrap();

    // Queueing a new post approves it implicitly, not as a manual review.
    let implicit = h.add_post("bot-implicit", 1, &[]).await;
    let _channel = h.add_channel("main", NsfwPolicy::Allow).await;
    h.send(private_message(ADMIN, 5, &format!("/push main {implicit}")))
        .await;
    assert!(h.last_text().contains("queued"), "got: {}", h.last_text());
    h.state
        .db
        .with(|conn| {
            assert_eq!(posts::get(conn, implicit)?.state, PostState::Approved);
            assert!(review_decisions::for_post(conn, implicit)?.is_empty());
            Ok(())
        })
        .unwrap();
}

#[tokio::test]
async fn guest_links_and_forwards_find_deliveries_across_channels() {
    use nujijushi::db::{channels, reputation};
    use nujijushi::queue::EnqueueOutcome;
    use nujijushi::tg::publish::{PublishOutcome, publish_item};

    let mock = MockTransport::new().with_chat(ChatInfo {
        id: -100123,
        title: Some("Public".into()),
        username: Some("test_channel".into()),
        is_channel: true,
        is_private: false,
    });
    let h = harness(
        mock,
        &format!("{OPEN_CONFIG}\n[bot]\nguest_reputation = true"),
    );
    let public = h.add_channel("public", NsfwPolicy::Allow).await;
    let mut private = Channel::new("Private", "-100456");
    private.nsfw_policy = NsfwPolicy::Allow;
    private.id = h
        .state
        .db
        .with(|conn| channels::insert(conn, &private))
        .unwrap();

    let mut sent = Vec::new();
    for (channel, source_id) in [(&public, "1"), (&private, "2")] {
        let post = h.add_post(source_id, 1, &["original"]).await;
        let EnqueueOutcome::Queued(queue) =
            nujijushi::queue::enqueue_checked(&h.state, channel, post, 0)
                .await
                .unwrap()
        else {
            panic!("expected queued post");
        };
        let PublishOutcome::Published { message_ids, .. } =
            publish_item(&h.state, queue, false).await.unwrap()
        else {
            panic!("expected published post");
        };
        sent.push(message_ids[0]);
    }

    let public_url = format!("https://t.me/test_channel/{}", sent[0]);
    for _ in 0..2 {
        let result = nujijushi::jobs::import_target(&h.state, &public_url, Some(GUEST))
            .await
            .unwrap();
        assert!(result.summary().contains(&public_url));
    }
    assert_eq!(
        h.state
            .db
            .with(|conn| reputation::balance(conn, GUEST))
            .unwrap(),
        -100
    );
    let private_url = format!("https://t.me/c/456/{}", sent[1]);
    let mut forward = private_message(GUEST, 994, "");
    forward.forward_origin = Some(ForwardOrigin::Channel {
        id: -100456,
        title: None,
        username: None,
        message_id: sent[1],
    });
    forward.files = vec![photo("not-downloaded")];
    h.send(forward).await;
    let reply = h.last_text();
    assert!(
        !reply.contains(&private_url) && !reply.contains("https://t.me/c/"),
        "a private delivery link must not be echoed back: {reply}"
    );
    assert!(reply.contains("already"), "got: {reply}");
    assert!(h.mock.downloads().is_empty());
    assert_eq!(
        h.state
            .db
            .with(|conn| reputation::balance(conn, GUEST))
            .unwrap(),
        -200
    );

    let before = h.mock.texts().len();
    let also = AppState::open(h.state.cfg.as_ref().clone(), h.state.transport.clone()).unwrap();
    tokio::join!(
        nujijushi::bot::reputation_notifications::check(&h.state),
        nujijushi::bot::reputation_notifications::check(&also),
    );
    let texts = h.mock.texts();
    assert_eq!(texts.len() - before, 2);
    assert!(
        texts
            .iter()
            .any(|(_, text)| text.contains(&private_url) && text.contains("Reputation −1"))
    );
    assert!(
        texts
            .iter()
            .any(|(_, text)| text.contains(&public_url) && text.contains("Reputation −1"))
    );
}

#[tokio::test]
async fn guest_import_becomes_a_job_and_reports_back() {
    let harness = harness(MockTransport::new(), OPEN_CONFIG);
    harness.mock.script_copy(
        "@night_art",
        42,
        CopiedMessage {
            chat_id: GUEST,
            message_id: 900,
            media_group_id: None,
            caption: Some("quiet harbour #art #nsfw".into()),
            files: vec![photo("f1")],
        },
    );

    harness
        .send(private_message(GUEST, 10, "https://t.me/night_art/42"))
        .await;

    let job = harness.job().await.expect("a job was created");
    assert_eq!(job.payload.as_deref(), Some("https://t.me/night_art/42"));
    assert_eq!(job.submitted_by, Some(GUEST), "the submitter is recorded");
    assert!(
        harness.last_text().contains("received"),
        "got: {}",
        harness.last_text()
    );

    // the worker picks it up and finishes it
    let job = harness
        .state
        .db
        .call(move |conn| nujijushi::db::jobs::claim_pending(conn, 1))
        .await
        .unwrap()
        .pop()
        .expect("claimed");
    let outcome = nujijushi::jobs::run_job(&harness.state, &job)
        .await
        .unwrap();
    let nujijushi::jobs::JobReport::Import(outcome) = outcome else {
        panic!("an import job reports an import outcome");
    };
    assert_eq!(outcome.post_ids.len(), 1);

    let post = harness
        .state
        .db
        .call({
            let id = outcome.post_ids[0];
            move |conn| nujijushi::db::posts::get(conn, id)
        })
        .await
        .unwrap();
    assert_eq!(post.source, "telegram");
    assert_eq!(post.source_id, "night_art/42");
    assert_eq!(post.rating, Rating::Explicit, "#nsfw in the caption");
    assert!(post.tags.contains(&"art".to_string()));
    assert_eq!(post.media.len(), 1);
    assert!(post.url.as_deref().unwrap().contains("t.me/night_art/42"));

    // the temporary copy is deleted and the submitter is told what happened
    assert_eq!(harness.mock.deleted(), vec![(GUEST.to_string(), 900)]);
    let receipt = harness.last_text();
    assert!(receipt.contains("added"), "got: {receipt}");
    assert!(receipt.contains("/mine"), "got: {receipt}");
}

#[tokio::test]
async fn album_siblings_are_collected_and_the_copies_deleted() {
    let harness = harness(MockTransport::new(), OPEN_CONFIG);
    for (id, file) in [(42, "a"), (43, "b"), (44, "c")] {
        harness.mock.script_copy(
            "@night_art",
            id,
            CopiedMessage {
                chat_id: GUEST,
                message_id: 900 + id,
                media_group_id: Some("group-1".into()),
                caption: Some("album".into()),
                files: vec![photo(file)],
            },
        );
    }

    let outcome =
        nujijushi::jobs::import_target(&harness.state, "https://t.me/night_art/42", Some(GUEST))
            .await
            .unwrap();
    let post = harness
        .state
        .db
        .call({
            let id = outcome.post_ids[0];
            move |conn| nujijushi::db::posts::get(conn, id)
        })
        .await
        .unwrap();
    assert_eq!(post.media.len(), 3, "all three album items were imported");
    assert_eq!(harness.mock.deleted().len(), 3, "every copy is cleaned up");
}

#[tokio::test]
async fn oversized_files_are_skipped_with_a_note() {
    let harness = harness(MockTransport::new(), OPEN_CONFIG);
    harness.mock.script_copy(
        "@night_art",
        7,
        CopiedMessage {
            chat_id: GUEST,
            message_id: 70,
            media_group_id: None,
            caption: Some("big one".into()),
            files: vec![
                BotFile {
                    file_id: "huge".into(),
                    size: 25 * 1024 * 1024,
                    kind: FileKind::Video,
                    mime: Some("video/mp4".into()),
                },
                photo("small"),
            ],
        },
    );

    let outcome = nujijushi::jobs::import_target(&harness.state, "https://t.me/night_art/7", None)
        .await
        .unwrap();
    let post = harness
        .state
        .db
        .call({
            let id = outcome.post_ids[0];
            move |conn| nujijushi::db::posts::get(conn, id)
        })
        .await
        .unwrap();
    assert_eq!(post.media.len(), 1, "only the small file survives");
    assert!(
        harness
            .mock
            .downloads()
            .iter()
            .all(|(file, _)| file != "huge")
    );
}

#[tokio::test]
async fn unreadable_private_link_fails_with_guidance() {
    // no public fallback here: the failure must surface, not silently degrade
    let config = r#"
[telegram]
bot_token = "1:test"
[access]
admins = [1]
public = true
[import]
public_telegram_fallback = false
"#;
    let harness = harness(MockTransport::new(), config);
    harness
        .mock
        .fail_copy("@night_art", 5, TgError::Permanent("chat not found".into()));

    let error =
        nujijushi::jobs::import_target(&harness.state, "https://t.me/night_art/5", Some(GUEST))
            .await
            .unwrap_err();
    let text = error.to_string();
    assert!(text.contains("cannot read that post"), "got: {text}");
    assert!(
        text.contains("public_telegram_fallback"),
        "points at the switch"
    );
}

#[tokio::test]
async fn guest_cannot_publish_but_admin_can() {
    let harness = harness(MockTransport::new(), OPEN_CONFIG);
    let channel = harness.add_channel("main", NsfwPolicy::Allow).await;
    let post = harness.add_post("1", 1, &["original"]).await;
    nujijushi::queue::enqueue_checked(&harness.state, &channel, post, 0)
        .await
        .unwrap();

    harness
        .send(private_message(GUEST, 1, "/publish main"))
        .await;
    let refusal = harness.last_text();
    assert!(
        refusal.contains("for admins"),
        "guest is refused: {refusal}"
    );
    assert!(
        refusal.contains("admins") && refusal.contains("allow_publish"),
        "the refusal names both switches: {refusal}"
    );
    assert_eq!(harness.mock.send_count(), 0);

    harness
        .send(private_message(ADMIN, 2, "/publish main"))
        .await;
    assert_eq!(harness.mock.send_count(), 1, "admin publishes");
    let states = harness
        .state
        .db
        .call({
            let channel_id = channel.id;
            move |conn| nujijushi::db::queue::list(conn, channel_id, &[QueueState::Sent], 10)
        })
        .await
        .unwrap();
    assert_eq!(states.len(), 1);
}

#[tokio::test]
async fn push_only_queues_never_publishes() {
    let harness = harness(MockTransport::new(), OPEN_CONFIG);
    let channel = harness.add_channel("main", NsfwPolicy::Allow).await;
    let post = harness.add_post("1", 2, &["original"]).await;

    harness
        .send(private_message(GUEST, 1, &format!("/push main {post}")))
        .await;
    assert!(
        harness.last_text().contains("queued"),
        "got: {}",
        harness.last_text()
    );
    assert_eq!(harness.mock.send_count(), 0, "/push must never publish");

    let queued = harness
        .state
        .db
        .call({
            let channel_id = channel.id;
            move |conn| nujijushi::db::queue::count_state(conn, channel_id, QueueState::Queued)
        })
        .await
        .unwrap();
    assert_eq!(queued, 1);
}

#[tokio::test]
async fn import_quota_is_enforced_for_guests() {
    let config = r#"
[telegram]
bot_token = "1:test"
[access]
admins = [1]
public = true
allow_import = true
import_quota_per_day = 1
"#;
    let harness = harness(MockTransport::new(), config);
    harness
        .send(private_message(GUEST, 1, "https://example.com/one"))
        .await;
    harness
        .send(private_message(GUEST, 2, "https://example.com/two"))
        .await;
    assert!(
        harness.last_text().contains("limit reached"),
        "got: {}",
        harness.last_text()
    );
    let jobs = harness
        .state
        .db
        .call(|conn| nujijushi::db::jobs::list(conn, 10))
        .await
        .unwrap();
    assert_eq!(jobs.len(), 1, "only the first import was accepted");
}

#[tokio::test]
async fn strangers_are_refused_when_the_bot_is_private() {
    let harness = harness(
        MockTransport::new(),
        "[telegram]\nbot_token = \"1:test\"\n[access]\nadmins = [1]\npublic = false\nallow_import = true\n",
    );
    harness
        .send(private_message(GUEST, 1, "https://example.com/one"))
        .await;
    let text = harness.last_text();
    assert!(text.contains("private"), "got: {text}");
    assert!(text.contains(&GUEST.to_string()), "tells them their id");
    assert!(harness.job().await.is_none());
}

#[tokio::test]
async fn banned_users_are_refused_even_when_public() {
    let harness = harness(MockTransport::new(), OPEN_CONFIG);
    harness
        .state
        .db
        .call(move |conn| nujijushi::db::users::set_role(conn, GUEST, "banned"))
        .await
        .unwrap();
    harness
        .send(private_message(GUEST, 1, "https://example.com/one"))
        .await;
    assert!(harness.last_text().contains("private"));
    assert!(harness.job().await.is_none());
}

#[tokio::test]
async fn discovery_registers_a_disabled_channel_once() {
    let harness = harness(MockTransport::new(), OPEN_CONFIG);
    let change = MemberChange {
        chat_id: -1001234567890,
        title: "Night Art".into(),
        username: Some("night_art".into()),
        is_channel: true,
        became_admin: true,
        by_user: Some(user(ADMIN)),
    };
    harness
        .send_update(UpdateKind::MemberChange(change.clone()))
        .await;

    let channels = harness
        .state
        .db
        .call(|conn| nujijushi::db::channels::list(conn))
        .await
        .unwrap();
    assert_eq!(channels.len(), 1);
    assert_eq!(channels[0].alias, "night_art");
    assert!(channels[0].discovered);
    assert!(!channels[0].enabled, "must wait for an explicit enable");
    assert!(
        harness.last_text().contains("night_art"),
        "the admin is told about it"
    );

    // the same update twice must not duplicate the channel
    harness.send_update(UpdateKind::MemberChange(change)).await;
    let channels = harness
        .state
        .db
        .call(|conn| nujijushi::db::channels::list(conn))
        .await
        .unwrap();
    assert_eq!(channels.len(), 1);
}

#[tokio::test]
async fn enabling_a_discovered_channel_makes_it_schedulable() {
    let harness = harness(MockTransport::new(), OPEN_CONFIG);
    harness
        .send_update(UpdateKind::MemberChange(MemberChange {
            chat_id: -100999,
            title: "Late Night".into(),
            username: None,
            is_channel: true,
            became_admin: true,
            by_user: None,
        }))
        .await;
    let alias = {
        let channels = harness
            .state
            .db
            .call(|conn| nujijushi::db::channels::list(conn))
            .await
            .unwrap();
        channels[0].alias.clone()
    };
    assert_eq!(alias, "late-night", "slugged from the title");

    harness
        .send(private_message(ADMIN, 1, &format!("/enable {alias}")))
        .await;
    let channel = harness
        .state
        .db
        .call({
            let alias = alias.clone();
            move |conn| nujijushi::db::channels::by_alias(conn, &alias)
        })
        .await
        .unwrap()
        .unwrap();
    assert!(channel.enabled);
    assert!(!channel.paused);
}

#[tokio::test]
async fn show_post_reports_its_channel_delivery_state() {
    let harness = harness(MockTransport::new(), OPEN_CONFIG);
    let channel = harness.add_channel("main", NsfwPolicy::Allow).await;
    let post = harness.add_post("showme", 1, &["original"]).await;
    nujijushi::queue::enqueue_checked(&harness.state, &channel, post, 0)
        .await
        .unwrap();
    let channel_id = channel.id;
    harness
        .state
        .db
        .call(move |conn| {
            conn.execute(
                "UPDATE queue SET state = 'sent', sent_at = CURRENT_TIMESTAMP,
                    tg_message_ids = '321', delivery_target = '@test_channel'
                 WHERE channel_id = ?1 AND post_id = ?2",
                nujijushi::params![channel_id, post],
            )?;
            Ok(())
        })
        .await
        .unwrap();

    harness
        .send(private_message(GUEST, 1, &format!("/show {post}")))
        .await;
    let text = harness.last_text();
    assert!(text.contains("delivery"), "got: {text}");
    assert!(text.contains("main"), "got: {text}");
    assert!(text.contains("sent"), "got: {text}");
    assert!(
        text.contains("https://t.me/test_channel/321"),
        "got: {text}"
    );
}

#[tokio::test]
async fn forwarded_posts_are_imported_inline() {
    use nujijushi::model::PostState;

    for (user, expected) in [(GUEST, PostState::New), (ADMIN, PostState::Approved)] {
        let harness = harness(MockTransport::new(), OPEN_CONFIG);
        let mut message = private_message(user, 1, "");
        message.text = None;
        message.caption = Some("from a channel #landscape".into());
        message.files = vec![photo("fw1"), photo("fw2")];
        message.forward_origin = Some(ForwardOrigin::Channel {
            id: -100555,
            title: Some("Source Channel".into()),
            username: Some("source_channel".into()),
            message_id: 77,
        });

        harness.send(message).await;
        let receipt = if user == GUEST { "added" } else { "Archived" };
        assert!(
            harness.last_text().contains(receipt),
            "got: {}",
            harness.last_text()
        );

        let post = harness
            .state
            .db
            .call(|conn| nujijushi::db::posts::cards(conn, &Default::default()))
            .await
            .unwrap()
            .pop()
            .expect("a post exists");
        let full = harness
            .state
            .db
            .call({
                let id = post.id;
                move |conn| nujijushi::db::posts::get(conn, id)
            })
            .await
            .unwrap();
        assert_eq!(full.source, "telegram_forward");
        assert_eq!(full.state, expected);
        assert_eq!(full.media.len(), 2);
        assert_eq!(
            full.author.as_ref().and_then(|a| a.name.clone()).as_deref(),
            Some("Source Channel")
        );
        assert_eq!(
            full.author
                .as_ref()
                .and_then(|a| a.handle.clone())
                .as_deref(),
            Some("@source_channel")
        );
        assert_eq!(
            full.url.as_deref(),
            Some("https://t.me/source_channel/77"),
            "the original post link is kept"
        );
        assert!(full.tags.contains(&"landscape".to_string()));
        assert!(
            forwarding_staging_dirs(&harness).is_empty(),
            "forwarded media must not stay in staging"
        );
    }
}

#[tokio::test]
async fn forwards_from_people_keep_the_sender_they_expose() {
    let harness = harness(MockTransport::new(), OPEN_CONFIG);

    let mut person = private_message(GUEST, 1, "");
    person.text = None;
    person.caption = Some("from a friend".into());
    person.files = vec![photo("fw-user")];
    person.forward_origin = Some(ForwardOrigin::User {
        id: 4242,
        name: "Some Artist".into(),
        username: Some("some_artist".into()),
    });
    harness.send(person).await;
    assert!(harness.last_text().contains("added"));

    let mut hidden = private_message(GUEST, 2, "");
    hidden.text = None;
    hidden.files = vec![photo("fw-hidden")];
    hidden.forward_origin = Some(ForwardOrigin::HiddenUser {
        name: "Secret Admirer".into(),
    });
    harness.send(hidden).await;
    assert!(harness.last_text().contains("added"));

    let cards = harness
        .state
        .db
        .call(|conn| nujijushi::db::posts::cards(conn, &Default::default()))
        .await
        .unwrap();
    let mut authors = Vec::new();
    for card in cards {
        let post = harness
            .state
            .db
            .call(move |conn| nujijushi::db::posts::get(conn, card.id))
            .await
            .unwrap();
        assert_eq!(post.source, "telegram_forward");
        assert_eq!(post.url, None, "a user forward has no original post link");
        authors.push(post.author);
    }
    authors.sort_by_key(|author| author.as_ref().map(|a| a.name.clone()));
    let user = authors[0].as_ref().unwrap();
    assert_eq!(user.name.as_deref(), Some("Secret Admirer"));
    assert_eq!(user.handle, None);
    let public = authors[1].as_ref().unwrap();
    assert_eq!(public.name.as_deref(), Some("Some Artist"));
    assert_eq!(public.handle.as_deref(), Some("@some_artist"));
    assert_eq!(public.url.as_deref(), Some("https://t.me/some_artist"));
}

#[tokio::test]
async fn a_failed_forward_download_leaves_no_staging_directory() {
    let harness = harness(MockTransport::new(), OPEN_CONFIG);
    harness
        .mock
        .fail_download("fw2", TgError::Transient("download failed".into()));
    let mut message = private_message(GUEST, 1, "");
    message.text = None;
    message.files = vec![photo("fw1"), photo("fw2")];
    message.forward_origin = Some(ForwardOrigin::Channel {
        id: -100555,
        title: Some("Source Channel".into()),
        username: Some("source_channel".into()),
        message_id: 77,
    });

    let result = nujijushi::source::telegram::from_forwarded(
        &harness.state,
        harness.mock.as_ref(),
        &message,
    )
    .await;
    assert!(result.is_err(), "the failing download must surface");
    assert!(
        forwarding_staging_dirs(&harness).is_empty(),
        "files downloaded before the failure must be removed too"
    );
}

#[tokio::test]
async fn links_anywhere_in_a_message_are_imported_and_prose_is_not() {
    let harness = harness(MockTransport::new(), OPEN_CONFIG);
    // a link inside a sentence counts: people paste "look at this: <url>"
    harness
        .send(private_message(GUEST, 1, "look at this: https://t.me/x/1"))
        .await;
    assert_eq!(harness.job_count().await, 1, "a link in a sentence imports");

    harness
        .send(private_message(GUEST, 2, "just chatting, no links here"))
        .await;
    assert_eq!(harness.job_count().await, 1, "prose is not an import");
    assert!(harness.last_text().contains("/help"));

    harness
        .send(private_message(
            GUEST,
            3,
            "https://www.pixiv.net/artworks/1",
        ))
        .await;
    assert_eq!(harness.job_count().await, 2);
}

#[tokio::test]
async fn whoami_always_answers() {
    let harness = harness(MockTransport::new(), OPEN_CONFIG);
    harness.send(private_message(GUEST, 1, "/whoami")).await;
    let text = harness.last_text();
    assert!(text.contains(&GUEST.to_string()));
    assert!(text.contains("guest"));
}

#[tokio::test]
async fn channels_and_queue_are_readable_for_guests() {
    let harness = harness(MockTransport::new(), OPEN_CONFIG);
    let channel = harness.add_channel("main", NsfwPolicy::Allow).await;
    let post = harness.add_post("1", 1, &["original"]).await;
    nujijushi::queue::enqueue_checked(&harness.state, &channel, post, 0)
        .await
        .unwrap();

    harness.send(private_message(GUEST, 1, "/channels")).await;
    assert!(
        harness.last_text().contains("main"),
        "got: {}",
        harness.last_text()
    );

    harness.send(private_message(GUEST, 2, "/queue main")).await;
    assert!(harness.last_text().contains(&format!("post #{post}")));
}

#[tokio::test]
async fn group_chats_and_bots_are_ignored() {
    let harness = harness(MockTransport::new(), OPEN_CONFIG);
    let mut group_message = private_message(GUEST, 1, "/status");
    group_message.chat_is_private = false;
    harness.send(group_message).await;
    assert!(harness.mock.texts().is_empty());

    let mut bot_message = private_message(GUEST, 2, "/status");
    if let Some(from) = bot_message.from.as_mut() {
        from.is_bot = true;
    }
    harness.send(bot_message).await;
    assert!(harness.mock.texts().is_empty());
    assert!(harness.mock.command_menu(Some(GUEST)).is_none());
}

#[tokio::test]
async fn chat_lookup_is_used_for_validation() {
    let mock = MockTransport::new().with_chat(ChatInfo {
        id: -100777,
        title: Some("Real Channel".into()),
        username: Some("real_channel".into()),
        is_channel: true,
        is_private: false,
    });
    let harness = harness(mock, OPEN_CONFIG);
    let found = harness.mock.get_chat("@real_channel").await.unwrap();
    assert_eq!(found.title.as_deref(), Some("Real Channel"));
    assert!(harness.mock.get_chat("@nope").await.is_err());
}

#[tokio::test]
async fn admins_manage_roles_from_the_chat() {
    let harness = harness(MockTransport::new(), OPEN_CONFIG);

    harness
        .send(private_message(ADMIN, 1, "/grant 555 guest"))
        .await;
    let role = harness
        .state
        .db
        .call(|conn| nujijushi::db::users::get(conn, 555))
        .await
        .unwrap()
        .map(|user| user.role);
    assert_eq!(role.as_deref(), Some("guest"));

    harness.send(private_message(ADMIN, 2, "/ban 555")).await;
    let role = harness
        .state
        .db
        .call(|conn| nujijushi::db::users::get(conn, 555))
        .await
        .unwrap()
        .map(|user| user.role);
    assert_eq!(role.as_deref(), Some("banned"));

    // a guest cannot promote anyone, and cannot touch a config admin
    harness
        .send(private_message(GUEST, 3, "/grant 777 admin"))
        .await;
    assert!(harness.last_text().contains("for the bot admin"));
    assert!(
        harness
            .state
            .db
            .call(|conn| nujijushi::db::users::get(conn, 777))
            .await
            .unwrap()
            .is_none(),
        "the refused grant changed nothing"
    );

    harness
        .send(private_message(ADMIN, 4, "/grant 1 banned"))
        .await;
    assert!(harness.last_text().contains("config.toml"));
}

const LOCKED_CONFIG: &str = r#"
[telegram]
bot_token = "1:test"
[access]
admins = [1]
public = false
"#;

#[tokio::test]
async fn guest_help_and_picker_list_only_enabled_commands() {
    let locked = format!("{LOCKED_CONFIG}\nguests = [{GUEST}]");
    let curation_only = format!("{locked}\nallow_import = false\nallow_curate = true");
    let cases: [(&str, &[&str]); 3] = [
        (
            &locked,
            &["start", "help", "mine", "import", "whoami", "status"],
        ),
        (
            &curation_only,
            &[
                "start", "help", "mine", "approve", "reject", "nsfw", "rate", "tag", "whoami",
                "status",
            ],
        ),
        (
            OPEN_CONFIG,
            &[
                "start", "help", "mine", "import", "ls", "show", "push", "queue", "channels",
                "approve", "reject", "nsfw", "rate", "tag", "whoami", "status",
            ],
        ),
    ];
    for (config, expected) in cases {
        let harness = harness(MockTransport::new(), config);
        harness.send(private_message(GUEST, 1, "/start")).await;
        assert_eq!(harness.command_names(GUEST), expected);
        let welcome = harness.last_text();
        assert_eq!(
            welcome.contains("Send a link"),
            expected.contains(&"import")
        );
        assert!(
            listed_commands(&welcome).is_empty(),
            "the guest welcome is a short introduction, not the command list: {welcome}"
        );
        assert!(
            !welcome.contains("publish"),
            "a guest welcome must not name admin commands: {welcome}"
        );
        harness.send(private_message(GUEST, 2, "/help")).await;
        assert_eq!(listed_commands(&harness.last_text()), expected);
    }
}

fn listed_commands(text: &str) -> Vec<&str> {
    text.lines()
        .filter_map(|line| line.strip_prefix("<code>/"))
        .filter_map(|line| line.split([' ', '<']).next())
        .collect()
}

#[tokio::test]
async fn guest_start_points_at_the_in_app_browser() {
    let open = harness(MockTransport::new(), OPEN_CONFIG);
    open.send(private_message(GUEST, 1, "/start")).await;
    let welcome = open.last_text();
    assert!(welcome.contains("Telegram's ☰ menu"), "got: {welcome}");
    assert!(welcome.contains("browse the channels"), "got: {welcome}");
    assert!(welcome.contains("Send a link"), "got: {welcome}");
    assert!(
        !welcome.contains("<a href") && !welcome.contains("http"),
        "the welcome carries no URL: {welcome}"
    );
    assert!(
        !welcome.contains("Browse channel"),
        "the standalone browse page is gone: {welcome}"
    );

    // A guest without import permission sees the same app entry, without the
    // submit line.
    let locked = format!("{LOCKED_CONFIG}\nguests = [{GUEST}]\nallow_import = false");
    let read_only = harness(MockTransport::new(), &locked);
    read_only.send(private_message(GUEST, 1, "/start")).await;
    let read_only_welcome = read_only.last_text();
    assert!(
        !read_only_welcome.contains("Send a link"),
        "got: {read_only_welcome}"
    );
    assert!(
        read_only_welcome.contains("Telegram's ☰ menu"),
        "got: {read_only_welcome}"
    );

    // An admin keeps the previous start text, with the command list.
    open.send(private_message(ADMIN, 2, "/start")).await;
    let admin = open.last_text();
    assert!(admin.contains("Your id"), "got: {admin}");
    assert!(admin.contains("<b>commands</b>"), "got: {admin}");
    assert!(!admin.contains("☰ menu"), "got: {admin}");
}

#[tokio::test]
async fn mine_lists_only_the_callers_submissions_as_guest_statuses() {
    let harness = harness(MockTransport::new(), OPEN_CONFIG);
    let pending = harness.add_post("pending", 2, &[]).await;
    let approved = harness.add_post("approved", 1, &[]).await;
    let rejected = harness.add_post("rejected", 1, &[]).await;
    let someone_else = harness.add_post("other", 1, &[]).await;
    harness
        .state
        .db
        .call(move |conn| {
            for id in [pending, approved, rejected] {
                nujijushi::db::posts::set_submitted_by(conn, id, GUEST)?;
            }
            nujijushi::db::posts::set_submitted_by(conn, someone_else, ADMIN)?;
            nujijushi::db::posts::set_state(conn, approved, nujijushi::model::PostState::Approved)?;
            nujijushi::db::posts::set_state(conn, rejected, nujijushi::model::PostState::Rejected)
        })
        .await
        .unwrap();

    harness.send(private_message(GUEST, 1, "/mine")).await;
    let text = harness.last_text();
    assert!(text.contains(&format!("#{pending}")), "got: {text}");
    assert!(text.contains("Waiting for admin review"), "got: {text}");
    assert!(text.contains("Approved"), "got: {text}");
    assert!(text.contains("Not approved"), "got: {text}");
    assert!(
        !text.contains(&format!("#{someone_else}")),
        "another user's submission must not appear: {text}"
    );
    assert!(
        !text.contains("http"),
        "the own-submission listing carries no links: {text}"
    );
    assert!(
        harness.command_names(GUEST).contains(&"mine"),
        "the guest picker advertises /mine"
    );

    // Admins have the previous picker and are refused if they type /mine.
    harness.send(private_message(ADMIN, 2, "/start")).await;
    assert!(!harness.command_names(ADMIN).contains(&"mine"));
    harness.send(private_message(ADMIN, 3, "/mine")).await;
    assert!(
        harness.last_text().contains("for guests"),
        "got: {}",
        harness.last_text()
    );
}

#[tokio::test]
async fn mine_does_not_need_browse_permission() {
    let locked = format!("{LOCKED_CONFIG}\nguests = [{GUEST}]");
    let harness = harness(MockTransport::new(), &locked);
    let post = harness.add_post("private", 1, &[]).await;
    harness
        .state
        .db
        .call(move |conn| nujijushi::db::posts::set_submitted_by(conn, post, GUEST))
        .await
        .unwrap();

    harness.send(private_message(GUEST, 1, "/mine")).await;
    assert!(
        harness.last_text().contains(&format!("#{post}")),
        "got: {}",
        harness.last_text()
    );
}

#[tokio::test]
async fn duplicate_guest_submission_does_not_claim_a_new_review() {
    let config = format!("{OPEN_CONFIG}\n[bot]\nguest_reputation = true");
    let harness = harness(MockTransport::new(), &config);
    harness.mock.script_copy(
        "@night_art",
        42,
        CopiedMessage {
            chat_id: GUEST,
            message_id: 900,
            media_group_id: None,
            caption: Some("quiet harbour".into()),
            files: vec![photo("f1")],
        },
    );

    harness
        .send(private_message(GUEST, 1, "https://t.me/night_art/42"))
        .await;
    let job = harness.claim_next_job().await;
    let _ = nujijushi::jobs::run_job(&harness.state, &job)
        .await
        .unwrap();
    let first = harness.last_text();
    assert!(first.contains("submitted"), "got: {first}");
    assert!(
        first.contains("Waiting for an admin review"),
        "got: {first}"
    );

    harness
        .send(private_message(GUEST, 2, "https://t.me/night_art/42"))
        .await;
    let job = harness.claim_next_job().await;
    let _ = nujijushi::jobs::run_job(&harness.state, &job)
        .await
        .unwrap();
    let duplicate = harness.last_text();
    assert!(
        duplicate.contains("No new post was added"),
        "got: {duplicate}"
    );
    assert!(
        duplicate.contains("already waiting for an admin review"),
        "got: {duplicate}"
    );
    assert!(
        !duplicate.contains("<b>submitted</b>"),
        "a duplicate is not a new submission: {duplicate}"
    );
}

#[tokio::test]
async fn failed_guest_import_does_not_claim_a_review() {
    let config = r#"
[telegram]
bot_token = "1:test"
[access]
admins = [1]
public = true
allow_import = true
[import]
public_telegram_fallback = false
"#;
    let harness = harness(MockTransport::new(), config);
    harness
        .mock
        .fail_copy("@night_art", 5, TgError::Permanent("chat not found".into()));
    harness
        .send(private_message(GUEST, 1, "https://t.me/night_art/5"))
        .await;
    let job = harness.claim_next_job().await;
    let error = nujijushi::jobs::run_job(&harness.state, &job)
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("cannot read that post"),
        "got: {error}"
    );
    let receipt = harness.last_text();
    assert!(receipt.contains("not imported"), "got: {receipt}");
    assert!(receipt.contains("Nothing was added"), "got: {receipt}");
    assert!(
        receipt.contains("cannot read that post"),
        "the reason is included: {receipt}"
    );
    assert!(
        !receipt.contains("admin review"),
        "a failure is not waiting for review: {receipt}"
    );
}

#[tokio::test]
async fn role_changes_refresh_the_picker_before_the_target_returns() {
    let harness = harness(MockTransport::new(), OPEN_CONFIG);
    harness.send(private_message(GUEST, 1, "/start")).await;
    let guest_commands = harness.command_names(GUEST);
    assert!(!guest_commands.contains(&"publish"));
    assert!(!guest_commands.contains(&"grant"));

    harness
        .send(private_message(ADMIN, 1, &format!("/grant {GUEST} admin")))
        .await;
    assert_eq!(harness.command_names(GUEST), harness.command_names(ADMIN));
    assert!(harness.command_names(GUEST).contains(&"publish"));
    assert!(harness.command_names(GUEST).contains(&"grant"));

    harness
        .send(private_message(ADMIN, 2, &format!("/grant {GUEST} guest")))
        .await;
    assert_eq!(harness.command_names(GUEST), guest_commands);

    harness
        .send(private_message(ADMIN, 3, &format!("/ban {GUEST}")))
        .await;
    assert!(harness.command_names(GUEST).is_empty());
}

#[tokio::test]
async fn publishing_needs_allow_publish_even_for_the_admin() {
    let harness = harness(MockTransport::new(), LOCKED_CONFIG);
    harness
        .send(private_message(ADMIN, 1, "/publish main"))
        .await;
    let text = harness.last_text();
    assert!(text.contains("switched off"), "got: {text}");
    assert!(text.contains("allow_publish"), "names the switch: {text}");
    assert_eq!(harness.mock.send_count(), 0);

    let old_menu = vec![("publish", "publish one post now")];
    harness
        .mock
        .set_commands(None, old_menu.clone())
        .await
        .unwrap();
    harness
        .mock
        .set_commands(Some(ADMIN), old_menu)
        .await
        .unwrap();
    let bot = Bot::new(&harness.state).await.unwrap();
    bot.run(true).await.unwrap();
    assert_eq!(harness.mock.command_menu(None), Some(Vec::new()));
    let menu = harness.command_names(ADMIN);
    assert!(menu.contains(&"grant"));
    assert!(!menu.contains(&"publish"));

    harness.send(private_message(ADMIN, 2, "/help")).await;
    assert_eq!(listed_commands(&harness.last_text()), menu);
}

#[tokio::test]
async fn a_config_admin_is_told_that_config_owns_their_role() {
    let harness = harness(MockTransport::new(), OPEN_CONFIG);
    // config admins win at runtime even if the users row says guest
    harness
        .state
        .db
        .call(|conn| nujijushi::db::users::set_role(conn, ADMIN, "guest"))
        .await
        .unwrap();
    harness.send(private_message(ADMIN, 1, "/whoami")).await;
    assert!(
        harness.last_text().contains("role admin"),
        "got: {}",
        harness.last_text()
    );
}

#[tokio::test]
async fn a_message_with_several_links_queues_every_one() {
    let harness = harness(MockTransport::new(), OPEN_CONFIG);
    harness
        .send(private_message(
            ADMIN,
            1,
            "https://x.com/a/status/1%0Ahttps://x.com/a/status/2\nt.me/night_art/9\ntelegram.me/night_art/7",
        ))
        .await;

    let jobs = harness
        .state
        .db
        .call(|conn| nujijushi::db::jobs::list(conn, 20))
        .await
        .unwrap();
    assert_eq!(jobs.len(), 4, "every link in the batch becomes a job");
    let payloads: Vec<&str> = jobs
        .iter()
        .filter_map(|job| job.payload.as_deref())
        .collect();
    assert!(
        payloads.contains(&"https://x.com/a/status/1"),
        "{payloads:?}"
    );
    assert!(
        payloads.contains(&"https://x.com/a/status/2"),
        "{payloads:?}"
    );
    assert!(
        payloads.contains(&"https://t.me/night_art/9"),
        "t.me links are normalised: {payloads:?}"
    );
    assert!(
        payloads.contains(&"https://telegram.me/night_art/7"),
        "telegram.me links are normalised too: {payloads:?}"
    );

    let text = harness.last_text();
    assert!(text.contains("4 link(s)"), "got: {text}");
    assert!(text.contains("https://x.com/a/status/2"), "got: {text}");
}

#[tokio::test]
async fn a_batch_cannot_use_more_quota_than_it_has() {
    // guests get 1 import/day here, so the second link must be refused
    let config = r#"
[telegram]
bot_token = "1:test"
[access]
admins = [1]
public = true
allow_import = true
import_quota_per_day = 1
"#;
    let harness = harness(MockTransport::new(), config);
    harness
        .send(private_message(
            GUEST,
            1,
            "/import https://x.com/a/status/1%0ahttps://x.com/a/status/2",
        ))
        .await;

    let jobs = harness
        .state
        .db
        .call(|conn| nujijushi::db::jobs::list(conn, 20))
        .await
        .unwrap();
    assert_eq!(jobs.len(), 1, "one link fits in the quota, not two");
    let text = harness.last_text();
    assert!(text.contains("Daily import limit reached"), "got: {text}");
}

/// A guest's links land in the archive unseen, so the admins get one DM per
/// batch — with the handle, the count and the links.
#[tokio::test]
async fn a_guest_submission_is_reported_to_the_admins() {
    let harness = harness(MockTransport::new(), OPEN_CONFIG);
    harness
        .send(private_message(
            GUEST,
            40,
            "https://www.pixiv.net/artworks/123",
        ))
        .await;

    let texts = harness.mock.texts();
    let admin_dms: Vec<&(String, String)> = texts
        .iter()
        .filter(|(chat, _)| chat == &ADMIN.to_string())
        .collect();
    assert_eq!(admin_dms.len(), 1, "one DM per batch: {texts:?}");
    let body = &admin_dms[0].1;
    assert!(body.contains("@user99"), "who submitted: {body}");
    assert!(body.contains("pixiv.net/artworks/123"), "what: {body}");
    assert!(
        body.contains("for review"),
        "it must ask for a look: {body}"
    );
}

/// Admins import too; they do not need to be told about themselves.
#[tokio::test]
async fn an_admin_submission_does_not_notify_anyone() {
    let harness = harness(MockTransport::new(), OPEN_CONFIG);
    harness
        .send(private_message(
            ADMIN,
            41,
            "https://www.pixiv.net/artworks/456",
        ))
        .await;

    let texts = harness.mock.texts();
    assert!(
        texts.iter().all(|(_, body)| !body.contains("submitted")),
        "no admin DM for an admin's own import: {texts:?}"
    );
}

/// Once the user is promoted, an import through the same chat stops pinging the
/// admins (the flag follows the *current* role, not the history).
#[tokio::test]
async fn a_promoted_user_no_longer_triggers_the_admin_dm() {
    let harness = harness(MockTransport::new(), OPEN_CONFIG);
    harness
        .state
        .db
        .call(|conn| nujijushi::db::users::set_role(conn, GUEST, "admin"))
        .await
        .unwrap();
    harness
        .send(private_message(
            GUEST,
            42,
            "https://www.pixiv.net/artworks/789",
        ))
        .await;

    let texts = harness.mock.texts();
    assert!(
        texts.iter().all(|(_, body)| !body.contains("submitted")),
        "a promoted user is an admin now: {texts:?}"
    );
}

/// `/users` shows the effective role. A config admin keeps a `guest` row from
/// their first message, and listing that row read like a broken config.
#[tokio::test]
async fn the_user_listing_shows_a_config_admin_as_admin() {
    let harness = harness(MockTransport::new(), OPEN_CONFIG);
    harness
        .state
        .db
        .call(|conn| nujijushi::db::users::set_role(conn, ADMIN, "guest"))
        .await
        .unwrap();

    harness.send(private_message(ADMIN, 50, "/users")).await;
    let text = harness.last_text();
    assert!(text.contains("admin · @user1"), "got: {text}");
    assert!(text.contains("(config admin)"), "got: {text}");
    assert!(
        !text.contains("guest · @user1"),
        "the stored row must not contradict the config: {text}"
    );
}

/// In webhook mode the web server owns the startup menu refresh; registering
/// the webhook must not clear Telegram's menu a second time in the bot task.
#[tokio::test]
async fn webhook_startup_leaves_menu_refresh_to_the_web_server() {
    let config = r#"
[telegram]
bot_token = "1:test"
[bot]
mode = "webhook"
webhook_url = "https://bot.example.com"
"#;
    let harness = harness(MockTransport::new(), config);
    let old_menu = vec![("publish", "publish one post now")];
    harness
        .mock
        .set_commands(None, old_menu.clone())
        .await
        .unwrap();

    let bot = Bot::new(&harness.state).await.unwrap();
    bot.run(false).await.unwrap();

    assert_eq!(harness.mock.command_menu(None), Some(old_menu));
}
