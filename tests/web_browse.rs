//! The in-app channel catalogue: it shows what was published, never the archive.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use chrono::{DateTime, Duration, NaiveDate, Utc};
use nujijushi::config::Config;
use nujijushi::db::{channels, posts, queue, tags};
use nujijushi::model::{Channel, PostState, Rating};
use nujijushi::source::{NormalizedPost, PostAuthor};
use nujijushi::state::AppState;
use nujijushi::tg::Transport;
use nujijushi::tg::mock::MockTransport;
use nujijushi::web::{WebState, routes};
use ring::hmac;
use serde_json::Value;
use tower::ServiceExt;

const BOT_TOKEN: &str = "1:test-bot";
const ADMIN: i64 = 1;
const GUEST: i64 = 9;
const PUBLIC_CHAT: i64 = -10012345;
const PRIVATE_CHAT: i64 = -10067890;

struct Harness {
    _dir: tempfile::TempDir,
    state: AppState,
    ws: Arc<WebState>,
}

fn harness() -> Harness {
    harness_with_storage_local(false)
}

fn harness_with_storage_local(local_sink: bool) -> Harness {
    harness_with(local_sink, None)
}

fn harness_with_transport(mock: Arc<MockTransport>) -> Harness {
    harness_with(false, Some(mock))
}

fn harness_with(local_sink: bool, transport: Option<Arc<MockTransport>>) -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let mut config = format!(
        "[telegram]\nbot_token = \"{BOT_TOKEN}\"\n[web]\ntoken = 'test-ui-token'\n\
         [access]\nadmins = [{ADMIN}]\nguests = [{GUEST}]\n"
    );
    if local_sink {
        let mirror = dir.path().join("mirror");
        std::fs::create_dir_all(&mirror).unwrap();
        config.push_str(&format!(
            "[storage.local]\nenabled = true\npath = \"{}\"\n",
            mirror.display()
        ));
    }
    std::fs::write(dir.path().join("config.toml"), config).unwrap();
    let config = Config::load_from_home(dir.path().to_path_buf()).unwrap();
    let transport = transport.map(|mock| mock as Arc<dyn Transport>);
    let state = AppState::open(config, transport).unwrap();
    let ws = WebState::new(state.clone()).unwrap();
    Harness {
        _dir: dir,
        state,
        ws,
    }
}

impl Harness {
    async fn send(&self, request: Request<Body>) -> axum::response::Response {
        let response = routes::router(self.ws.clone())
            .oneshot(request)
            .await
            .unwrap();
        let (mut parts, body) = response.into_parts();
        let bytes = to_bytes(body, usize::MAX).await.unwrap();
        if let Ok(value) = serde_json::from_slice::<Value>(&bytes) {
            parts.extensions.insert(value);
        }
        axum::response::Response::from_parts(parts, Body::from(bytes))
    }

    async fn get(&self, path: &str, token: Option<&str>) -> axum::response::Response {
        let mut builder = Request::get(format!("{}{path}", self.state.cfg.web_base_path));
        if let Some(token) = token {
            builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        self.send(builder.body(Body::empty()).unwrap()).await
    }

    async fn get_ranged(&self, path: &str, range: &str) -> axum::response::Response {
        let request = Request::get(format!("{}{path}", self.state.cfg.web_base_path))
            .header(header::RANGE, range)
            .body(Body::empty())
            .unwrap();
        self.send(request).await
    }

    async fn json(&self, path: &str, token: &str) -> Value {
        let response = self.get(path, Some(token)).await;
        assert_eq!(response.status(), StatusCode::OK, "catalogue call failed");
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        serde_json::from_slice(&body).unwrap()
    }

    async fn token(&self, user_id: i64) -> String {
        let now = Utc::now().timestamp();
        let response = self
            .send(
                Request::post("/api/v1/app/session")
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(format!(
                        "init_data={}",
                        form_value(&init_data(user_id, now))
                    )))
                    .unwrap(),
            )
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let session: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            session["role"],
            if user_id == ADMIN { "admin" } else { "guest" }
        );
        session["token"].as_str().unwrap().to_string()
    }

    async fn body_bytes(response: axum::response::Response) -> Vec<u8> {
        to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec()
    }

    async fn body_text(response: axum::response::Response) -> String {
        String::from_utf8(Self::body_bytes(response).await).unwrap()
    }
}

fn init_data(user_id: i64, auth_date: i64) -> String {
    let user = format!(
        r#"{{"id":{user_id},"first_name":"Test","username":"tester","language_code":"en"}}"#
    );
    let mut fields = BTreeMap::new();
    fields.insert("auth_date".to_string(), auth_date.to_string());
    fields.insert("query_id".to_string(), "AAHtest".to_string());
    fields.insert("user".to_string(), user);
    let data_check = fields
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join("\n");
    let secret = hmac::sign(
        &hmac::Key::new(hmac::HMAC_SHA256, b"WebAppData"),
        BOT_TOKEN.as_bytes(),
    );
    let tag = hmac::sign(
        &hmac::Key::new(hmac::HMAC_SHA256, secret.as_ref()),
        data_check.as_bytes(),
    );
    let hash = tag
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    fields.insert("hash".to_string(), hash);
    fields
        .into_iter()
        .map(|(key, value)| format!("{key}={}", form_value(&value)))
        .collect::<Vec<_>>()
        .join("&")
}

