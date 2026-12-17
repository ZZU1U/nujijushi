use std::io::Cursor;

use axum::{
    Json, Router,
    body::Bytes,
    extract::Query,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Redirect},
    routing::get,
};
use serde_json::{Value, json};

use super::*;

fn fixture() -> Value {
    serde_json::from_str(include_str!(
        "../../../tests/fixtures/patreon_native_post.json"
    ))
    .unwrap()
}

fn bootstrap(key: &str, data: Value) -> String {
    let envelope =
        json!({"props":{"pageProps":{"bootstrapEnvelope":{"pageBootstrap":{key: data}}}}});
    format!(r#"<script id="__NEXT_DATA__" type="application/json">{envelope}</script>"#)
}

async fn server() -> (tempfile::TempDir, Config, tokio::task::JoinHandle<()>) {
    let img = || {
        let mut data = Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(5, 4)
            .write_to(&mut data, image::ImageFormat::Png)
            .unwrap();
        data.into_inner()
    };
    let route = Router::new()
        .route("/posts/88", get(|headers: HeaderMap| async move {
            let mut post = fixture();
            post["data"]["attributes"]["current_user_can_view"] = json!(headers.get("cookie")
                .is_some_and(|value| value == "session_id=member"));
            bootstrap("post", post)
        }))
        .route("/posts/99", get(|| async { "no bootstrap available" }))
        .route("/posts/66", get(|| async {
            let mut post = fixture();
            post["data"]["id"] = json!("66");
            post["data"]["attributes"]["post_type"] = json!("video_file");
            post["data"]["attributes"]["post_file"] =
                json!({"url":"https://stream.mux.com/fixture.m3u8"});
            bootstrap("post", post)
        }))
        .route("/api/posts/99", get(|| async {
            let mut post = fixture();
            post["data"]["id"] = json!("99");
            post["data"]["attributes"]["url"] = json!("/posts/public-99");
            post["data"]["relationships"]["attachments_media"] = Value::Null;
            Json(post)
        }))
        .route("/file", get(|headers: HeaderMap| async move {
            assert_eq!(headers.get("cookie").unwrap(), "session_id=member");
            Redirect::temporary("https://c10.patreonusercontent.com/files/video")
        }))
        .route("/files/ink", get(move |headers: HeaderMap| {
            let data = img();
            async move {
                assert!(headers.get("cookie").is_none());
                ([("content-type", "image/png")], Bytes::from(data))
            }
        }))
        .route("/files/video", get(|headers: HeaderMap| async move {
            assert!(headers.get("cookie").is_none());
            ([("content-type", "video/mp4")], Bytes::from_static(b"fixture mp4 bytes"))
        }))
        .route("/posts/77", get(|| async { StatusCode::TOO_MANY_REQUESTS }))
        .route("/c/paper-studio/posts", get(|| async { Redirect::permanent("/cw/paper-studio/posts") }))
        .route("/cw/paper-studio/posts", get(|| async {
            bootstrap("campaign", json!({"data": {"type": "campaign", "id": "123"}}))
        }))
        .route("/api/posts", get(|Query(query): Query<std::collections::HashMap<String, String>>| async move {
            assert_eq!(query["filter[campaign_id]"], "123");
            assert_eq!(query["filter[is_draft]"], "false");
            assert_eq!(query["sort"], "-published_at");
            let item = |id: &str, date: &str, viewable: bool| {
                let mut row = fixture()["data"].clone();
                row["id"] = json!(id);
                row["attributes"]["published_at"] = json!(date);
                row["attributes"]["current_user_can_view"] = json!(viewable);
                row
            };
            let rows = if query["page[cursor]"].is_empty() {
                json!({"data": [item("90", "2025-10-14T20:01:01Z", false), item("89", "2025-10-13T20:01:01Z", true)],
                    "links": {"next": "/api/posts?page%5Bcursor%5D=next"}, "included": fixture()["included"]})
            } else {
                assert_eq!(query["page[cursor]"], "next");
                json!({"data": [item("88", "2025-10-12T20:01:01Z", true)], "included": fixture()["included"]})
            };
            Json(rows).into_response()
        }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let job = tokio::spawn(async move { axum::serve(listener, route).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
    cfg.patreon_test_origin = Some(format!("http://{addr}").parse().unwrap());
    cfg.gallery_dl = "nonexistent-patreon-fallback-in-native-tests".into();
    cfg.ensure_layout().unwrap();
    (dir, cfg, job)
}

#[tokio::test]
async fn post_import_uses_originals_and_does_not_send_session_to_cdn() {
    let (_dir, cfg, job) = server().await;
    std::fs::write(
        cfg.cookies_dir().join("patreon.txt"),
        "#HttpOnly_.patreon.com\tTRUE\t/\tTRUE\t0\tsession_id\tmember\n",
    )
    .unwrap();
    let posts = super::super::fetch_with(
        &cfg,
        "https://patreon.com/cw/paper-studio/posts/paper-moon-88",
    )
    .await
    .unwrap();
    let [post] = posts.as_slice() else {
        panic!("expected one post")
    };
    assert_eq!(post.source_id, "88");
    assert_eq!(
        post.url.as_deref(),
        Some("https://www.patreon.com/posts/88")
    );
    assert_eq!(post.title.as_deref(), Some("Paper moon"));
    assert!(
        post.description
            .as_ref()
            .unwrap()
            .contains("Finished in ink.")
    );
    assert_eq!(post.tags, ["ink", "sketch", "wip", "rkgk"]);
    assert_eq!(post.rating, Rating::Sfw);
    let author = post.author.as_ref().unwrap();
    assert_eq!(author.source_id, "456");
    assert_eq!(author.name.as_deref(), Some("Paper Bird"));
    assert_eq!(
        author.url.as_deref(),
        Some("https://www.patreon.com/c/paper-studio/posts")
    );
    assert_eq!(post.files.len(), 2);
    assert!(post.files[0].path.ends_with("0001.png"));
    assert!(post.files[1].is_video);
    assert_eq!(
        std::fs::read(&post.files[1].path).unwrap(),
        b"fixture mp4 bytes"
    );
    super::super::cleanup_staging(&cfg, &posts);
    assert!(!post.files[0].path.exists());
    job.abort();
}

#[tokio::test]
async fn public_api_post_works_but_forbidden_and_rate_limited_posts_do_not_fall_back() {
    let (_dir, cfg, job) = server().await;
    let posts = fetch(&cfg, "https://www.patreon.com/posts/99")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(posts[0].source_id, "99");
    assert_eq!(posts[0].files.len(), 1);
    for (id, message) in [
        ("88", "not available to this session"),
        ("77", "rate limit exceeded"),
    ] {
        let error = fetch(&cfg, &patreon::post_url(id))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains(message), "{error}");
        assert!(!error.contains("gallery-dl"), "{error}");
    }
    job.abort();
}

#[tokio::test]
async fn native_watch_paginates_and_ignores_locked_posts() {
    let (_dir, cfg, job) = server().await;
    let creator = patreon::creator_ref("https://patreon.com/paper-studio").unwrap();
    let first = discover(&cfg, &creator, 1, None).await.unwrap().unwrap();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].source_id, "89");
    let more = discover(
        &cfg,
        &creator,
        1,
        Some("2025-10-12T20:01:01Z".parse().unwrap()),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        more.iter()
            .map(|c| c.source_id.as_str())
            .collect::<Vec<_>>(),
        ["89", "88"]
    );
    assert_eq!(more[0].url, "https://www.patreon.com/posts/89");
    job.abort();
}

#[cfg(unix)]
#[tokio::test]
async fn unsupported_native_video_uses_the_complete_downloader() {
    use std::os::unix::fs::PermissionsExt;

    let (dir, mut cfg, job) = server().await;
    let fake = dir.path().join("fake-gallery-dl");
    std::fs::write(&fake, r#"#!/bin/sh
set -eu
staging=''
last=''
while [ "$#" -gt 0 ]; do
  if [ "$1" = '-d' ]; then
    shift
    staging="$1"
  fi
  last="$1"
  shift
done
[ "$last" = 'https://www.patreon.com/posts/66' ]
printf '%s' 'fixture bytes' > "$staging/66.mp4"
printf '%s' '{"category":"patreon","id":66,"title":"Fallback video","current_user_can_view":true}' > "$staging/66.mp4.json"
"#).unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o700)).unwrap();
    cfg.gallery_dl = fake.to_string_lossy().into_owned();
    let posts = fetch(&cfg, "https://patreon.com/posts/stream-66")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(posts[0].title.as_deref(), Some("Fallback video"));
    assert_eq!(posts[0].source_id, "66");
    assert_eq!(posts[0].files.len(), 1);
    assert!(posts[0].files[0].is_video);
    super::super::cleanup_staging(&cfg, &posts);
    assert_eq!(std::fs::read_dir(cfg.staging_dir()).unwrap().count(), 0);
    job.abort();
}
