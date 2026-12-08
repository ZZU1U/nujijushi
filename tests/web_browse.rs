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
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("config.toml"),
        format!(
            "[telegram]\nbot_token = \"{BOT_TOKEN}\"\n[web]\ntoken = 'test-ui-token'\n\
             [access]\nadmins = [{ADMIN}]\nguests = [{GUEST}]\n"
        ),
    )
    .unwrap();
    let config = Config::load_from_home(dir.path().to_path_buf()).unwrap();
    let state = AppState::open(config, None).unwrap();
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
fn post_with_media(
    harness: &Harness,
    conn: &mut rusqlite::Connection,
    n: i32,
    rating: Rating,
    state: PostState,
    tag: &str,
) -> i64 {
    let bytes = format!("artwork-{n}").into_bytes();
    let ingested = harness.state.blobs.ingest_bytes(&bytes, "png").unwrap();
    let thumb = harness.state.blobs.thumb_path(&ingested.hash);
    std::fs::create_dir_all(thumb.parent().unwrap()).unwrap();
    std::fs::write(&thumb, format!("thumb-{n}").into_bytes()).unwrap();

    let mut post = NormalizedPost::new("pixiv", n.to_string());
    post.title = Some(format!("Art {n}"));
    post.rating = rating;
    post.author = Some(PostAuthor {
        source_id: format!("artist{n}"),
        name: Some(format!("Artist {n}")),
        handle: None,
        url: None,
    });
    let media = vec![nujijushi::db::posts::NewMedia {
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
    }];
    let (id, _) = posts::upsert(conn, &post, &media).unwrap();
    posts::set_state(conn, id, state).unwrap();
    tags::add_manual(conn, id, &[tag.into()]).unwrap();
    conn.execute(
        "UPDATE posts SET imported_at = ?1 WHERE id = ?2",
        rusqlite::params![nujijushi::db::fmt_ts(Utc::now() - Duration::days(40)), id],
    )
    .unwrap();
    id
}

/// Log one delivery and pin its send time.
fn deliver(
    conn: &rusqlite::Connection,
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
        rusqlite::params![nujijushi::db::fmt_ts(sent_at), post_id, channel_id],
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
    assert_eq!(admin_page["posts"].as_array().unwrap().len(), 2);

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