/// One form pair, encoded exactly as `application/x-www-form-urlencoded`.
fn form_value(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// One post with one photo, a written thumbnail, and a manual tag. The import
/// time is moved far back so pinned send dates always count as current.
#[allow(clippy::too_many_arguments)]
fn post_with_items(
    harness: &Harness,
    conn: &mut nujijushi::db::sql::Connection<'_>,
    n: i32,
    rating: Rating,
    state: PostState,
    tag: &str,
    count: usize,
    author_url: Option<&str>,
) -> (i64, Vec<String>) {
    let mut media = Vec::new();
    let mut hashes = Vec::new();
    for index in 0..count {
        let bytes = format!("artwork-{n}-{index}").into_bytes();
        let ingested = harness.state.blobs.ingest_bytes(&bytes, "png").unwrap();
        let thumb = harness.state.blobs.thumb_path(&ingested.hash);
        std::fs::create_dir_all(thumb.parent().unwrap()).unwrap();
        std::fs::write(&thumb, format!("thumb-{n}-{index}").into_bytes()).unwrap();
        hashes.push(ingested.hash.clone());
        media.push(nujijushi::db::posts::NewMedia {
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
        });
    }

    let mut post = NormalizedPost::new("pixiv", n.to_string());
    post.title = Some(format!("Art {n}"));
    post.rating = rating;
    post.author = Some(PostAuthor {
        source_id: format!("artist{n}"),
        name: Some(format!("Artist {n}")),
        handle: None,
        url: author_url.map(str::to_string),
    });
    let (id, _) = posts::upsert(conn, &post, &media).unwrap();
    posts::set_state(conn, id, state).unwrap();
    tags::add_manual(conn, id, &[tag.into()]).unwrap();
    conn.execute(
        "UPDATE posts SET imported_at = ?1 WHERE id = ?2",
        nujijushi::params![nujijushi::db::fmt_ts(Utc::now() - Duration::days(40)), id],
    )
    .unwrap();
    (id, hashes)
}

fn post_with_media(
    harness: &Harness,
    conn: &mut nujijushi::db::sql::Connection<'_>,
    n: i32,
    rating: Rating,
    state: PostState,
    tag: &str,
) -> i64 {
    post_with_items(harness, conn, n, rating, state, tag, 1, None).0
}

/// Log one delivery and pin its send time.
fn deliver(
    conn: &nujijushi::db::sql::Connection<'_>,
    channel_id: i64,
    post_id: i64,
    message: i32,
    chat: Option<i64>,
    username: Option<&str>,
    sent_at: DateTime<Utc>,
) {
    queue::log_send(
        conn,
        queue::SendRecord {
            channel_id,
            queue_id: message.into(),
            post_id,
            ok: true,
            message_ids: Some(&message.to_string()),
            caption: Some("sent"),
            error: None,
            destination: Some(queue::DeliveryDestination {
                target: "@channel",
                chat_id: chat,
                username,
            }),
        },
    )
    .unwrap();
    conn.execute(
        "UPDATE sends SET sent_at = ?1 WHERE post_id = ?2 AND channel_id = ?3",
        nujijushi::params![nujijushi::db::fmt_ts(sent_at), post_id, channel_id],
    )
    .unwrap();
}

/// `date` at a fixed hour, always in the past relative to the import fixture.
fn on(date: NaiveDate, hour: u32, minute: u32) -> DateTime<Utc> {
    date.and_hms_opt(hour, minute, 0)
        .unwrap()
        .and_local_timezone(Utc)
        .unwrap()
}

fn channels(harness: &Harness) -> (i64, i64) {
    harness
        .state
        .db
        .with(|conn| {
            let public = channels::insert(conn, &Channel::new("Public Art", "@public_art"))?;
            let private = channels::insert(conn, &Channel::new("Private Art", "@private_group"))?;
            Ok((public, private))
        })
        .unwrap()
}

#[tokio::test]
async fn browse_lists_managed_channels_for_signed_in_users_only() {
    let harness = harness();
    let (public, private) = channels(&harness);

    let anonymous = harness.get("/api/v1/app/browse/channels", None).await;
    assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);
    let anonymous = harness.get("/api/v1/app/browse", None).await;
    assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);

    let admin = harness.token(ADMIN).await;
    let list = harness.json("/api/v1/app/browse/channels", &admin).await;
    let entries = list["channels"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["id"], public);
    assert_eq!(entries[0]["title"], "Public Art");
    assert_eq!(entries[1]["id"], private);
    assert_eq!(list["sfw_only"], false);

    let guest = harness.token(GUEST).await;
    let list = harness.json("/api/v1/app/browse/channels", &guest).await;
    assert_eq!(list["sfw_only"], true);
    assert!(!list["thumb_ticket"].as_str().unwrap().is_empty());

    let posts = harness.get("/api/v1/posts", Some(&guest)).await;
    assert_eq!(posts.status(), StatusCode::UNAUTHORIZED);
    let mine = harness.get("/api/v1/app/me", Some(&guest)).await;
    assert_eq!(mine.status(), StatusCode::OK);
}

#[tokio::test]
async fn catalogue_shows_published_work_with_titles_and_thumbnails() {
    let harness = harness();
    let (public, private) = channels(&harness);
    let today = Utc::now().date_naive();
    harness
        .state
        .db
        .with(|conn| {
            let good = post_with_media(
                &harness,
                conn,
                1,
                Rating::Sfw,
                PostState::Approved,
                "rainy_night",
            );
            deliver(
                conn,
                public,
                good,
                101,
                Some(PUBLIC_CHAT),
                Some("public_art"),
                on(today - chrono::Duration::days(1), 12, 0),
            );
            let private_post = post_with_media(
                &harness,
                conn,
                2,
                Rating::Sfw,
                PostState::Approved,
                "cityscape",
            );
            deliver(
                conn,
                private,
                private_post,
                202,
                Some(PRIVATE_CHAT),
                None,
                on(today, 9, 30),
            );
            let nsfw = post_with_media(
                &harness,
                conn,
                3,
                Rating::Explicit,
                PostState::Approved,
                "cityscape",
            );
            deliver(
                conn,
                public,
                nsfw,
                303,
                Some(PUBLIC_CHAT),
                Some("public_art"),
                on(today, 10, 0),
            );
            let rejected = post_with_media(
                &harness,
                conn,
                4,
                Rating::Sfw,
                PostState::Rejected,
                "cityscape",
            );
            deliver(
                conn,
                public,
                rejected,
                404,
                Some(PUBLIC_CHAT),
                Some("public_art"),
                on(today, 10, 30),
            );
            Ok(())
        })
        .unwrap();

    let guest = harness.token(GUEST).await;
    let query = format!("/api/v1/app/browse?channel={public}");
    let page = harness.json(&query, &guest).await;
    assert_eq!(page["channel"]["title"], "Public Art");
    assert_eq!(page["sfw_only"], true);
    assert_eq!(
        page["coverage_start"],
        (today - chrono::Duration::days(1)).to_string()
    );
    let entries = page["posts"].as_array().unwrap();
    assert_eq!(entries.len(), 1, "only the safe, delivered post: {page}");
    assert_eq!(entries[0]["title"], "Art 1");
    assert_eq!(entries[0]["artist"], "Artist 1");
    assert_eq!(entries[0]["tags"], serde_json::json!(["rainy_night"]));
    assert_eq!(entries[0]["url"], "https://t.me/public_art/101");
    let thumb = entries[0]["thumb"].as_str().unwrap().to_string();
    assert!(!thumb.is_empty());

    let private_page = harness
        .json(&format!("/api/v1/app/browse?channel={private}"), &guest)
        .await;
    let private_posts = private_page["posts"].as_array().unwrap();
    assert_eq!(private_posts.len(), 1);
    assert_eq!(private_posts[0]["url"], "https://t.me/c/67890/202");

    let admin = harness.token(ADMIN).await;
    let admin_page = harness.json(&query, &admin).await;
    assert_eq!(admin_page["sfw_only"], false);
    let admin_posts = admin_page["posts"].as_array().unwrap();
    assert_eq!(admin_posts.len(), 2);
    // The catalogue classifies each post so clients can keep sensitive
    // artwork behind a consent cover instead of rendering it raw.
    let safe = admin_posts
        .iter()
        .find(|post| post["title"] == "Art 1")
        .unwrap();
    assert_eq!(safe["nsfw"], false);
    let sensitive = admin_posts
        .iter()
        .find(|post| post["title"] == "Art 3")
        .unwrap();
    assert_eq!(sensitive["nsfw"], true);

    let unknown = harness
        .get("/api/v1/app/browse?channel=99", Some(&guest))
        .await;
    assert_eq!(unknown.status(), StatusCode::NOT_FOUND);
    let bad_cursor = harness
        .get("/api/v1/app/browse?cursor=bogus", Some(&guest))
        .await;
    assert_eq!(bad_cursor.status(), StatusCode::BAD_REQUEST);

    // The catalogue's thumbnail ticket serves images, never full media.
    let ticket = page["thumb_ticket"].as_str().unwrap();
    let image = harness
        .get(&format!("/thumb/{thumb}?t={ticket}"), None)
        .await;
    assert_eq!(image.status(), StatusCode::OK);
    assert_eq!(image.headers()[header::CONTENT_TYPE], "image/webp");
    let media = harness
        .get(&format!("/media/{thumb}?t={ticket}"), None)
        .await;
    assert_eq!(media.status(), StatusCode::SEE_OTHER);
    let forged = harness.get(&format!("/thumb/{thumb}?t=forged"), None).await;
    assert_eq!(forged.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn catalogue_flags_sensitive_posts_from_media_and_tag_rules() {
    let harness = harness();
    let (public, _private) = channels(&harness);
    let today = Utc::now().date_naive();
    harness
        .state
        .db
        .with(|conn| {
            // A SFW post whose media row alone is marked sensitive.
            let (flagged, hashes) = post_with_items(
                &harness,
                conn,
                1,
                Rating::Sfw,
                PostState::Approved,
                "rainy_night",
                1,
                None,
            );
            conn.execute(
                "UPDATE media SET sensitive = 1 WHERE post_id = ?1 AND blob_hash = ?2",
                nujijushi::params![flagged, hashes[0]],
            )
            .unwrap();
            deliver(
                conn,
                public,
                flagged,
                111,
                Some(PUBLIC_CHAT),
                Some("public_art"),
                on(today, 9, 0),
            );
            // A SFW post that a tag rule pushes behind the NSFW decision.
            let ruled = post_with_media(
                &harness,
                conn,
                2,
                Rating::Sfw,
                PostState::Approved,
                "rainy_night",
            );
            conn.execute(
                "INSERT INTO tag_rules (tag, action) VALUES ('rainy_night', 'nsfw')",
                [],
            )
            .unwrap();
            deliver(
                conn,
                public,
                ruled,
                222,
                Some(PUBLIC_CHAT),
                Some("public_art"),
                on(today, 9, 30),
            );
            // A plain safe post stays uncovered.
            let plain = post_with_media(
                &harness,
                conn,
                3,
                Rating::Sfw,
                PostState::Approved,
                "cityscape",
            );
            deliver(
                conn,
                public,
                plain,
                333,
                Some(PUBLIC_CHAT),
                Some("public_art"),
                on(today, 10, 0),
            );
            Ok(())
        })
        .unwrap();

    let admin = harness.token(ADMIN).await;
    let page = harness
        .json(&format!("/api/v1/app/browse?channel={public}"), &admin)
        .await;
    let posts = page["posts"].as_array().unwrap();
    assert_eq!(posts.len(), 3, "admins see everything that was delivered");
    let flags: BTreeMap<String, bool> = posts
        .iter()
        .map(|post| {
            (
                post["title"].as_str().unwrap().to_string(),
                post["nsfw"].as_bool().unwrap(),
            )
        })
        .collect();
    assert!(flags["Art 1"], "sensitive media flags the post");
    assert!(flags["Art 2"], "an nsfw tag rule flags the post");
    assert!(!flags["Art 3"], "plain posts stay uncovered");
}

#[tokio::test]
async fn catalogue_filters_search_tags_and_dates_with_a_stable_cursor() {
    let harness = harness();
    let (public, _private) = channels(&harness);
    let today = Utc::now().date_naive();
    harness
        .state
        .db
        .with(|conn| {
            for n in 1..=26 {
                let post = post_with_media(
                    &harness,
                    conn,
                    n,
                    Rating::Sfw,
                    PostState::Approved,
                    if n % 2 == 0 {
                        "cityscape"
                    } else {
                        "rainy_night"
                    },
                );
                deliver(
                    conn,
                    public,
                    post,
                    1000 + n,
                    Some(PUBLIC_CHAT),
                    Some("public_art"),
                    on(today, 11, 0) - Duration::minutes(i64::from(n)),
                );
            }
            Ok(())
        })
        .unwrap();

    let guest = harness.token(GUEST).await;
    let first = harness
        .json(&format!("/api/v1/app/browse?channel={public}"), &guest)
        .await;
    let entries = first["posts"].as_array().unwrap();
    assert_eq!(entries.len(), 24, "the page size");
    let cursor = first["next_cursor"].as_str().unwrap().to_string();
    let second = harness
        .json(
            &format!(
                "/api/v1/app/browse?channel={public}&cursor={}",
                form_value(&cursor)
            ),
            &guest,
        )
        .await;
    let rest = second["posts"].as_array().unwrap();
    assert_eq!(rest.len(), 2);
    assert!(second["next_cursor"].is_null());
    let ids: Vec<i64> = entries
        .iter()
        .chain(rest)
        .map(|post| post["message_id"].as_i64().unwrap())
        .collect();
    let mut unique = ids.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), ids.len(), "no post repeats across pages");
    assert_eq!(
        first["tags"], second["tags"],
        "suggestions stay stable while paging"
    );

    let filtered = harness
        .json(
            &format!("/api/v1/app/browse?channel={public}&tags=cityscape"),
            &guest,
        )
        .await;
    assert_eq!(filtered["posts"].as_array().unwrap().len(), 13);
    let none = harness
        .json(
            &format!("/api/v1/app/browse?channel={public}&tags=cityscape,rainy_night"),
            &guest,
        )
        .await;
    assert!(none["posts"].as_array().unwrap().is_empty());

    let found = harness
        .json(
            &format!(
                "/api/v1/app/browse?channel={public}&q={}",
                form_value("Art 7")
            ),
            &guest,
        )
        .await;
    assert_eq!(found["posts"].as_array().unwrap().len(), 1);

    // Calendar dates bound the page: everything here was sent today, and a
    // delivery pinned to yesterday appears only when the range includes it.
    let today_only = harness
        .json(
            &format!("/api/v1/app/browse?channel={public}&since={today}&until={today}"),
            &guest,
        )
        .await;
    assert_eq!(today_only["posts"].as_array().unwrap().len(), 24);
    assert!(today_only["next_cursor"].is_string(), "more pages remain");
    let yesterday = harness
        .json(
            &format!(
                "/api/v1/app/browse?channel={public}&since={}&until={}",
                today - chrono::Duration::days(1),
                today - chrono::Duration::days(1)
            ),
            &guest,
        )
        .await;
    assert!(yesterday["posts"].as_array().unwrap().is_empty());
    let inverted = harness
        .get(
            &format!(
                "/api/v1/app/browse?channel={public}&since={}&until={}",
                today,
                today - chrono::Duration::days(1)
            ),
            Some(&guest),
        )
        .await;
    assert_eq!(inverted.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn catalogue_marks_and_hides_ai_generated_posts() {
    let harness = harness();
    let (public, _private) = channels(&harness);
    let today = Utc::now().date_naive();
    harness
        .state
        .db
        .with(|conn| {
            let manual = post_with_media(
                &harness,
                conn,
                1,
                Rating::Sfw,
                PostState::Approved,
                tags::AI_GENERATED,
            );
            deliver(
                conn,
                public,
                manual,
                101,
                Some(PUBLIC_CHAT),
                Some("public_art"),
                on(today, 12, 0),
            );
            // The artist carries the tag; the post itself only has a subject tag.
            let inherited = post_with_media(
                &harness,
                conn,
                2,
                Rating::Sfw,
                PostState::Approved,
                "cityscape",
            );
            conn.execute(
                "INSERT OR IGNORE INTO artist_tags (author_id, tag_id) \
                 SELECT p.author_id, t.id FROM posts p JOIN tags t ON t.name = ?2 \
                 WHERE p.id = ?1",
                nujijushi::params![inherited, tags::AI_GENERATED],
            )?;
            deliver(
                conn,
                public,
                inherited,
                102,
                Some(PUBLIC_CHAT),
                Some("public_art"),
                on(today, 11, 0),
            );
            let plain = post_with_media(
                &harness,
                conn,
                3,
                Rating::Sfw,
                PostState::Approved,
                "cityscape",
            );
            deliver(
                conn,
                public,
                plain,
                103,
                Some(PUBLIC_CHAT),
                Some("public_art"),
                on(today, 10, 0),
            );
            Ok(())
        })
        .unwrap();

    let guest = harness.token(GUEST).await;
    let query = format!("/api/v1/app/browse?channel={public}");
    let page = harness.json(&query, &guest).await;
    let posts = page["posts"].as_array().unwrap();
    assert_eq!(posts.len(), 3);
    assert_eq!(
        posts
            .iter()
            .map(|post| post["ai_generated"].as_bool().unwrap())
            .collect::<Vec<_>>(),
        vec![true, true, false],
        "manual and artist-inherited tags both mark a post"
    );
    let count = |name: &str| {
        page["tags"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tag| tag["name"] == name)
            .map(|tag| tag["count"].as_i64().unwrap())
    };
    assert_eq!(count(tags::AI_GENERATED), Some(2));
    assert_eq!(count("cityscape"), Some(2));

    let hidden = harness.json(&format!("{query}&hide_ai=true"), &guest).await;
    let posts = hidden["posts"].as_array().unwrap();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0]["message_id"], 103);
    assert_eq!(posts[0]["ai_generated"], false);
    assert!(hidden["next_cursor"].is_null());
    let facets = hidden["tags"].as_array().unwrap();
    assert_eq!(
        facets.len(),
        1,
        "hidden posts leave the tag counts: {hidden}"
    );
    assert_eq!(facets[0]["name"], "cityscape");
    assert_eq!(facets[0]["count"], 1);

    // The preference is a filter, not an access rule: admins may use it too.
    let admin = harness.token(ADMIN).await;
    let admin_hidden = harness.json(&format!("{query}&hide_ai=true"), &admin).await;
    assert_eq!(admin_hidden["posts"].as_array().unwrap().len(), 1);

    let invalid = harness
        .get(&format!("{query}&hide_ai=maybe"), Some(&guest))
        .await;
    assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn hiding_ai_posts_keeps_pages_and_facets_consistent() {
    let harness = harness();
    let (public, _private) = channels(&harness);
    let today = Utc::now().date_naive();
    harness
        .state
        .db
        .with(|conn| {
            for n in 1..=30 {
                let ai = n % 2 == 0;
                let post = post_with_media(
                    &harness,
                    conn,
                    n,
                    Rating::Sfw,
                    PostState::Approved,
                    if ai { tags::AI_GENERATED } else { "cityscape" },
                );
                deliver(
                    conn,
                    public,
                    post,
                    2000 + n,
                    Some(PUBLIC_CHAT),
                    Some("public_art"),
                    on(today, 11, 0) - Duration::minutes(i64::from(n)),
                );
            }
            Ok(())
        })
        .unwrap();

    let guest = harness.token(GUEST).await;
    let query = format!("/api/v1/app/browse?channel={public}");
    let first = harness.json(&query, &guest).await;
    assert_eq!(first["posts"].as_array().unwrap().len(), 24);
    let cursor = first["next_cursor"].as_str().unwrap();
    let second = harness
        .json(&format!("{query}&cursor={}", form_value(cursor)), &guest)
        .await;
    assert_eq!(second["posts"].as_array().unwrap().len(), 6);

    // Hiding happens in SQL before the page limit, so the 15 safe posts fit on
    // one page and the tag counts describe exactly what the guest can see.
    let hidden = harness.json(&format!("{query}&hide_ai=true"), &guest).await;
    let posts = hidden["posts"].as_array().unwrap();
    assert_eq!(posts.len(), 15);
    assert!(hidden["next_cursor"].is_null());
    assert!(posts.iter().all(|post| post["ai_generated"] == false));
    let facets = hidden["tags"].as_array().unwrap();
    assert_eq!(facets.len(), 1);
    assert_eq!(facets[0]["name"], "cityscape");
    assert_eq!(facets[0]["count"], 15);
}

#[tokio::test]
async fn catalogue_full_size_links_serve_only_eligible_items() {
    let harness = harness();
    let (public, _private) = channels(&harness);
    let today = Utc::now().date_naive();
    let (good, good_hash, nsfw_hash, rejected_hash, orphan_hash) = harness
        .state
        .db
        .with(|conn| {
            let (good, good_hashes) = post_with_items(
                &harness,
                conn,
                1,
                Rating::Sfw,
                PostState::Approved,
                "rainy_night",
                1,
                Some("https://example.com/artists/mika"),
            );
            deliver(
                conn,
                public,
                good,
                101,
                Some(PUBLIC_CHAT),
                Some("public_art"),
                on(today, 12, 0),
            );
            let (nsfw, nsfw_hashes) = post_with_items(
                &harness,
                conn,
                2,
                Rating::Explicit,
                PostState::Approved,
                "cityscape",
                1,
                None,
            );
            deliver(
                conn,
                public,
                nsfw,
                202,
                Some(PUBLIC_CHAT),
                Some("public_art"),
                on(today, 11, 0),
            );
            let (rejected, rejected_hashes) = post_with_items(
                &harness,
                conn,
                3,
                Rating::Sfw,
                PostState::Rejected,
                "cityscape",
                1,
                None,
            );
            deliver(
                conn,
                public,
                rejected,
                303,
                Some(PUBLIC_CHAT),
                Some("public_art"),
                on(today, 10, 0),
            );
            let (_orphan, orphan_hashes) = post_with_items(
                &harness,
                conn,
                4,
                Rating::Sfw,
                PostState::Approved,
                "cityscape",
                1,
                None,
            );
            Ok((
                good,
                good_hashes[0].clone(),
                nsfw_hashes[0].clone(),
                rejected_hashes[0].clone(),
                orphan_hashes[0].clone(),
            ))
        })
        .unwrap();

    let guest = harness.token(GUEST).await;
    let query = format!("/api/v1/app/browse?channel={public}");
    let page = harness.json(&query, &guest).await;
    let entries = page["posts"].as_array().unwrap();
    assert_eq!(entries.len(), 1, "only the safe delivered post: {page}");
    let entry = &entries[0];
    assert_eq!(entry["artist_url"], "https://example.com/artists/mika");
    let items = entry["media"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["hash"], good_hash);
    assert_eq!(items[0]["is_video"], false);
    assert!(items[0]["poster"].is_null());
    let token = items[0]["token"].as_str().unwrap().to_string();
    assert!(!token.is_empty());

    let url = format!("/browse-media/{good_hash}?t={}", form_value(&token));
    let image = harness.get(&url, None).await;
    assert_eq!(image.status(), StatusCode::OK);
    assert_eq!(image.headers()[header::CONTENT_TYPE], "image/png");
    assert_eq!(image.headers()[header::CACHE_CONTROL], "private, no-store");
    assert_eq!(image.headers()[header::ACCEPT_RANGES], "bytes");
    assert_eq!(image.headers()[header::CONTENT_LENGTH], "11");
    assert_eq!(
        Harness::body_bytes(image).await,
        b"artwork-1-0".to_vec(),
        "the full-size archived bytes, not the thumbnail"
    );

    // A range request streams just that slice, which keeps video seeking cheap.
    let ranged = harness.get_ranged(&url, "bytes=0-4").await;
    assert_eq!(ranged.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(ranged.headers()[header::CONTENT_RANGE], "bytes 0-4/11");
    assert_eq!(ranged.headers()[header::CACHE_CONTROL], "private, no-store");
    assert_eq!(Harness::body_bytes(ranged).await, b"artwo".to_vec());
    let unsatisfiable = harness.get_ranged(&url, "bytes=99-").await;
    assert_eq!(unsatisfiable.status(), StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(unsatisfiable.headers()[header::CONTENT_RANGE], "bytes */11");

    // The ticket names one hash: another archived file, another post's media,
    // a changed path or a forged token never widens it.
    for rejected in [
        format!("/browse-media/{rejected_hash}?t={}", form_value(&token)),
        format!("/browse-media/{orphan_hash}?t={}", form_value(&token)),
        format!("/browse-media/{good_hash}"),
        format!("/browse-media/{good_hash}?t=forged"),
        format!(
            "/browse-media/{good_hash}?t={}",
            form_value(&format!("{token}x"))
        ),
    ] {
        assert_eq!(
            harness.get(&rejected, None).await.status(),
            StatusCode::NOT_FOUND,
            "{rejected} must not serve"
        );
    }

    // The catalogue ticket is not an archive media ticket: the normal route
    // still requires an admin session.
    let admin_only = harness
        .get(
            &format!("/media/{good_hash}?t={}", form_value(&token)),
            None,
        )
        .await;
    assert_eq!(admin_only.status(), StatusCode::SEE_OTHER);

    // An admin who may browse sensitive posts receives a scoped link for them.
    let admin = harness.token(ADMIN).await;
    let admin_page = harness.json(&query, &admin).await;
    let admin_entries = admin_page["posts"].as_array().unwrap();
    assert_eq!(admin_entries.len(), 2);
    let nsfw_entry = admin_entries
        .iter()
        .find(|entry| entry["message_id"] == 202)
        .expect("the sensitive post");
    let nsfw_item = &nsfw_entry["media"].as_array().unwrap()[0];
    assert_eq!(nsfw_item["hash"], nsfw_hash);
    let nsfw_token = nsfw_item["token"].as_str().unwrap();
    let sensitive = harness
        .get(
            &format!("/browse-media/{nsfw_hash}?t={}", form_value(nsfw_token)),
            None,
        )
        .await;
    assert_eq!(sensitive.status(), StatusCode::OK);

    // Rejecting the post revokes the outstanding link without server state.
    harness
        .state
        .db
        .with(|conn| posts::set_state(conn, good, PostState::Rejected))
        .unwrap();
    let revoked = harness.get(&url, None).await;
    assert_eq!(revoked.status(), StatusCode::NOT_FOUND);
    assert_eq!(revoked.headers()[header::CACHE_CONTROL], "no-store");
}

#[tokio::test]
async fn catalogue_links_only_safe_author_urls() {
    let harness = harness();
    let (public, _private) = channels(&harness);
    let today = Utc::now().date_naive();
    let cases = [
        (
            Some("https://example.com/artists/a"),
            Some("https://example.com/artists/a"),
        ),
        (
            Some("http://example.com/artists/b"),
            Some("http://example.com/artists/b"),
        ),
        (Some("javascript:alert(1)"), None),
        (Some("/relative/path"), None),
        (Some("https://user:pass@example.com/a"), None),
        (Some("ftp://example.com/a"), None),
        (None, None),
    ];
    harness
        .state
        .db
        .with(|conn| {
            for (index, (author_url, _)) in cases.iter().enumerate() {
                let n = index as i32 + 10;
                let post = post_with_items(
                    &harness,
                    conn,
                    n,
                    Rating::Sfw,
                    PostState::Approved,
                    "safe",
                    1,
                    *author_url,
                )
                .0;
                deliver(
                    conn,
                    public,
                    post,
                    500 + n,
                    Some(PUBLIC_CHAT),
                    Some("public_art"),
                    on(today, 10, 0) - Duration::minutes(i64::from(n)),
                );
            }
            Ok(())
        })
        .unwrap();

    let guest = harness.token(GUEST).await;
    let page = harness
        .json(&format!("/api/v1/app/browse?channel={public}"), &guest)
        .await;
    let entries = page["posts"].as_array().unwrap();
    assert_eq!(entries.len(), cases.len());
    for (entry, (_, expected)) in entries.iter().zip(cases) {
        assert_eq!(entry["artist_url"].as_str(), expected);
    }
}

#[tokio::test]
async fn full_size_links_stop_serving_hidden_and_mirrored_media() {
    let harness = harness();
    let (public, _private) = channels(&harness);
    let today = Utc::now().date_naive();
    let (post, hashes) = harness
        .state
        .db
        .with(|conn| {
            let (post, hashes) = post_with_items(
                &harness,
                conn,
                20,
                Rating::Sfw,
                PostState::Approved,
                "hidden",
                2,
                None,
            );
            deliver(
                conn,
                public,
                post,
                700,
                Some(PUBLIC_CHAT),
                Some("public_art"),
                on(today, 9, 0),
            );
            Ok((post, hashes))
        })
        .unwrap();

    let guest = harness.token(GUEST).await;
    let page = harness
        .json(&format!("/api/v1/app/browse?channel={public}"), &guest)
        .await;
    let items = page["posts"][0]["media"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    let tokens: Vec<String> = items
        .iter()
        .map(|item| item["token"].as_str().unwrap().to_string())
        .collect();

    // Hiding the first source stops its already-issued link at serve time, and
    // the next catalogue page leaves it out entirely.
    harness
        .state
        .db
        .with(|conn| {
            conn.execute(
                "INSERT INTO media_hidden_sources (post_id, blob_hash, occurrence) VALUES (?1, ?2, 0)",
                nujijushi::params![post, hashes[0]],
            )?;
            Ok(())
        })
        .unwrap();
    let hidden = harness
        .get(
            &format!("/browse-media/{}?t={}", hashes[0], form_value(&tokens[0])),
            None,
        )
        .await;
    assert_eq!(hidden.status(), StatusCode::NOT_FOUND);
    let shown = harness
        .get(
            &format!("/browse-media/{}?t={}", hashes[1], form_value(&tokens[1])),
            None,
        )
        .await;
    assert_eq!(shown.status(), StatusCode::OK);
    let page = harness
        .json(&format!("/api/v1/app/browse?channel={public}"), &guest)
        .await;
    let visible = page["posts"][0]["media"].as_array().unwrap();
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0]["hash"], hashes[1]);
}

#[tokio::test]
async fn full_size_links_read_mirrors_without_leaking_them() {
    let harness = harness_with_storage_local(true);
    let mirror = harness
        .state
        .cfg
        .storage
        .local
        .as_ref()
        .unwrap()
        .path
        .clone();
    let (public, _private) = channels(&harness);
    let today = Utc::now().date_naive();
    let (post, hash) = harness
        .state
        .db
        .with(|conn| {
            let (post, hashes) = post_with_items(
                &harness,
                conn,
                30,
                Rating::Sfw,
                PostState::Approved,
                "mirrored",
                1,
                None,
            );
            deliver(
                conn,
                public,
                post,
                800,
                Some(PUBLIC_CHAT),
                Some("public_art"),
                on(today, 8, 0),
            );
            Ok((post, hashes[0].clone()))
        })
        .unwrap();

    let guest = harness.token(GUEST).await;
    let page = harness
        .json(&format!("/api/v1/app/browse?channel={public}"), &guest)
        .await;
    let item = &page["posts"][0]["media"][0];
    assert_eq!(item["hash"], hash);
    let token = item["token"].as_str().unwrap();
    let url = format!("/browse-media/{hash}?t={}", form_value(token));

    let bytes = b"artwork-30-0".to_vec();
    let key = "art/pixiv/mirrored/00.png";
    let target = mirror.join(key);
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(&target, &bytes).unwrap();
    harness
        .state
        .db
        .with(|conn| {
            conn.execute(
                "INSERT INTO mirror_files (post_id, sink, role, blob_hash, object_key, bytes) \
                 VALUES (?1, 'local', 'published', ?2, ?3, ?4)",
                nujijushi::params![post, hash, key, bytes.len() as i64],
            )?;
            Ok(())
        })
        .unwrap();
    std::fs::remove_file(harness.state.blobs.path_for(&hash, "png")).unwrap();

    let served = harness.get(&url, None).await;
    assert_eq!(served.status(), StatusCode::OK);
    assert_eq!(served.headers()[header::CONTENT_TYPE], "image/png");
    assert_eq!(served.headers()[header::CACHE_CONTROL], "private, no-store");
    assert_eq!(Harness::body_bytes(served).await, bytes);

    // A corrupt object fails closed and its response names no sink, path or
    // key that could be used to probe the mirror directly.
    std::fs::write(&target, b"not-the-archived-bytes").unwrap();
    let corrupt = harness.get(&url, None).await;
    assert_eq!(corrupt.status(), StatusCode::BAD_GATEWAY);
    assert_eq!(corrupt.headers()[header::CACHE_CONTROL], "no-store");
    let text = Harness::body_text(corrupt).await;
    assert_eq!(text, "The archived file could not be read");
    assert!(!text.contains(key));
    assert!(!text.contains(&mirror.display().to_string()));
}

#[tokio::test]
async fn private_channel_full_size_links_require_live_membership() {
    let mock = Arc::new(MockTransport::new());
    let harness = harness_with_transport(mock.clone());
    let (public, private) = channels(&harness);
    let today = Utc::now().date_naive();
    harness
        .state
        .db
        .with(|conn| {
            let public_post = post_with_items(
                &harness,
                conn,
                40,
                Rating::Sfw,
                PostState::Approved,
                "public",
                1,
                None,
            )
            .0;
            deliver(
                conn,
                public,
                public_post,
                900,
                Some(PUBLIC_CHAT),
                Some("public_art"),
                on(today, 9, 0),
            );
            let private_post = post_with_items(
                &harness,
                conn,
                41,
                Rating::Sfw,
                PostState::Approved,
                "private",
                1,
                None,
            )
            .0;
            deliver(
                conn,
                private,
                private_post,
                901,
                Some(PRIVATE_CHAT),
                None,
                on(today, 9, 0),
            );
            Ok(())
        })
        .unwrap();

    let guest = harness.token(GUEST).await;
    // The card stays visible, but a guest the mock does not list as a member
    // gets no full-size links for the private delivery.
    let private_page = harness
        .json(&format!("/api/v1/app/browse?channel={private}"), &guest)
        .await;
    assert_eq!(private_page["posts"].as_array().unwrap().len(), 1);
    assert_eq!(private_page["posts"][0]["url"], "https://t.me/c/67890/901");
    assert!(
        private_page["posts"][0]["media"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // Public links are unaffected by channel membership.
    let public_page = harness
        .json(&format!("/api/v1/app/browse?channel={public}"), &guest)
        .await;
    assert_eq!(
        public_page["posts"][0]["media"].as_array().unwrap().len(),
        1
    );

    // A live member gets a scoped link that serves.
    mock.set_chat_member(&PRIVATE_CHAT.to_string(), GUEST, true);
    let private_page = harness
        .json(&format!("/api/v1/app/browse?channel={private}"), &guest)
        .await;
    let item = &private_page["posts"][0]["media"][0];
    let token = item["token"].as_str().unwrap();
    let hash = item["hash"].as_str().unwrap();
    let url = format!("/browse-media/{hash}?t={}", form_value(token));
    assert_eq!(harness.get(&url, None).await.status(), StatusCode::OK);

    // The check happens when the link is minted: losing membership later does
    // not revoke an already-issued link before it expires.
    mock.set_chat_member(&PRIVATE_CHAT.to_string(), GUEST, false);
    assert_eq!(harness.get(&url, None).await.status(), StatusCode::OK);

    // Admins bypass the membership gate entirely.
    let admin = harness.token(ADMIN).await;
    let admin_page = harness
        .json(&format!("/api/v1/app/browse?channel={private}"), &admin)
        .await;
    assert_eq!(admin_page["posts"][0]["media"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn private_channel_full_size_links_fail_closed_without_transport() {
    let harness = harness();
    let (_public, private) = channels(&harness);
    let today = Utc::now().date_naive();
    harness
        .state
        .db
        .with(|conn| {
            let post = post_with_items(
                &harness,
                conn,
                42,
                Rating::Sfw,
                PostState::Approved,
                "private",
                1,
                None,
            )
            .0;
            deliver(
                conn,
                private,
                post,
                902,
                Some(PRIVATE_CHAT),
                None,
                on(today, 9, 0),
            );
            Ok(())
        })
        .unwrap();

    let guest = harness.token(GUEST).await;
    let page = harness
        .json(&format!("/api/v1/app/browse?channel={private}"), &guest)
        .await;
    assert_eq!(page["posts"].as_array().unwrap().len(), 1);
    assert!(page["posts"][0]["media"].as_array().unwrap().is_empty());

    // Admins never need the membership lookup.
    let admin = harness.token(ADMIN).await;
    let page = harness
        .json(&format!("/api/v1/app/browse?channel={private}"), &admin)
        .await;
    assert_eq!(page["posts"][0]["media"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn protected_channels_never_offer_browse_full_size() {
    let harness = harness();
    let (public, _private) = channels(&harness);
    let today = Utc::now().date_naive();
    let (_post, hash) = harness
        .state
        .db
        .with(|conn| {
            let (post, hashes) = post_with_items(
                &harness,
                conn,
                43,
                Rating::Sfw,
                PostState::Approved,
                "protected",
                1,
                None,
            );
            deliver(
                conn,
                public,
                post,
                903,
                Some(PUBLIC_CHAT),
                Some("public_art"),
                on(today, 9, 0),
            );
            Ok((post, hashes[0].clone()))
        })
        .unwrap();

    let guest = harness.token(GUEST).await;
    let page = harness
        .json(&format!("/api/v1/app/browse?channel={public}"), &guest)
        .await;
    let item = &page["posts"][0]["media"][0];
    assert_eq!(item["hash"], hash);
    let token = item["token"].as_str().unwrap();
    let url = format!("/browse-media/{hash}?t={}", form_value(token));
    assert_eq!(harness.get(&url, None).await.status(), StatusCode::OK);

    // Switching protection on revokes the already-issued link at serve time
    // and suppresses new links for every role.
    harness
        .state
        .db
        .with(|conn| {
            conn.execute("UPDATE channels SET protect = 1 WHERE id = ?1", [public])?;
            Ok(())
        })
        .unwrap();
    assert_eq!(
        harness.get(&url, None).await.status(),
        StatusCode::NOT_FOUND
    );
    let page = harness
        .json(&format!("/api/v1/app/browse?channel={public}"), &guest)
        .await;
    assert!(page["posts"][0]["media"].as_array().unwrap().is_empty());
    let admin = harness.token(ADMIN).await;
    let page = harness
        .json(&format!("/api/v1/app/browse?channel={public}"), &admin)
        .await;
    assert!(page["posts"][0]["media"].as_array().unwrap().is_empty());

    // Turning protection off mints links again.
    harness
        .state
        .db
        .with(|conn| {
            conn.execute("UPDATE channels SET protect = 0 WHERE id = ?1", [public])?;
            Ok(())
        })
        .unwrap();
    let page = harness
        .json(&format!("/api/v1/app/browse?channel={public}"), &guest)
        .await;
    assert_eq!(page["posts"][0]["media"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn catalogue_filters_by_current_artist_group_not_matching_names() {
    let harness = harness();
    let (public, _private) = channels(&harness);
    let today = Utc::now().date_naive();
    let (linked_a, linked_b, same_name) = harness
        .state
        .db
        .with(|conn| {
            let a = post_with_media(
                &harness,
                conn,
                11,
                Rating::Sfw,
                PostState::Approved,
                "shared_tag",
            );
            let b = post_with_media(
                &harness,
                conn,
                12,
                Rating::Sfw,
                PostState::Approved,
                "shared_tag",
            );
            let c = post_with_media(
                &harness,
                conn,
                13,
                Rating::Sfw,
                PostState::Approved,
                "other_tag",
            );
            let author_ids =
                [a, b, c].map(|post| posts::get(conn, post).unwrap().author.unwrap().id);
            let [a_author, b_author, c_author] = author_ids;
            // All three accounts are called the same thing; only two are linked.
            for id in [a_author, b_author, c_author] {
                conn.execute("UPDATE authors SET name = 'Same Name' WHERE id = ?1", [id])
                    .unwrap();
            }
            conn.execute("INSERT INTO artist_groups (id) VALUES (1)", [])
                .unwrap();
            conn.execute(
                "INSERT INTO artist_group_members (author_id, group_id) VALUES (?1, 1), (?2, 1)",
                [a_author, b_author],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO artist_group_owners (group_id, author_id) VALUES (1, ?1)",
                [a_author],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO artist_profiles (author_id, name, description)
                 VALUES (?1, 'Shared Name', 'Private curator note')",
                [a_author],
            )
            .unwrap();
            for (post, message) in [(a, 201), (b, 202), (c, 203)] {
                deliver(
                    conn,
                    public,
                    post,
                    message,
                    Some(PUBLIC_CHAT),
                    Some("public_art"),
                    on(today, 10, 0),
                );
            }
            Ok((a_author, b_author, c_author))
        })
        .unwrap();

    let guest = harness.token(GUEST).await;
    let titles = |body: &Value| -> Vec<String> {
        let mut titles: Vec<String> = body["posts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|post| post["title"].as_str().unwrap().to_string())
            .collect();
        titles.sort();
        titles
    };
    // Either linked account names the whole artist; the shared name is shown,
    // and the private description never reaches the catalogue.
    for id in [linked_a, linked_b] {
        let body = harness
            .json(
                &format!("/api/v1/app/browse?channel={public}&artist={id}"),
                &guest,
            )
            .await;
        assert_eq!(titles(&body), ["Art 11", "Art 12"], "{id}");
        for post in body["posts"].as_array().unwrap() {
            assert_eq!(post["artist"], "Shared Name");
        }
        assert!(!body.to_string().contains("Private curator note"), "{body}");
    }
    // An unrelated account with the same name is not swept in.
    let unrelated = harness
        .json(
            &format!("/api/v1/app/browse?channel={public}&artist={same_name}"),
            &guest,
        )
        .await;
    assert_eq!(titles(&unrelated), ["Art 13"]);
    assert_eq!(unrelated["posts"][0]["artist"], "Same Name");

    // A missing artist is empty, never the whole channel; a bad id is a 400.
    let missing = harness
        .json(
            &format!("/api/v1/app/browse?channel={public}&artist=999"),
            &guest,
        )
        .await;
    assert!(missing["posts"].as_array().unwrap().is_empty());
    assert!(missing["tags"].as_array().unwrap().is_empty());
    let bad = harness
        .get(
            &format!("/api/v1/app/browse?channel={public}&artist=0"),
            Some(&guest),
        )
        .await;
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);
    let bad = harness
        .get(
            &format!("/api/v1/app/browse?channel={public}&artist=-4"),
            Some(&guest),
        )
        .await;
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);
}
