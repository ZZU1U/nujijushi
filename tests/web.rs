//! Web actions: publish and storage upload become jobs, `/api/status`, `/jobs`.
//!
//! The point of these tests is that a POST returns *before* Telegram is touched
//! and that the worker then does the send exactly once.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use ring::hmac;
use tower::ServiceExt;

use nujijushi::config::Config;
use nujijushi::db::jobs as job_db;
use nujijushi::db::posts::NewMedia;
use nujijushi::db::principals::{self, Permission, Permissions};
use nujijushi::jobs::JobReport;
use nujijushi::model::{Channel, NsfwPolicy, PostState, QueueState, Rating};
use nujijushi::source::{NormalizedPost, PostAuthor};
use nujijushi::state::AppState;
use nujijushi::tg::Transport;
use nujijushi::tg::mock::MockTransport;
use nujijushi::web::{WebState, auth, routes};

const UI_TOKEN: &str = "test-ui-token";

fn config() -> String {
    format!(
        r#"
[telegram]
bot_token = "1:test"
[web]
token = "{UI_TOKEN}"
[access]
admins = [1]
guests = [9]
"#
    )
}

struct Harness {
    _dir: tempfile::TempDir,
    state: AppState,
    mock: Arc<MockTransport>,
    ws: Arc<WebState>,
}

fn harness() -> Harness {
    harness_at("")
}

fn harness_at(base_path: &str) -> Harness {
    harness_with(base_path, |_: &mut Config| {})
}

fn harness_with(base_path: &str, configure: impl FnOnce(&mut Config)) -> Harness {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("config.toml"), config()).unwrap();
    let mut cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
    cfg.web_base_path = base_path.into();
    configure(&mut cfg);
    let mock = Arc::new(MockTransport::new());
    let transport: Arc<dyn Transport> = mock.clone();
    let state = AppState::open(cfg, Some(transport)).unwrap();
    let ws = WebState::new(state.clone()).unwrap();
    Harness {
        _dir: dir,
        state,
        mock,
        ws,
    }
}

impl Harness {
    async fn add_channel(&self) -> Channel {
        let mut channel = Channel::new("Test", "@test_channel");
        channel.nsfw_policy = NsfwPolicy::Allow;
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

    /// One post with one photo, already sitting in the channel's queue.
    /// One post with one photo, not queued anywhere.
    async fn post_only(&self, label: &str) -> i64 {
        let mut post = NormalizedPost::new("pixiv", label);
        post.url = Some(format!("https://www.pixiv.net/artworks/{label}"));
        post.title = Some(format!("Artwork {label}"));
        post.rating = Rating::Sfw;
        post.tags = vec!["original".into()];
        post.author = Some(PostAuthor {
            source_id: "artist".into(),
            name: Some("Test Artist".into()),
            handle: Some("tester".into()),
            url: None,
        });
        // the publish plan checks that every file exists on disk, so the
        // fixture stages a real blob like an import would
        let bytes = format!("{label}-0").into_bytes();
        let ingested = self.state.blobs.ingest_bytes(&bytes, "png").unwrap();
        let media = vec![NewMedia {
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
        let (post_id, _) = self
            .state
            .db
            .call(move |conn| nujijushi::db::posts::upsert(conn, &post, &media))
            .await
            .unwrap();
        post_id
    }

    /// The same post, already sitting in the channel's queue.
    async fn queue_a_post(&self, label: &str, channel: &Channel) -> (i64, i64) {
        let post_id = self.post_only(label).await;
        let channel = channel.clone();
        let outcome = nujijushi::queue::enqueue_checked(&self.state, &channel, post_id, 0)
            .await
            .unwrap();
        let queue_id = match outcome {
            nujijushi::queue::EnqueueOutcome::Queued(id) => id,
            other => panic!("unexpected enqueue outcome: {other:?}"),
        };
        (post_id, queue_id)
    }

    fn get(&self, path: &str) -> Request<Body> {
        Request::get(api_path(path))
            .header(
                header::COOKIE,
                format!("{}={}", auth::COOKIE, self.ws.session),
            )
            .body(Body::empty())
            .unwrap()
    }

    fn post(&self, path: &str, body: &str) -> Request<Body> {
        Request::post(api_path(path))
            .header(
                header::COOKIE,
                format!("{}={}", auth::COOKIE, self.ws.session),
            )
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(body.to_string()))
            .unwrap()
    }

    fn delete(&self, path: &str, body: &str) -> Request<Body> {
        Request::delete(api_path(path))
            .header(
                header::COOKIE,
                format!("{}={}", auth::COOKIE, self.ws.session),
            )
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(body.to_string()))
            .unwrap()
    }

    fn bearer(&self, path: &str, credential: &str, form: Option<&str>) -> Request<Body> {
        Request::builder()
            .method(if form.is_some() { "POST" } else { "GET" })
            .uri(format!("{}{path}", self.state.cfg.web_base_path))
            .header(header::AUTHORIZATION, format!("Bearer {credential}"))
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(form.unwrap_or_default().to_owned()))
            .unwrap()
    }

    fn get_as(&self, path: &str, cookie: &str) -> Request<Body> {
        Request::get(api_path(path))
            .header(header::COOKIE, cookie)
            .body(Body::empty())
            .unwrap()
    }

    fn post_as(&self, path: &str, cookie: &str, body: &str) -> Request<Body> {
        Request::post(api_path(path))
            .header(header::COOKIE, cookie)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(body.to_string()))
            .unwrap()
    }

    async fn create_admin(&self, label: &str, permissions: &str) -> (i64, String) {
        let permissions = Permissions::parse(permissions).unwrap();
        let label = label.to_string();
        let created = self
            .state
            .db
            .call(move |conn| principals::create(conn, &label, permissions))
            .await
            .unwrap();
        (created.principal.id, created.token)
    }

    async fn login_attempt(&self, token: &str) -> (StatusCode, Option<String>) {
        let challenge = self
            .send(
                Request::get(api_path("/login"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(challenge.status(), StatusCode::OK);
        let csrf = Self::json(&challenge)["csrf"].as_str().unwrap().to_string();
        let challenge_cookie = challenge.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();
        let form = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("csrf", &csrf)
            .append_pair("token", token)
            .append_pair("next", "/")
            .finish();
        let login = self
            .send(
                Request::post(api_path("/login"))
                    .header(header::COOKIE, challenge_cookie)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(form))
                    .unwrap(),
            )
            .await;
        let cookie = login.headers().get(header::SET_COOKIE).map(|value| {
            value
                .to_str()
                .unwrap()
                .split(';')
                .next()
                .unwrap()
                .to_string()
        });
        (login.status(), cookie)
    }

    async fn login(&self, token: &str) -> String {
        let (status, cookie) = self.login_attempt(token).await;
        assert_eq!(status, StatusCode::OK, "login failed for {status}");
        cookie.expect("login session cookie")
    }

    async fn session_json(&self, cookie: &str) -> serde_json::Value {
        let response = self.send(self.get_as("/session", cookie)).await;
        assert_eq!(response.status(), StatusCode::OK);
        Self::json(&response).clone()
    }

    async fn send(&self, request: Request<Body>) -> axum::response::Response {
        let response = routes::router(self.ws.clone())
            .oneshot(request)
            .await
            .unwrap();
        let (mut parts, body) = response.into_parts();
        let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
        if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) {
            parts.extensions.insert(value);
        }
        axum::response::Response::from_parts(parts, Body::from(bytes))
    }

    async fn page(&self, path: &str) -> serde_json::Value {
        let response = self.send(self.get(path)).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        Self::json(&response).clone()
    }

    fn json(response: &axum::response::Response) -> &serde_json::Value {
        response.extensions().get().expect("JSON response")
    }

    fn message(response: &axum::response::Response) -> &str {
        let body = Self::json(response);
        body["message"]
            .as_str()
            .or_else(|| body["error"].as_str())
            .unwrap_or("")
    }

    async fn jobs(&self) -> Vec<job_db::Job> {
        self.state
            .db
            .call(|conn| job_db::list(conn, 50))
            .await
            .unwrap()
    }

    async fn job_state(&self, id: i64) -> String {
        self.state
            .db
            .call(move |conn| job_db::get(conn, id))
            .await
            .unwrap()
            .expect("job exists")
            .state
    }

    /// Run the worker's path for one job (claim + run), like the daemon does.
    async fn run_worker_once(&self) -> Vec<JobReport> {
        let jobs = self
            .state
            .db
            .call(|conn| job_db::claim_pending(conn, 4))
            .await
            .unwrap();
        let mut reports = Vec::new();
        for job in jobs {
            reports.push(nujijushi::jobs::run_job(&self.state, &job).await.unwrap());
        }
        reports
    }
}

fn api_path(path: &str) -> String {
    match path {
        "/" => "/api/v1/dashboard".into(),
        uri if uri.starts_with("/api/") => uri.into(),
        uri => format!("/api/v1{uri}"),
    }
}

fn row(value: &serde_json::Value, id: i64) -> &serde_json::Value {
    value
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == id)
        .unwrap()
}

fn ids(value: &serde_json::Value) -> Vec<i64> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_i64().unwrap())
        .collect()
}

async fn body_text(response: axum::response::Response) -> String {
    let bytes = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

async fn body_bytes(response: axum::response::Response) -> Vec<u8> {
    axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .unwrap()
        .to_vec()
}

#[tokio::test]
async fn health_reports_the_running_build_without_a_session() {
    for prefix in ["", "/archive"] {
        let h = harness_at(prefix);
        let response = h
            .send(
                Request::get(format!("{prefix}/healthz"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(
            Harness::json(&response),
            &serde_json::json!({
                "status": "ok",
                "version": nujijushi::VERSION,
                "revision": option_env!("NUJIJUSHI_REVISION"),
                "dirty": option_env!("NUJIJUSHI_DIRTY").map(|value| value == "true"),
            })
        );
    }
}

#[tokio::test]
async fn bearer_auth_reuses_an_active_import_and_preserves_the_rednote_url() {
    const URL: &str = "https://www.rednote.com/discovery/item/674051740000000007027a15?xsec_token=sample%2Bvalue%3D&xsec_source=pc_feed";
    for prefix in ["", "/archive"] {
        let h = harness_at(prefix);
        let path = "/api/v1/session";
        assert_eq!(
            h.send(h.bearer(path, "wrong-token", None)).await.status(),
            StatusCode::UNAUTHORIZED
        );
        let mut invalid = h.bearer(path, "wrong-token", None);
        invalid.headers_mut().insert(
            header::COOKIE,
            format!("{}={}", auth::COOKIE, h.ws.session)
                .parse()
                .unwrap(),
        );
        assert_eq!(h.send(invalid).await.status(), StatusCode::UNAUTHORIZED);
        let with_proxy_auth = Request::get(format!("{prefix}{path}"))
            .header(header::AUTHORIZATION, "Basic fixture")
            .header(header::COOKIE, format!("{}={}", auth::COOKIE, h.ws.session))
            .body(Body::empty())
            .unwrap();
        assert_eq!(h.send(with_proxy_auth).await.status(), StatusCode::OK);
        let session = h.send(h.bearer(path, UI_TOKEN, None)).await;
        assert_eq!(session.status(), StatusCode::OK);
        assert_eq!(Harness::json(&session)["csrf"], h.ws.csrf);
        assert!(session.headers().get(header::SET_COOKIE).is_none());
        assert_eq!(
            h.send(h.bearer("/api/status", UI_TOKEN, None))
                .await
                .status(),
            StatusCode::OK
        );
        assert_eq!(
            h.send(h.bearer("/media/abc", UI_TOKEN, None))
                .await
                .status(),
            StatusCode::SEE_OTHER
        );

        let form = |csrf: &str| {
            url::form_urlencoded::Serializer::new(String::new())
                .append_pair("csrf", csrf)
                .append_pair("targets", URL)
                .append_pair("reuse_active", "true")
                .finish()
        };
        let path = "/api/v1/import";
        let blocked = h.send(h.bearer(path, UI_TOKEN, Some(&form("wrong")))).await;
        assert_eq!(blocked.status(), StatusCode::BAD_REQUEST);
        assert!(h.jobs().await.is_empty());
        let guest_job = nujijushi::jobs::create_job_for(&h.state, URL, Some(42))
            .await
            .unwrap();
        let form = form(&h.ws.csrf);
        let (first, retry) = tokio::join!(
            h.send(h.bearer(path, UI_TOKEN, Some(&form))),
            h.send(h.bearer(path, UI_TOKEN, Some(&form)))
        );
        assert_eq!(first.status(), StatusCode::ACCEPTED);
        assert_eq!(retry.status(), StatusCode::ACCEPTED);
        assert_eq!(
            Harness::json(&first)["job_ids"],
            Harness::json(&retry)["job_ids"]
        );
        let jobs = h.jobs().await;
        assert_eq!(jobs.len(), 2);
        let job_id = Harness::json(&first)["job_ids"][0].as_i64().unwrap();
        assert_ne!(job_id, guest_job);
        let job = jobs.iter().find(|job| job.id == job_id).unwrap();
        assert_eq!(job.payload.as_deref(), Some(URL));
        assert_eq!(job.submitted_by, None);
    }
}

#[tokio::test]
async fn extension_watch_resolution_and_creation_use_the_admin_watch_rules() {
    let h = harness_at("/archive");
    let profile = "https://twitter.com/Example";
    let form = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("csrf", &h.ws.csrf)
        .append_pair("url", profile)
        .finish();
    let result = h
        .send(h.bearer("/api/v1/watches/resolve", UI_TOKEN, Some(&form)))
        .await;
    assert_eq!(result.status(), StatusCode::OK);
    let resolved = Harness::json(&result);
    let url = resolved["url"].as_str().unwrap();
    assert_eq!(url, "https://x.com/example/media");
    for name in ["Example", "Second name"] {
        let form = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("csrf", &h.ws.csrf)
            .append_pair("name", name)
            .append_pair("url", url)
            .finish();
        let created = h
            .send(h.bearer("/api/v1/watches", UI_TOKEN, Some(&form)))
            .await;
        assert_eq!(created.status(), StatusCode::OK);
    }
    let watches = h
        .state
        .db
        .with(|conn| nujijushi::db::watches::list(conn))
        .unwrap();
    assert_eq!(watches.len(), 1);
    assert_eq!(watches[0].name, "Example");
    assert_eq!(watches[0].initial_batch, 10);
    assert!(h.jobs().await.is_empty());
}

#[tokio::test]
async fn watch_first_check_limit_accepts_3000_and_rejects_more() {
    let h = harness();
    let form = |name: &str, url: &str, batch: &str| {
        url::form_urlencoded::Serializer::new(String::new())
            .append_pair("csrf", &h.ws.csrf)
            .append_pair("name", name)
            .append_pair("url", url)
            .append_pair("initial_batch", batch)
            .finish()
    };

    let too_many = h
        .send(h.post(
            "/watches",
            &form("Too many", "https://x.com/too-many/media", "3001"),
        ))
        .await;
    assert_eq!(too_many.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        Harness::message(&too_many),
        "Enter a name of 1–100 characters and a first check limit from 1 to 3000"
    );

    let zero = h
        .send(h.post("/watches", &form("Zero", "https://x.com/zero/media", "0")))
        .await;
    assert_eq!(zero.status(), StatusCode::BAD_REQUEST);
    assert!(
        h.state
            .db
            .with(|conn| nujijushi::db::watches::list(conn))
            .unwrap()
            .is_empty()
    );

    let accepted = h
        .send(h.post("/watches", &form("Max", "https://x.com/max/media", "3000")))
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    assert_eq!(Harness::message(&accepted), "Watch added");
    let watches = h
        .state
        .db
        .with(|conn| nujijushi::db::watches::list(conn))
        .unwrap();
    assert_eq!(watches.len(), 1);
    assert_eq!(watches[0].initial_batch, 3000);
    assert_eq!(watches[0].name, "Max");
}

#[tokio::test]
async fn pawchive_post_links_create_a_watch_for_the_creator() {
    let h = harness();
    let save = |url: &str| {
        url::form_urlencoded::Serializer::new(String::new())
            .append_pair("csrf", &h.ws.csrf)
            .append_pair("name", "Pulsar")
            .append_pair("url", url)
            .finish()
    };
    let post = "https://pawchive.pw/patreon/user/2339026/post/176707628";
    let response = h.send(h.post("/watches", &save(post))).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(Harness::message(&response), "Watch added");
    let response = h
        .send(h.post(
            "/watches",
            &save("https://pawchive.pw/patreon/user/2339026"),
        ))
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(Harness::message(&response), "This feed is already watched");
    let watches = h
        .state
        .db
        .with(|conn| nujijushi::db::watches::list(conn))
        .unwrap();
    assert_eq!(watches.len(), 1);
    assert_eq!(watches[0].url, "https://pawchive.pw/patreon/user/2339026");
    assert_eq!(watches[0].initial_batch, 10);
}

#[tokio::test]
async fn watches_page_reports_the_feed_provider_with_an_other_fallback() {
    let h = harness();
    let form = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("csrf", &h.ws.csrf)
        .append_pair("name", "Example")
        .append_pair("url", "https://x.com/example")
        .finish();
    let created = h.send(h.post("/watches", &form)).await;
    assert_eq!(created.status(), StatusCode::OK);
    // A row inserted before a parser change still renders; it cannot be created
    // through the API because Feed::parse validates the URL.
    h.state
        .db
        .with(|conn| {
            nujijushi::db::watches::create(conn, "Legacy feed", "https://example.com/feed.xml", 10)
        })
        .unwrap();
    let page = h.page("/watches").await;
    let watches = page["watches"].as_array().unwrap();
    let source = |name: &str| {
        watches.iter().find(|watch| watch["name"] == name).unwrap()["source"]
            .as_str()
            .unwrap()
    };
    assert_eq!(source("Example"), "twitter");
    assert_eq!(source("Legacy feed"), "other");
}

#[cfg(unix)]
#[tokio::test]
async fn gallery_dl_pawchive_backend_imports_through_the_watch_check() {
    use nujijushi::config::PawchiveBackend;
    use nujijushi::db::{posts, watches};
    use nujijushi::jobs::worker::JobWorker;
    use std::os::unix::fs::PermissionsExt;

    let mut h = harness();
    let base = h._dir.path();
    let script = base.join("fake-pawchive-gallery-dl");
    std::fs::write(
        &script,
        r#"#!/bin/sh
set -eu
dir=$(dirname "$0")
scan=false
staging=
for arg in "$@"; do
    if [ "$staging" = next ]; then staging="$arg"; fi
    if [ "$arg" = "-d" ]; then staging=next; fi
    if [ "$arg" = "--dump-json" ]; then scan=true; fi
    target="$arg"
done
if "$scan"; then
    cat "$dir/pawchive-list.json"
else
    case "$target" in
        *"/post/176707628") ;;
        *) exit 1 ;;
    esac
    cp "$dir/source.png" "$staging/image.png"
    cp "$dir/pawchive-sidecar.json" "$staging/image.png.json"
fi
"#,
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    image::RgbImage::from_pixel(16, 16, image::Rgb([80, 30, 10]))
        .save(base.join("source.png"))
        .unwrap();
    std::fs::write(
        base.join("pawchive-sidecar.json"),
        include_str!("fixtures/pawchive_sidecar.json"),
    )
    .unwrap();
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/watched_gallery_listings.json")).unwrap();
    std::fs::write(
        base.join("pawchive-list.json"),
        serde_json::to_vec(&fixture["pawchive"]).unwrap(),
    )
    .unwrap();
    let cfg = Arc::make_mut(&mut h.state.cfg);
    cfg.gallery_dl = script.to_str().unwrap().into();
    cfg.pawchive_backend = PawchiveBackend::GalleryDl;
    h.ws = WebState::new(h.state.clone()).unwrap();

    let save = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("csrf", &h.ws.csrf)
        .append_pair("name", "Pawchive fallback")
        .append_pair("url", "https://pawchive.pw/patreon/user/2339026")
        .finish();
    assert_eq!(
        h.send(h.post("/watches", &save)).await.status(),
        StatusCode::OK
    );
    let watch_id = h
        .state
        .db
        .with(|conn| Ok(watches::list(conn)?[0].id))
        .unwrap();
    let check = format!("csrf={}", h.ws.csrf);
    assert_eq!(
        h.send(h.post(&format!("/watches/{watch_id}/check"), &check))
            .await
            .status(),
        StatusCode::ACCEPTED
    );
    let worker = JobWorker::new(h.state.clone());
    assert_eq!(worker.drain().await.unwrap(), 1);
    let post = h
        .state
        .db
        .with(|conn| {
            let id = posts::find_by_source_id(conn, "pawchive", "patreon_176707628")?.unwrap();
            posts::get(conn, id)
        })
        .unwrap();
    assert_eq!(
        post.url.as_deref(),
        Some("https://pawchive.pw/patreon/user/2339026/post/176707628")
    );
    assert_eq!(post.rating, Rating::Explicit);
    assert_eq!(post.media.len(), 1);
    let author = post.author.unwrap();
    assert_eq!(author.source_id, "patreon_2339026");
    assert_eq!(author.name.as_deref(), Some("Pulsar"));
    assert_eq!(author.handle.as_deref(), Some("pulsarbird"));
    assert_eq!(
        author.url.as_deref(),
        Some("https://pawchive.pw/patreon/user/2339026")
    );
    assert_eq!(
        h.state
            .db
            .with(|conn| watches::pending_count(conn, watch_id))
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn importing_pasted_encoded_newlines_queues_each_link() {
    let h = harness();
    let first = "https://www.pixiv.net/artworks/123";
    let second = "https://example.test/search?q=a%0Ab";
    let pasted = format!("{first}%0A{second}");
    let form = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("csrf", &h.ws.csrf)
        .append_pair("targets", &pasted)
        .finish();
    let response = h.send(h.post("/import", &form)).await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let jobs = h.jobs().await;
    let targets: Vec<_> = jobs
        .iter()
        .rev()
        .map(|job| job.payload.as_deref().unwrap())
        .collect();
    assert_eq!(targets, [first, second]);
}

#[tokio::test]
async fn rednote_import_job_views_keep_access_tokens_private_on_retry() {
    const URL: &str = "https://www.rednote.com/discovery/item/674051740000000007027a15?xsec_token=private-fixture&xsec_source=app";
    const DISPLAY: &str = "https://www.rednote.com/explore/674051740000000007027a15";
    let h = harness();
    let form = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("csrf", &h.ws.csrf)
        .append_pair("targets", URL)
        .finish();
    let response = h.send(h.post("/import", &form)).await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let id = Harness::json(&response)["job_ids"][0].as_i64().unwrap();
    let view = h.page(&format!("/jobs/{id}/status")).await;
    assert_eq!(view["payload"], DISPLAY);
    assert!(!view.to_string().contains("private-fixture"));
    h.state
        .db
        .call(move |conn| job_db::set_state(conn, id, "failed", Some("fixture failure")))
        .await
        .unwrap();
    let response = h
        .send(h.post("/jobs/retry", &format!("csrf={}&id={id}", h.ws.csrf)))
        .await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let new_id = Harness::json(&response)["job_ids"][0].as_i64().unwrap();
    assert_eq!(
        h.page(&format!("/jobs/{new_id}/status")).await["payload"],
        DISPLAY
    );
    let jobs = h.jobs().await;
    let retried = jobs.iter().find(|job| job.id == new_id).unwrap();
    assert_eq!(retried.payload.as_deref(), Some(URL));
}

#[tokio::test]
async fn direct_web_import_is_approved_when_the_job_creates_it() {
    let h = harness();
    let artwork = tempfile::tempdir().unwrap();
    image::RgbImage::new(8, 8)
        .save(artwork.path().join("sample.png"))
        .unwrap();
    let form = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("csrf", &h.ws.csrf)
        .append_pair("targets", artwork.path().to_str().unwrap())
        .finish();
    assert_eq!(
        h.send(h.post("/import", &form)).await.status(),
        StatusCode::ACCEPTED
    );
    let reports = h.run_worker_once().await;
    let post_id = reports[0].post_ids()[0];
    let post = h
        .state
        .db
        .with(|conn| nujijushi::db::posts::get(conn, post_id))
        .unwrap();
    assert_eq!(post.state, PostState::Approved);
}

/// One job row of a rendered page, so a test can assert about *that* job.
#[tokio::test]
async fn post_details_can_be_edited_and_cleared_across_source_refreshes() {
    use nujijushi::db::posts;

    let h = harness();
    h.add_channel().await;
    let post_id = h.post_only("42").await;
    let path = format!("/posts/{post_id}");
    let page = h.page(&path).await;
    assert_eq!(page["post"]["title"], "Artwork 42");
    assert!(page["post"]["description"].is_null());

    let denied = h
        .send(h.post(&path, "csrf=bad&title=Blocked&description=Blocked"))
        .await;
    assert_eq!(denied.status(), StatusCode::BAD_REQUEST);
    let post = || h.state.db.with(|conn| posts::get(conn, post_id)).unwrap();
    assert_eq!(post().title.as_deref(), Some("Artwork 42"));
    assert!(post().description.is_none());

    let form = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("csrf", &h.ws.csrf)
        .append_pair("title", "Artwork 42")
        .append_pair(
            "description",
            "A curated description & notes.\r\n\r\n</textarea><script>alert(1)</script>",
        )
        .finish();
    assert_eq!(h.send(h.post(&path, &form)).await.status(), StatusCode::OK);
    let description = "A curated description & notes.\n\n</textarea><script>alert(1)</script>";
    assert_eq!(post().description.as_deref(), Some(description));
    let page = h.page(&path).await;
    assert_eq!(page["post"]["description"], description);
    let caption = page["captions"][0]["caption"].as_str().unwrap();
    assert!(caption.contains("A curated description"));
    assert!(!caption.contains("<script>"));

    let refresh = |title: &str| {
        let mut source = NormalizedPost::new("pixiv", "42");
        source.title = Some(title.into());
        source.description = Some("A fresh description from the source".into());
        h.state
            .db
            .with(|conn| posts::upsert(conn, &source, &[]))
            .unwrap()
    };
    assert_eq!(refresh("Refreshed source title"), (post_id, false));
    let refreshed = post();
    assert_eq!(refreshed.title.as_deref(), Some("Refreshed source title"));
    assert_eq!(refreshed.description.as_deref(), Some(description));

    let edit_title = format!("csrf={}&title=Curated+title", h.ws.csrf);
    assert_eq!(
        h.send(h.post(&path, &edit_title)).await.status(),
        StatusCode::OK
    );
    assert_eq!(post().description.as_deref(), Some(description));
    let clear_description = format!("csrf={}&description=+", h.ws.csrf);
    assert_eq!(
        h.send(h.post(&path, &clear_description)).await.status(),
        StatusCode::OK
    );
    assert_eq!(refresh("Another source title"), (post_id, false));
    let edited = post();
    assert_eq!(edited.title.as_deref(), Some("Curated title"));
    assert!(edited.description.is_none());
    assert_eq!(edited.state, refreshed.state);
    assert_eq!(edited.url, refreshed.url);
    assert_eq!(edited.media, refreshed.media);
}

#[tokio::test]
async fn post_pages_flatten_source_html_descriptions() {
    let h = harness();
    let post_id = h.post_only("html-description").await;
    h.state
        .db
        .with(|conn| {
            nujijushi::db::posts::edit_text(conn, post_id, None, Some("one<br />two &amp; three"))
        })
        .unwrap();

    let detail = h.page(&format!("/posts/{post_id}")).await;
    assert_eq!(detail["post"]["description"], "one\ntwo & three");

    let grid = h.page("/posts?state=all").await;
    let card = row(&grid["cards"], post_id);
    assert_eq!(card["snippet"], "one");
}

#[tokio::test]
async fn post_detail_shows_tag_provenance_and_can_undo_a_source_removal() {
    use nujijushi::db::tags;

    let h = harness();
    let post_id = h.post_only("42").await;
    let tag_id = h
        .state
        .db
        .call(move |conn| {
            tags::add_manual(conn, post_id, &["original".into(), "favorite".into()])?;
            Ok(tags::provenance(conn, post_id)?[0].id)
        })
        .await
        .unwrap();
    let path = format!("/posts/{post_id}");
    let action = format!("{path}/tags");
    let page = h.page(&path).await;
    let tag = row(&page["post"]["tags"], tag_id);
    assert_eq!(tag["source"], true);
    assert_eq!(tag["manual"], true);
    assert_eq!(page["post"]["manual_tags"], "original, favorite");

    let edit = format!("csrf={}&notes=reviewed", h.ws.csrf);
    assert_eq!(h.send(h.post(&path, &edit)).await.status(), StatusCode::OK);
    let invalid = h
        .send(h.post(&action, &format!("csrf=bad&tag_id={tag_id}&action=remove")))
        .await;
    assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        row(&h.page(&path).await["post"]["tags"], tag_id)["source"],
        true
    );

    let remove = format!("csrf={}&tag_id={tag_id}&action=remove", h.ws.csrf);
    assert_eq!(
        h.send(h.post(&action, &remove)).await.status(),
        StatusCode::OK
    );
    let removed = h.page(&path).await;
    assert_eq!(
        row(&removed["post"]["tag_removals"], tag_id)["name"],
        "original"
    );
    assert_eq!(row(&removed["post"]["tags"], tag_id)["source"], false);
    assert_eq!(removed["post"]["manual_tags"], "original, favorite");

    let undo = format!("csrf={}&tag_id={tag_id}&action=undo", h.ws.csrf);
    assert_eq!(
        h.send(h.post(&action, &undo)).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        row(&h.page(&path).await["post"]["tags"], tag_id)["source"],
        true
    );
    assert!(
        h.page(&path).await["post"]["tag_removals"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn post_tag_edits_are_targeted_and_remove_both_origins() {
    use nujijushi::db::tags;

    let h = harness();
    let post = h.post_only("targeted-tags").await;
    let original = h
        .state
        .db
        .with(|conn| {
            tags::set_alias(conn, "hero", "main_character")?;
            tags::add_manual(conn, post, &["original".into(), "favorite".into()])?;
            Ok(tags::provenance(conn, post)?[0].id)
        })
        .unwrap();
    let path = format!("/posts/{post}");
    let endpoint = format!("{path}/tags");
    let csrf = &h.ws.csrf;
    let add = format!("csrf={csrf}&action=add&tags=%23Hero%2C+Night+Sky%0Ahero");
    assert_eq!(
        h.send(h.post(&endpoint, &add)).await.status(),
        StatusCode::OK
    );
    let page = h.page(&path).await;
    assert_eq!(
        page["post"]["manual_tags"],
        "original, favorite, main_character, night_sky"
    );
    let invalid = format!("csrf={csrf}&action=add&tags=keep_out%2C{}", "a".repeat(49));
    assert_eq!(
        h.send(h.post(&endpoint, &invalid)).await.status(),
        StatusCode::BAD_REQUEST
    );
    let remove = format!("csrf={csrf}&action=remove_tag&tag_id={original}");
    assert_eq!(
        h.send(h.post(&endpoint, &remove)).await.status(),
        StatusCode::OK
    );
    let removed = h.page(&path).await;
    assert_eq!(removed["post"]["tag_removals"][0]["id"], original);
    assert_eq!(
        removed["post"]["manual_tags"],
        "favorite, main_character, night_sky"
    );
    assert_eq!(removed["post"]["tags"].as_array().unwrap().len(), 3);
    let undo = format!("csrf={csrf}&action=undo&tag_id={original}");
    assert_eq!(
        h.send(h.post(&endpoint, &undo)).await.status(),
        StatusCode::OK
    );
    let restored = h.page(&path).await;
    let tag = row(&restored["post"]["tags"], original);
    assert_eq!(tag["source"], true);
    assert_eq!(tag["manual"], false);
}

#[tokio::test]
async fn artist_tags_label_existing_and_future_posts_and_follow_the_archive_filter() {
    use nujijushi::db::{posts, tags};

    let h = harness();
    let first = h.post_only("ai-artist-first").await;
    let second = h.post_only("ai-artist-second").await;
    let unrelated = h
        .state
        .db
        .with(|conn| {
            let mut post = NormalizedPost::new("twitter", "different-account");
            post.author = Some(PostAuthor {
                source_id: "artist".into(),
                name: Some("Test Artist".into()),
                handle: None,
                url: None,
            });
            tags::add_manual(
                conn,
                second,
                &["sky".into(), "night".into(), "landscape".into()],
            )?;
            Ok(posts::upsert(conn, &post, &[])?.0)
        })
        .unwrap();
    let endpoint = format!("/posts/{first}/tags");
    let csrf = &h.ws.csrf;
    let set = "action=replace_artist_tags&tags=AI-generated%2Coriginal";
    assert_eq!(
        h.send(h.post(&endpoint, set)).await.status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        h.send(h.post(&endpoint, &format!("csrf={csrf}&{set}")))
            .await
            .status(),
        StatusCode::OK
    );
    let next = h.post_only("ai-artist-next").await;

    let second_page = h.page(&format!("/posts/{second}")).await;
    let detail = &second_page["post"];
    assert_eq!(detail["ai_generated"], true);
    assert_eq!(
        detail["artist_tags"],
        serde_json::json!(["ai_generated", "original"])
    );
    let inherited = detail["tags"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tag| tag["name"] == "ai_generated")
        .unwrap();
    assert_eq!(inherited["artist"], true);
    assert_eq!(inherited["source"], false);
    assert_eq!(inherited["manual"], false);

    let filtered = h.page("/posts?ai=yes").await;
    assert_eq!(filtered["total"], 3);
    assert_eq!(row(&filtered["cards"], second)["ai_generated"], true);
    assert_eq!(row(&filtered["cards"], next)["ai_generated"], true);
    assert_eq!(
        row(&filtered["cards"], second)["tags"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    assert!(filtered["next_page"].is_null());
    let hidden = h.page("/posts?ai=no").await;
    assert_eq!(hidden["total"], 1);
    assert_eq!(row(&hidden["cards"], unrelated)["ai_generated"], false);

    let clear_post = format!("csrf={csrf}&action=remove_all");
    assert_eq!(
        h.send(h.post(&endpoint, &clear_post)).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        h.page(&format!("/posts/{first}")).await["post"]["ai_generated"],
        true
    );

    let add_direct = format!("csrf={csrf}&action=add&tags={}", tags::AI_GENERATED);
    assert_eq!(
        h.send(h.post(&format!("/posts/{second}/tags"), &add_direct))
            .await
            .status(),
        StatusCode::OK
    );
    let clear_artist = format!("csrf={csrf}&action=replace_artist_tags&tags=");
    assert_eq!(
        h.send(h.post(&endpoint, &clear_artist)).await.status(),
        StatusCode::OK
    );
    let remaining = h.page("/posts?tag=AI-generated").await;
    assert_eq!(remaining["total"], 1);
    assert_eq!(row(&remaining["cards"], second)["ai_generated"], true);
}

#[tokio::test]
async fn channel_policy_and_telegram_captions_use_inherited_ai_tags() {
    use nujijushi::queue::{EnqueueOutcome, enqueue_checked};
    use nujijushi::tg::publish::{PublishOutcome, publish_item};

    let h = harness();
    let mut channel = h.add_channel().await;
    channel.blocked_tags = "AI-generated".into();
    channel.max_tags = 1;
    h.state
        .db
        .with(|conn| nujijushi::db::channels::update(conn, &channel))
        .unwrap();
    let (post, queue_id) = h.queue_a_post("later-tagged", &channel).await;
    let action = format!(
        "csrf={}&action=replace_artist_tags&tags=ai_generated,scenery",
        h.ws.csrf
    );
    assert_eq!(
        h.send(h.post(&format!("/posts/{post}/tags"), &action))
            .await
            .status(),
        StatusCode::OK
    );

    let another = h.post_only("inherits-on-import").await;
    let reason = "channel blocks tag: ai_generated";
    assert_eq!(
        enqueue_checked(&h.state, &channel, another, 0)
            .await
            .unwrap(),
        EnqueueOutcome::Skipped(reason.into())
    );
    assert!(
        matches!(publish_item(&h.state, queue_id, false).await.unwrap(),
        PublishOutcome::AllSkipped(reasons) if reasons.iter().any(|note| note.contains(reason)))
    );
    assert_eq!(h.mock.send_calls(), 0);

    channel.blocked_tags.clear();
    h.state
        .db
        .with(|conn| nujijushi::db::channels::update(conn, &channel))
        .unwrap();
    let EnqueueOutcome::Queued(next) = enqueue_checked(&h.state, &channel, another, 0)
        .await
        .unwrap()
    else {
        panic!("the AI post should queue once unblocked");
    };
    assert!(matches!(
        publish_item(&h.state, next, false).await.unwrap(),
        PublishOutcome::Published { .. }
    ));
    let sent = h.mock.sends();
    let caption = sent[0].media[0].caption.as_deref().unwrap();
    assert!(caption.starts_with("<b>AI-generated</b> #ai_generated\n\n"));
    assert!(caption.contains("#original"));
    assert!(!caption.contains("#scenery"));
}

#[tokio::test]
async fn publish_returns_at_once_and_the_worker_sends_it() {
    let h = harness();
    let channel = h.add_channel().await;
    h.queue_a_post("1", &channel).await;

    let response = h
        .send(h.post(
            "/publish",
            &format!("csrf={}&channel_id={}&back=/", h.ws.csrf, channel.id),
        ))
        .await;

    // the request is over before Telegram is touched
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert_eq!(h.mock.send_count(), 0, "no upload inside the request");
    assert!(
        Harness::message(&response).contains("queued as job #"),
        "flash: {}",
        Harness::message(&response)
    );

    let jobs = h.jobs().await;
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].kind, nujijushi::jobs::KIND_PUBLISH_CHANNEL);
    assert_eq!(
        jobs[0].payload.as_deref(),
        Some(channel.id.to_string().as_str())
    );
    assert_eq!(jobs[0].state, "pending");

    // the worker sends exactly once and closes the job
    let reports = h.run_worker_once().await;
    assert_eq!(reports.len(), 1);
    assert_eq!(h.mock.send_count(), 1, "one album, one send");
    assert_eq!(h.job_state(jobs[0].id).await, "done");
    let stored = h
        .state
        .db
        .call({
            let id = channel.id;
            move |conn| nujijushi::db::channels::get(conn, id)
        })
        .await
        .unwrap();
    assert!(stored.last_sent_at.is_some(), "the slot is consumed");
}

#[tokio::test]
async fn a_second_click_does_not_queue_a_second_publish() {
    let h = harness();
    let channel = h.add_channel().await;
    h.queue_a_post("1", &channel).await;
    let body = format!("csrf={}&channel_id={}&back=/", h.ws.csrf, channel.id);

    let first = h.send(h.post("/publish", &body)).await;
    assert_eq!(first.status(), StatusCode::ACCEPTED);
    let second = h.send(h.post("/publish", &body)).await;
    assert_eq!(second.status(), StatusCode::OK);
    assert!(
        Harness::message(&second).contains("already queued or running"),
        "flash: {}",
        Harness::message(&second)
    );

    let jobs = h.jobs().await;
    assert_eq!(jobs.len(), 1, "one job per channel while it is pending");

    // and the send still happens only once
    h.run_worker_once().await;
    assert_eq!(h.mock.send_count(), 1);
}

#[tokio::test]
async fn channel_flush_is_a_csrf_checked_deduplicated_background_job() {
    let h = harness();
    let channel = h.add_channel().await;
    h.queue_a_post("1", &channel).await;
    h.queue_a_post("2", &channel).await;
    let path = format!("/channels/{}/flush", channel.id);
    let queue_path = format!("/channels/{}/queue/status", channel.id);
    assert_eq!(
        h.send(h.post(&path, "csrf=invalid")).await.status(),
        StatusCode::BAD_REQUEST
    );
    let body = format!("csrf={}", h.ws.csrf);
    let response = h.send(h.post(&path, &body)).await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let id = Harness::json(&response)["job_ids"][0].as_i64().unwrap();
    assert_eq!(h.send(h.post(&path, &body)).await.status(), StatusCode::OK);
    assert_eq!(h.jobs().await.len(), 1);
    assert_eq!(h.mock.send_count(), 0);
    let queued = h.page(&queue_path).await;
    assert_eq!(queued["queued"], 2);
    assert_eq!(queued["jobs"][0]["kind"], "flush_channel");
    assert_eq!(queued["jobs"][0]["id"], id);

    let worker = nujijushi::jobs::worker::JobWorker::new(h.state.clone());
    assert_eq!(worker.drain().await.unwrap(), 1);
    assert_eq!(h.mock.send_count(), 2);
    let finished = h.page(&queue_path).await;
    assert_eq!(finished["queued"], 0);
    assert_eq!(finished["jobs"][0]["state"], "done");
    assert_eq!(finished["jobs"][0]["progress"], 2);
    assert_eq!(finished["jobs"][0]["total"], 2);
    assert_eq!(finished["jobs"][0]["message"], "2 published · 0 skipped");
}

#[tokio::test]
async fn a_single_queue_item_can_be_published_as_a_job() {
    let h = harness();
    let channel = h.add_channel().await;
    let (post_id, queue_id) = h.queue_a_post("1", &channel).await;
    h.queue_a_post("2", &channel).await;

    let response = h
        .send(h.post(
            "/publish",
            &format!("csrf={}&queue_id={}&back=/", h.ws.csrf, queue_id),
        ))
        .await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);

    let jobs = h.jobs().await;
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].kind, nujijushi::jobs::KIND_PUBLISH_ITEM);
    assert_eq!(
        jobs[0].payload.as_deref(),
        Some(queue_id.to_string().as_str())
    );
    let published_item = jobs[0].id;
    let status = h.page(&format!("/jobs/{published_item}/status")).await;
    assert_eq!(status["post_id"], serde_json::Value::Null);
    assert_eq!(status["related"]["post_id"], post_id);
    assert_eq!(status["related"]["channel"]["id"], channel.id);
    assert_eq!(status["related"]["channel"]["title"], channel.title);
    let page = h.page("/jobs?kind=publish_item").await;
    assert_eq!(page["jobs"][0]["related"], status["related"]);

    h.run_worker_once().await;
    assert_eq!(h.mock.send_count(), 1);
    assert_eq!(h.job_state(jobs[0].id).await, "done");

    // the item that was asked for went out, the other one is still queued
    let states = h
        .state
        .db
        .call({
            let channel_id = channel.id;
            move |conn| {
                let mut stmt = conn.prepare(
                    "SELECT post_id, state FROM queue WHERE channel_id = ?1 ORDER BY id",
                )?;
                let rows = stmt.query_map([channel_id], |row| {
                    Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
                })?;
                let mut out = Vec::new();
                for row in rows {
                    out.push(row?);
                }
                Ok(out)
            }
        })
        .await
        .unwrap();
    let sent: Vec<i64> = states
        .iter()
        .filter(|(_, state)| QueueState::parse(state) == QueueState::Sent)
        .map(|(post, _)| *post)
        .collect();
    assert_eq!(sent, vec![post_id]);
}

#[tokio::test]
async fn post_detail_links_to_confirmed_telegram_deliveries_after_requeue() {
    use nujijushi::db::{channels, queue};
    use nujijushi::tg::publish::{PublishOutcome, publish_item};

    let h = harness();
    let mut public = h.add_channel().await;
    let private = Channel::new("Private channel", "-1001234567890");
    let private_id = h
        .state
        .db
        .with(|conn| channels::insert(conn, &private))
        .unwrap();
    let (post_id, public_queue) = h.queue_a_post("telegram-links", &public).await;
    let private_queue = h
        .state
        .db
        .with(|conn| queue::enqueue_new(conn, post_id, private_id, 0))
        .unwrap()
        .unwrap();
    let path = format!("/posts/{post_id}");
    assert_eq!(h.page(&path).await["deliveries"], serde_json::json!([]));

    let PublishOutcome::Published {
        message_ids: public_ids,
        ..
    } = publish_item(&h.state, public_queue, false).await.unwrap()
    else {
        panic!("public delivery failed");
    };
    let PublishOutcome::Published {
        message_ids: private_ids,
        ..
    } = publish_item(&h.state, private_queue, false).await.unwrap()
    else {
        panic!("private delivery failed");
    };
    let expected = serde_json::json!([
        {"channel_id": public.id, "channel": "Test", "url": format!("https://t.me/test_channel/{}", public_ids[0])},
        {"channel_id": private_id, "channel": "Private channel", "url": format!("https://t.me/c/1234567890/{}", private_ids[0])}
    ]);
    assert_eq!(h.page(&path).await["deliveries"], expected);

    public.tg_id = "@moved_channel".into();
    h.state
        .db
        .with(|conn| {
            channels::update(conn, &public)?;
            queue::requeue(conn, public_queue)
        })
        .unwrap();
    assert_eq!(h.page(&path).await["deliveries"], expected);
}

#[tokio::test]
async fn editor_state_can_move_between_verdicts_and_archive_but_cannot_reset_to_new() {
    let h = harness();
    let post = h.post_only("post-state").await;
    let path = format!("/posts/{post}");
    let detail = h.page(&path).await;
    assert_eq!(detail["post"]["state"], "new");
    assert_eq!(
        detail["states"],
        serde_json::json!(["approved", "rejected", "archived"])
    );
    for state in ["approved", "archived", "rejected", "approved"] {
        assert_eq!(
            h.send(h.post(&path, &format!("csrf={}&state={state}", h.ws.csrf)))
                .await
                .status(),
            StatusCode::OK
        );
        assert_eq!(h.page(&path).await["post"]["state"], state);
    }
    let reset = format!("csrf={}&state=new&title=Changed", h.ws.csrf);
    assert_eq!(
        h.send(h.post(&path, &reset)).await.status(),
        StatusCode::BAD_REQUEST
    );
    let detail = h.page(&path).await;
    assert_eq!(detail["post"]["state"], "approved");
    assert_eq!(detail["post"]["title"], "Artwork post-state");
}

#[tokio::test]
async fn remove_all_tags_clears_both_origins_and_source_tags_can_be_restored() {
    use nujijushi::db::{posts, tags};

    let h = harness();
    let post = h.post_only("untag").await;
    let other = h.post_only("untag-other").await;
    h.state
        .db
        .with(|conn| tags::add_manual(conn, post, &["original".into(), "favorite".into()]))
        .unwrap();
    let path = format!("/posts/{post}/tags");
    assert_eq!(
        h.send(h.post(&path, "csrf=bad&action=remove_all"))
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    let form = format!("csrf={}&action=remove_all", h.ws.csrf);
    assert_eq!(h.send(h.post(&path, &form)).await.status(), StatusCode::OK);
    assert_eq!(h.send(h.post(&path, &form)).await.status(), StatusCode::OK);

    let source_tag = h
        .state
        .db
        .with(|conn| {
            assert!(tags::provenance(conn, post)?.is_empty());
            assert_eq!(tags::for_post(conn, other)?, ["original"]);
            let mut updated = NormalizedPost::new("pixiv", "untag");
            updated.tags = vec!["original".into(), "newly_imported".into()];
            posts::upsert(conn, &updated, &[])?;
            assert_eq!(tags::for_post(conn, post)?, ["newly_imported"]);
            let removed = tags::removals(conn, post)?;
            assert_eq!(removed.len(), 1);
            assert_eq!(removed[0].name, "original");
            Ok(removed[0].id)
        })
        .unwrap();
    let undo = format!("csrf={}&action=undo&tag_id={source_tag}", h.ws.csrf);
    assert_eq!(h.send(h.post(&path, &undo)).await.status(), StatusCode::OK);
    h.state
        .db
        .with(|conn| {
            let restored = tags::provenance(conn, post)?
                .into_iter()
                .find(|tag| tag.id == source_tag)
                .unwrap();
            assert!(restored.source);
            assert!(!restored.manual);
            Ok(())
        })
        .unwrap();
}

#[tokio::test]
async fn web_review_validates_rewards_and_queues_new_suggestions_atomically() {
    use nujijushi::db::{posts, reputation};

    let mut h = harness();
    Arc::make_mut(&mut h.state.cfg).guest_reputation = true;
    h.ws = WebState::new(h.state.clone()).unwrap();
    let review_post = h.post_only("900").await;
    let queue_post = h.post_only("901").await;
    h.state
        .db
        .call(move |conn| {
            reputation::register_new(conn, review_post, 90)?;
            reputation::register_new(conn, queue_post, 90)?;
            Ok(())
        })
        .await
        .unwrap();

    let path = format!("/posts/{review_post}");
    assert_eq!(h.page(&path).await["guest_review"], true);
    for form in [
        "csrf=wrong&state=approved&approval_points=17".to_owned(),
        format!("csrf={}&state=approved&approval_points=21", h.ws.csrf),
    ] {
        assert_eq!(
            h.send(h.post(&path, &form)).await.status(),
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(
        h.state
            .db
            .with(|conn| Ok(posts::get(conn, review_post)?.state))
            .unwrap(),
        PostState::New
    );
    let form = format!("csrf={}&state=approved&approval_points=17", h.ws.csrf);
    assert_eq!(h.send(h.post(&path, &form)).await.status(), StatusCode::OK);
    assert_eq!(
        h.state
            .db
            .with(|conn| reputation::balance(conn, 90))
            .unwrap(),
        1700
    );

    let channel = h.add_channel().await;
    let form = format!(
        "csrf={}&action=queue&sel_{queue_post}=on&channel={}",
        h.ws.csrf, channel.id
    );
    for _ in 0..2 {
        assert_eq!(
            h.send(h.post("/posts", &form)).await.status(),
            StatusCode::OK
        );
    }
    assert_eq!(
        h.state
            .db
            .with(|conn| Ok(posts::get(conn, queue_post)?.state))
            .unwrap(),
        PostState::Approved
    );
    assert_eq!(
        h.state
            .db
            .with(|conn| reputation::balance(conn, 90))
            .unwrap(),
        2700
    );
    assert!(
        h.mock.texts().is_empty(),
        "the web request must not send Telegram DMs"
    );
}

#[tokio::test]
async fn review_decisions_record_manual_transitions_and_skip_noops() {
    use nujijushi::db::review_decisions::{self, ORIGIN_MANUAL, ReviewDecision};

    let h = harness();
    let post = h.post_only("decisions").await;
    let path = format!("/posts/{post}");

    // Automatic import hard-block rejections are not manual review decisions.
    let cfg = (*h.state.cfg).clone();
    let blocked = h
        .state
        .db
        .call(move |conn| {
            conn.execute(
                "INSERT INTO tag_rules (tag, action) VALUES ('blocked', 'block')",
                [],
            )?;
            let mut blocked = NormalizedPost::new("pixiv", "blocked-auto");
            blocked.tags.push("blocked".into());
            let id = nujijushi::db::posts::store_import(conn, &blocked, &[], None, false, &cfg)?
                .post_id
                .unwrap();
            Ok(id)
        })
        .await
        .unwrap();
    h.state
        .db
        .with(|conn| {
            assert_eq!(
                nujijushi::db::posts::get(conn, blocked)?.state,
                PostState::Rejected
            );
            assert!(review_decisions::for_post(conn, blocked)?.is_empty());
            Ok(())
        })
        .unwrap();

    // Owner approval records the principal label, and repeating it logs nothing.
    let approve = format!("csrf={}&state=approved", h.ws.csrf);
    assert_eq!(
        h.send(h.post(&path, &approve)).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        h.send(h.post(&path, &approve)).await.status(),
        StatusCode::OK
    );
    h.state
        .db
        .with(|conn| {
            let events = review_decisions::for_post(conn, post)?;
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].decision, ReviewDecision::Approved);
            assert_eq!(events[0].actor.as_deref(), Some("Owner"));
            assert_eq!(events[0].origin, ORIGIN_MANUAL);
            Ok(())
        })
        .unwrap();

    // A named admin's reversal records their label; archive is not a verdict.
    let (_, token) = h.create_admin("Curator", "view,curate").await;
    let cookie = h.login(&token).await;
    let csrf = h.session_json(&cookie).await["csrf"]
        .as_str()
        .unwrap()
        .to_string();
    let reject = format!("csrf={csrf}&state=rejected");
    assert_eq!(
        h.send(h.post_as(&path, &cookie, &reject)).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        h.send(h.post_as(&path, &cookie, &reject)).await.status(),
        StatusCode::OK
    );
    let archive = format!("csrf={csrf}&state=archived");
    assert_eq!(
        h.send(h.post_as(&path, &cookie, &archive)).await.status(),
        StatusCode::OK
    );
    h.state
        .db
        .with(|conn| {
            let events = review_decisions::for_post(conn, post)?;
            assert_eq!(events.len(), 2);
            assert_eq!(events[1].decision, ReviewDecision::Rejected);
            assert_eq!(events[1].actor.as_deref(), Some("Curator"));
            assert_eq!(events[1].origin, ORIGIN_MANUAL);
            Ok(())
        })
        .unwrap();

    // Bulk curation records once per actual transition with the same actor rule.
    let other = h.post_only("decisions-bulk").await;
    let bulk = format!("csrf={}&action=approve&sel_{other}=on", h.ws.csrf);
    for _ in 0..2 {
        assert_eq!(
            h.send(h.post("/posts", &bulk)).await.status(),
            StatusCode::OK
        );
    }
    h.state
        .db
        .with(|conn| {
            let events = review_decisions::for_post(conn, other)?;
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].decision, ReviewDecision::Approved);
            assert_eq!(events[0].actor.as_deref(), Some("Owner"));
            assert_eq!(events[0].origin, ORIGIN_MANUAL);
            Ok(())
        })
        .unwrap();
}

#[tokio::test]
async fn approval_likelihood_is_exposed_on_post_cards_and_detail() {
    use nujijushi::db::review_decisions::{self, ORIGIN_MANUAL, ReviewDecision};

    let h = harness();
    let post = h.post_only("likelihood").await;

    // Fewer than 10 decisions yields no estimate on either surface.
    let detail = h.page(&format!("/posts/{post}")).await;
    assert!(detail["approval"].is_null());
    let page = h.page("/posts?state=all").await;
    let card = page["cards"]
        .as_array()
        .unwrap()
        .iter()
        .find(|card| card["id"] == post)
        .expect("post card");
    assert!(card["approval"].is_null());

    // Ten alternating decisions on the post give a neutral 50% estimate.
    h.state
        .db
        .with(|conn| {
            for index in 0..10 {
                let decision = if index % 2 == 0 {
                    ReviewDecision::Approved
                } else {
                    ReviewDecision::Rejected
                };
                assert!(review_decisions::record_decision(
                    conn,
                    post,
                    decision,
                    Some("seed"),
                    ORIGIN_MANUAL,
                )?);
            }
            Ok(())
        })
        .unwrap();

    let expected = serde_json::json!({
        "score": 50,
        "sample_size": 10,
        "source": "heuristic",
        "model_version": null,
    });
    let detail = h.page(&format!("/posts/{post}")).await;
    assert_eq!(detail["approval"], expected);
    let page = h.page("/posts?state=all").await;
    let card = page["cards"]
        .as_array()
        .unwrap()
        .iter()
        .find(|card| card["id"] == post)
        .expect("post card");
    assert_eq!(card["approval"], expected);
}

#[tokio::test]
async fn a_csrf_failure_queues_nothing() {
    let h = harness();
    let channel = h.add_channel().await;
    h.queue_a_post("1", &channel).await;

    let response = h
        .send(h.post("/publish", &format!("csrf=wrong&channel_id={}", channel.id)))
        .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert!(h.jobs().await.is_empty(), "no job for a forged request");
    assert_eq!(h.mock.send_count(), 0);
}

/// The drain button queues an upload sweep, so it must check the token too: a
/// request that only carries the session cookie must not start it.
#[tokio::test]
async fn a_forged_storage_upload_is_refused() {
    let h = harness();
    for body in ["csrf=wrong", ""] {
        let response = h.send(h.post("/storage/drain", body)).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "body: {body}");
    }
    assert!(h.jobs().await.is_empty(), "no job for a forged request");
}

#[tokio::test]
async fn storage_upload_is_queued_instead_of_running_in_the_request() {
    let h = harness();
    let response = h
        .send(h.post("/storage/drain", &format!("csrf={}", h.ws.csrf)))
        .await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert_eq!(Harness::json(&response)["location"], "/");
    let response = h
        .send(h.post(
            "/storage/drain",
            &format!("csrf={}&back=/settings", h.ws.csrf),
        ))
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(Harness::json(&response)["location"], "/settings");

    let jobs = h.jobs().await;
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].kind, nujijushi::jobs::KIND_STORAGE_DRAIN);
    assert_eq!(jobs[0].state, "pending");

    // running it with no sink configured is a no-op that still closes the job
    h.run_worker_once().await;
    let job = h
        .state
        .db
        .call({
            let id = jobs[0].id;
            move |conn| job_db::get(conn, id)
        })
        .await
        .unwrap()
        .expect("job exists");
    assert_eq!(job.state, "done");
    assert!(
        job.message.unwrap_or_default().contains("mirror"),
        "the job says what it did"
    );
}

#[tokio::test]
async fn status_reports_jobs_and_queue_depth() {
    let h = harness();
    let channel = h.add_channel().await;
    h.queue_a_post("1", &channel).await;
    h.queue_a_post("2", &channel).await;
    let job_id = nujijushi::jobs::create_publish_channel_job(&h.state, channel.id)
        .await
        .unwrap()
        .expect("queued");

    let response = h.send(h.get("/api/status")).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get(header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok()),
        Some("no-store")
    );
    let body: serde_json::Value = serde_json::from_str(&body_text(response).await).unwrap();

    assert!(body["now"].is_string(), "got {body}");
    let jobs = body["jobs"].as_array().expect("jobs array");
    let job = jobs
        .iter()
        .find(|job| job["id"] == job_id)
        .unwrap_or_else(|| panic!("job {job_id} missing: {body}"));
    assert_eq!(job["kind"], "publish_channel");
    assert_eq!(job["kind_label"], "publish next");
    assert_eq!(job["state"], "pending");
    assert_eq!(job["active"], true);
    assert_eq!(job["payload"], channel.id.to_string());

    let channels = body["channels"].as_array().expect("channels array");
    assert_eq!(channels.len(), 1);
    let view = &channels[0];
    assert_eq!(view["id"], channel.id);
    assert_eq!(
        view["alias"], "test_channel",
        "the stored alias, without the @"
    );
    assert_eq!(view["queued"], 2, "two posts waiting");
    assert_eq!(view["publishing"], true, "a publish job is pending");
    assert_eq!(view["paused"], false);
}

#[tokio::test]
async fn status_is_not_readable_without_the_session_cookie() {
    let h = harness();
    let response = routes::router(h.ws.clone())
        .oneshot(Request::get("/api/status").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let location = response
        .headers()
        .get(header::LOCATION)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    assert!(location.starts_with("/login"), "got {location}");
}

#[tokio::test]
async fn the_jobs_page_lists_progress_and_a_retry_button() {
    let h = harness();
    // one job as the worker left it (a failed single-target import) and one
    // publish in flight — neither has anything to track
    let failed = h
        .state
        .db
        .call(|conn| {
            let id = job_db::create(conn, nujijushi::jobs::KIND_IMPORT, "https://x.test/a", 0)?;
            job_db::set_state(conn, id, "failed", Some("boom"))?;
            Ok(id)
        })
        .await
        .unwrap();
    let channel = h.add_channel().await;
    let running = nujijushi::jobs::create_publish_channel_job(&h.state, channel.id)
        .await
        .unwrap()
        .expect("queued");
    // a folder import really does walk many posts, so it *does* get a bar
    let folder = h
        .state
        .db
        .call(|conn| {
            let id = job_db::create(
                conn,
                nujijushi::jobs::KIND_IMPORT,
                &format!("https://x.test/{}", "folder".repeat(300)),
                0,
            )?;
            job_db::progress(conn, id, 3, 8)?;
            job_db::set_state(conn, id, "running", None)?;
            Ok(id)
        })
        .await
        .unwrap();
    let watch = h
        .state
        .db
        .call(|conn| job_db::create(conn, nujijushi::jobs::KIND_WATCH_CHECK, "1", 0))
        .await
        .unwrap();

    let page = h.page("/jobs").await;
    let jobs = &page["jobs"];
    assert_eq!(row(jobs, watch)["kind_label"], "watch check");
    assert_eq!(row(jobs, running)["kind_label"], "publish next");
    let tracked = row(jobs, folder);
    assert!(
        tracked["payload"]
            .as_str()
            .unwrap()
            .contains(&"folder".repeat(300))
    );
    assert_eq!(tracked["track"], true);
    assert_eq!(tracked["progress"], 3);
    assert_eq!(tracked["total"], 8);
    for id in [failed, running] {
        assert_eq!(row(jobs, id)["track"], false);
    }
    assert_eq!(row(jobs, failed)["retryable"], true);
    assert_eq!(page["parallel"], h.state.cfg.max_concurrent_imports);
}

#[tokio::test]
async fn retrying_a_failed_import_queues_a_new_job() {
    let h = harness();
    let failed = h
        .state
        .db
        .call(|conn| {
            let id = job_db::create(conn, nujijushi::jobs::KIND_IMPORT, "https://x.test/a", 0)?;
            job_db::set_state(conn, id, "failed", Some("boom"))?;
            Ok(id)
        })
        .await
        .unwrap();

    let response = h
        .send(h.post("/jobs/retry", &format!("csrf={}&id={failed}", h.ws.csrf)))
        .await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert!(
        Harness::message(&response).contains("re-queued"),
        "flash: {}",
        Harness::message(&response)
    );

    let jobs = h.jobs().await;
    assert_eq!(jobs.len(), 2, "the history keeps both attempts");
    let retried = jobs.iter().find(|job| job.id != failed).unwrap();
    assert_eq!(retried.kind, nujijushi::jobs::KIND_IMPORT);
    assert_eq!(retried.payload.as_deref(), Some("https://x.test/a"));
    assert_eq!(retried.state, "pending");
}

#[tokio::test]
async fn a_publish_job_is_not_retryable() {
    let h = harness();
    let channel = h.add_channel().await;
    let id = h
        .state
        .db
        .call({
            let channel_id = channel.id;
            move |conn| {
                let id = job_db::create(
                    conn,
                    nujijushi::jobs::KIND_PUBLISH_CHANNEL,
                    &channel_id.to_string(),
                    0,
                )?;
                job_db::set_state(conn, id, "failed", Some("chat not found"))?;
                Ok(id)
            }
        })
        .await
        .unwrap();

    let response = h
        .send(h.post("/jobs/retry", &format!("csrf={}&id={id}", h.ws.csrf)))
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        Harness::message(&response).contains("only imports can be retried"),
        "flash: {}",
        Harness::message(&response)
    );
    assert_eq!(h.jobs().await.len(), 1, "nothing new was queued");
}

#[tokio::test]
async fn initial_views_and_status_share_job_data() {
    let h = harness();
    let channel = h.add_channel().await;
    nujijushi::jobs::create_publish_channel_job(&h.state, channel.id)
        .await
        .unwrap()
        .expect("queued");
    // live progress only exists for a job that walks many posts, so the import
    // page needs one of those to have a bar to repaint
    h.state
        .db
        .call(|conn| {
            let id = job_db::create(
                conn,
                nujijushi::jobs::KIND_IMPORT,
                "https://x.test/folder",
                0,
            )?;
            job_db::progress(conn, id, 1, 4)?;
            job_db::set_state(conn, id, "running", None)?;
            Ok(id)
        })
        .await
        .unwrap();

    let watch = h
        .state
        .db
        .call(|conn| job_db::create(conn, nujijushi::jobs::KIND_WATCH_CHECK, "1", 0))
        .await
        .unwrap();
    let dashboard = h.page("/").await;
    let import = h.page("/import").await;
    let job = row(&dashboard["jobs"], watch);
    assert_eq!(job["kind_label"], "watch check");
    let polled = h.page(&format!("/jobs/{watch}/status")).await;
    for field in ["id", "kind", "state", "progress", "total", "retryable"] {
        assert_eq!(job[field], polled[field]);
    }
    assert_eq!(row(&dashboard["channels"], channel.id)["queued"], 0);
    // The import page is an import history, not a second copy of /jobs.
    assert!(
        import["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .all(|job| job["kind"] == "import")
    );
    assert!(
        import["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|job| job["progress"] == 1 && job["total"] == 4)
    );
}

/// Retrying a job that is still pending or running would fetch and store the
/// same target twice, so only a settled failure may be retried.
#[tokio::test]
async fn retrying_an_unfinished_import_is_refused() {
    let h = harness();
    let running = h
        .state
        .db
        .call(|conn| {
            let id = job_db::create(conn, nujijushi::jobs::KIND_IMPORT, "https://x.test/a", 0)?;
            job_db::set_state(conn, id, "running", None)?;
            Ok(id)
        })
        .await
        .unwrap();

    let response = h
        .send(h.post("/jobs/retry", &format!("csrf={}&id={running}", h.ws.csrf)))
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        Harness::message(&response).contains("only failed jobs can be retried"),
        "flash: {}",
        Harness::message(&response)
    );
    assert_eq!(
        h.jobs().await.len(),
        1,
        "no second import of the same target"
    );
}

/// The grid is about what is still to publish: delivered posts are hidden unless
/// asked for, and the filter says so.
#[tokio::test]
async fn the_grid_hides_sent_posts_until_asked() {
    let h = harness();
    let channel = h.add_channel().await;
    let (sent_post, queue_id) = h.queue_a_post("1", &channel).await;
    let waiting = h.post_only("2").await;
    h.state
        .db
        .call(move |conn| nujijushi::db::queue::mark_sent(conn, queue_id, "5", chrono::Utc::now()))
        .await
        .unwrap();

    assert_eq!(ids(&h.page("/posts").await["cards"]), vec![waiting]);
    let mut all = ids(&h.page("/posts?sent=all").await["cards"]);
    all.sort();
    assert_eq!(all, vec![sent_post, waiting]);
    assert_eq!(
        ids(&h.page("/posts?sent=yes").await["cards"]),
        vec![sent_post]
    );
}

#[tokio::test]
async fn both_pager_links_preserve_all_filters() {
    use nujijushi::db::{posts, queue};

    let h = harness();
    let channel = h.add_channel().await;
    let search = "sea + stars & moon?";
    let source = "archive & studio";
    let tag = "Night & Sky";
    let matching = h
        .state
        .db
        .with(|conn| {
            let mut matching = Vec::new();
            for index in 0..25 {
                let mut post = NormalizedPost::new(source, index.to_string());
                post.description = Some(search.into());
                post.tags = vec![tag.into()];
                let (id, _) = posts::upsert(conn, &post, &[])?;
                posts::set_state(conn, id, PostState::Approved)?;
                let queue_id = queue::enqueue_new(conn, id, channel.id, 0)?.unwrap();
                queue::mark_sent(conn, queue_id, "7", chrono::Utc::now())?;
                matching.push(id);
            }
            Ok(matching)
        })
        .unwrap();
    let nonmatching = h.post_only("unrelated").await;
    let filters = [
        ("search", search),
        ("state", "approved"),
        ("source", source),
        ("nsfw", "no"),
        ("sent", "yes"),
        ("tag", tag),
    ];
    let path = format!(
        "/posts?{}",
        url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(filters)
            .finish()
    );
    let link = |data: &serde_json::Value, key: &str, page: &str| {
        let href = data[key].as_str().unwrap();
        let parsed: std::collections::HashMap<_, _> =
            url::form_urlencoded::parse(href.strip_prefix("/posts?").unwrap().as_bytes()).collect();
        assert_eq!(parsed.len(), filters.len() + 2);
        assert_eq!(parsed["per_page"], "24");
        for (key, value) in filters {
            assert_eq!(parsed[key], value);
        }
        assert_eq!(parsed["page"], page);
        href.to_string()
    };

    let first = h.page(&path).await;
    assert_eq!(first["total"], 25);
    assert_eq!(ids(&first["cards"]).len(), 24);
    let second = h.page(&link(&first, "next_page", "2")).await;
    assert_eq!(second["total"], 25);
    assert_eq!(ids(&second["cards"]), vec![matching[0]]);
    assert!(!ids(&second["cards"]).contains(&nonmatching));
    assert!(second["next_page"].is_null());
    let back = h.page(&link(&second, "previous_page", "1")).await;
    assert_eq!(back["total"], 25);
    assert_eq!(ids(&back["cards"]), ids(&first["cards"]));
    assert!(back["previous_page"].is_null());
}

/// A rejected post is the curator's "no", so the grid hides it — but an explicit
/// state filter can always ask for it back, and the count agrees with the cards.
#[tokio::test]
async fn the_grid_hides_rejected_posts_until_asked() {
    let h = harness();
    let kept = h.post_only("1").await;
    let rejected = h.post_only("2").await;
    h.state
        .db
        .call(move |conn| nujijushi::db::posts::set_state(conn, rejected, PostState::Rejected))
        .await
        .unwrap();
    let page = h.page("/posts").await;
    assert_eq!(ids(&page["cards"]), vec![kept]);
    assert_eq!(page["total"], 1);
    assert_eq!(page["archive_total"], 2);
    let all = h.page("/posts?state=all").await;
    assert!(ids(&all["cards"]).contains(&rejected));
    assert_eq!(all["total"], 2);
    assert_eq!(all["archive_total"], 2);
    let only = h.page("/posts?state=rejected").await;
    assert_eq!(ids(&only["cards"]), vec![rejected]);
    assert_eq!(only["total"], 1);
    assert_eq!(only["filters"]["state"], "rejected");
}

#[tokio::test]
async fn post_search_matches_internal_id_with_or_without_hash() {
    let h = harness();
    let first = h.post_only("first").await;
    let second = h.post_only("second").await;
    let found = h
        .page(&format!("/posts?state=all&sent=all&search={second}"))
        .await;
    assert_eq!(ids(&found["cards"]), vec![second]);
    assert_eq!(found["total"], 1);
    assert_eq!(found["archive_total"], 2);
    let prefixed = h
        .page(&format!("/posts?state=all&sent=all&search=%23{second}"))
        .await;
    assert_eq!(ids(&prefixed["cards"]), vec![second]);
    assert_eq!(prefixed["total"], 1);
    assert_eq!(first, second - 1);
    let missing = h
        .page(&format!(
            "/posts?state=all&sent=all&search=%23{}",
            second + 99
        ))
        .await;
    assert!(ids(&missing["cards"]).is_empty());
    assert_eq!(missing["total"], 0);
    assert_eq!(missing["archive_total"], 2);
}

/// The post page says how much is stored for the post, not just how many files.
#[tokio::test]
async fn the_post_page_totals_the_media_size() {
    let h = harness();
    let sizes = [400_000i64, 350_000, 500_000, 250_000];
    let media: Vec<NewMedia> = sizes
        .iter()
        .enumerate()
        .map(|(i, bytes)| NewMedia {
            blob_hash: format!("big-{i}-").repeat(8),
            ext: "png".into(),
            mime: None,
            width: Some(100),
            height: Some(100),
            bytes: *bytes,
            is_video: false,
            poster_hash: None,
            sensitive: false,
            meta_json: None,
        })
        .collect();
    let post = NormalizedPost::new("pixiv", "sized");
    let post_id = h
        .state
        .db
        .call(move |conn| nujijushi::db::posts::upsert(conn, &post, &media))
        .await
        .unwrap()
        .0;

    let total = nujijushi::model::format_bytes(sizes.iter().sum::<i64>() as u64);
    let page = h.page(&format!("/posts/{post_id}")).await;
    assert_eq!(page["media_total"], total);
    assert_eq!(page["media"].as_array().unwrap().len(), sizes.len());
}

/// A post that a non-admin submitted says so, with their handle; an admin's own
/// import stays quiet.
#[tokio::test]
async fn a_guest_submission_is_badged_in_the_grid() {
    let h = harness();
    let guest_post = h.post_only("1").await;
    let admin_post = h.post_only("2").await;
    h.state
        .db
        .call(move |conn| {
            conn.execute(
                "INSERT INTO users (tg_id, username, first_name, role, created_at)
                 VALUES (7, 'fan', NULL, 'guest', '2026-01-01T00:00:00Z'),
                        (8, 'boss', NULL, 'admin', '2026-01-01T00:00:00Z')",
                [],
            )?;
            nujijushi::db::posts::set_submitted_by(conn, guest_post, 7)?;
            nujijushi::db::posts::set_submitted_by(conn, admin_post, 8)
        })
        .await
        .unwrap();

    let page = h.page("/posts").await;
    assert_eq!(row(&page["cards"], guest_post)["submitter"], "@fan");
    assert_eq!(row(&page["cards"], guest_post)["submitter_guest"], true);
    assert_eq!(row(&page["cards"], admin_post)["submitter_guest"], false);
    let detail = h.page(&format!("/posts/{guest_post}")).await;
    assert_eq!(detail["submitter"]["label"], "@fan");
    assert_eq!(detail["submitter"]["admin"], false);
}

/// A queue that is not moving is explained: no heartbeat means the scheduler is
/// not running (`serve` never schedules).
#[tokio::test]
async fn the_dashboard_says_when_the_scheduler_is_not_running() {
    let h = harness();
    let page = h.page("/").await;
    assert_eq!(page["scheduler"]["stale"], true);
    let steps = page["setup"]["steps"].as_array().unwrap();
    for title in ["Add a channel", "Import artwork", "Queue a post"] {
        assert!(steps.iter().any(|step| step["title"] == title));
    }

    h.state
        .db
        .set_setting(
            nujijushi::queue::scheduler::TICK_KEY,
            &chrono::Utc::now().to_rfc3339(),
        )
        .unwrap();
    assert_eq!(h.page("/").await["scheduler"]["stale"], false);

    let status: serde_json::Value =
        serde_json::from_str(&body_text(h.send(h.get("/api/status")).await).await).unwrap();
    assert_eq!(status["scheduler"]["stale"], false);
    assert!(status["scheduler"]["age_secs"].is_number());
}

/// The queue and the post page answer "when does this actually go out?" with the
/// same projection: 30-minute channel, two queued posts → now and in 30 minutes.
#[tokio::test]
async fn the_queue_and_post_pages_show_when_a_post_goes_out() {
    let h = harness();
    let channel = h.add_channel().await;
    let (post_id, _) = h.queue_a_post("1", &channel).await;
    h.queue_a_post("2", &channel).await;

    let queue = h.page(&format!("/channels/{}/queue", channel.id)).await;
    let items = queue["items"].as_array().unwrap();
    assert!(items.iter().any(|item| item["eta_in"] == "30m"));
    assert!(
        items
            .iter()
            .all(|item| item["projected"].as_u64().is_some())
    );
    let detail = h.page(&format!("/posts/{post_id}")).await;
    let item = items
        .iter()
        .find(|item| item["post_id"] == post_id)
        .unwrap();
    assert_eq!(detail["captions"][0]["eta_in"], item["eta_in"]);
}

#[cfg(unix)]
#[tokio::test]
async fn fanbox_watch_imports_creator_media_with_session_and_retries_restricted_downloads() {
    use nujijushi::db::{posts, watches};
    use nujijushi::jobs::worker::JobWorker;
    use std::os::unix::fs::PermissionsExt;

    let mut h = harness();
    let base = h._dir.path();
    let script = base.join("fake-fanbox-gallery-dl");
    std::fs::write(
        &script,
        r#"#!/bin/sh
set -eu
fixture_dir=$(dirname "$0")
scan=false
staging=
for arg in "$@"; do
    if [ "$staging" = 'next' ]; then staging="$arg"; fi
    if [ "$arg" = '-d' ]; then staging='next'; fi
    if [ "$arg" = '--dump-json' ]; then scan=true; fi
    target="$arg"
done
if "$scan"; then
    printf '%s\n' "$@" > "$fixture_dir/fanbox-scan-args"
    cat "$fixture_dir/fanbox-list.json"
else
    printf '%s\n' "$@" > "$fixture_dir/fanbox-download-args"
    case "$target" in https://paper-bird.fanbox.cc/posts/*) ;; *) exit 1 ;; esac
    id=$(basename "$target")
    printf '%s\n' "$id" >> "$fixture_dir/fanbox-downloads"
    restricted=false
    if [ -f "$fixture_dir/restrict-$id" ]; then restricted=true; fi
    cp "$fixture_dir/source.png" "$staging/image.png"
    printf '{"category":"fanbox","creatorId":"paper-bird","id":"%s","publishedDatetime":"2025-09-02T14:11:03+09:00","isRestricted":%s,"isCoverImage":%s,"hasAdultContent":true,"user":{"name":"Paper Bird","userId":"720"},"tags":["source-tag"]}' "$id" "$restricted" "$restricted" > "$staging/image.png.json"
fi
"#,
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    image::RgbImage::from_pixel(16, 16, image::Rgb([80, 30, 10]))
        .save(base.join("source.png"))
        .unwrap();
    let cookie = h.state.cfg.cookies_dir().join("fanbox.txt");
    std::fs::write(&cookie, "# mock FANBOX session\n").unwrap();
    let cfg = Arc::make_mut(&mut h.state.cfg);
    cfg.gallery_dl = script.to_str().unwrap().into();
    cfg.proxy_url = Some("http://127.0.0.1:9443".into());
    h.ws = WebState::new(h.state.clone()).unwrap();

    let save = |url: &str| {
        url::form_urlencoded::Serializer::new(String::new())
            .append_pair("csrf", &h.ws.csrf)
            .append_pair("name", "Paper Bird")
            .append_pair("url", url)
            .append_pair("initial_batch", "5")
            .finish()
    };
    let response = h
        .send(h.post("/watches", &save("https://www.fanbox.cc/@paper-bird")))
        .await;
    assert_eq!(Harness::message(&response), "Watch added");
    let alias = h
        .send(h.post("/watches", &save("https://paper-bird.fanbox.cc/")))
        .await;
    assert_eq!(Harness::message(&alias), "This feed is already watched");
    let page = h.page("/watches").await;
    assert_eq!(
        page["watches"][0]["url"],
        "https://paper-bird.fanbox.cc/posts"
    );
    assert_eq!(page["watches"][0]["source"], "fanbox");
    let watch_id = page["watches"][0]["id"].as_i64().unwrap();
    let check_path = format!("/watches/{watch_id}/check");
    let csrf = format!("csrf={}", h.ws.csrf);
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/watched_gallery_listings.json")).unwrap();
    let list_path = base.join("fanbox-list.json");
    std::fs::write(&list_path, serde_json::to_vec(&fixture["fanbox"]).unwrap()).unwrap();
    let restricted = base.join("restrict-501");
    std::fs::write(&restricted, "").unwrap();

    let worker = JobWorker::new(h.state.clone());
    let first = h.send(h.post(&check_path, &csrf)).await;
    assert_eq!(first.status(), StatusCode::ACCEPTED);
    assert_eq!(worker.drain().await.unwrap(), 1);
    let scan_args = std::fs::read_to_string(base.join("fanbox-scan-args")).unwrap();
    let download_args = std::fs::read_to_string(base.join("fanbox-download-args")).unwrap();
    for args in [&scan_args, &download_args] {
        assert!(args.contains(&format!("--cookies\n{}\n", cookie.display())));
        assert!(args.contains("--proxy\nhttp://127.0.0.1:9443\n"));
        assert!(args.contains("extractor.fanbox.embeds=false\n"));
    }
    assert!(scan_args.contains("--post-range\n1-5\n"));
    assert_eq!(page["watches"].as_array().unwrap().len(), 1);
    let failed = h.page("/watches").await;
    assert_eq!(failed["watches"][0]["job"]["state"], "failed");
    assert!(
        failed["watches"][0]["job"]["message"]
            .as_str()
            .unwrap()
            .contains("cannot access this post")
    );
    h.state
        .db
        .with(|conn| {
            assert_eq!(watches::pending_count(conn, watch_id)?, 1);
            assert!(posts::find_by_source_id(conn, "fanbox", "501")?.is_none());
            assert!(posts::find_by_source_id(conn, "fanbox", "504")?.is_none());
            Ok(())
        })
        .unwrap();

    std::fs::remove_file(restricted).unwrap();
    std::fs::write(&list_path, "[]").unwrap();
    assert_eq!(
        h.send(h.post(&check_path, &csrf)).await.status(),
        StatusCode::ACCEPTED
    );
    assert_eq!(worker.drain().await.unwrap(), 1);
    let scan_args = std::fs::read_to_string(base.join("fanbox-scan-args")).unwrap();
    assert!(
        scan_args.contains("--date-after\n1756789862\n"),
        "{scan_args}"
    );
    assert_eq!(
        std::fs::read_to_string(base.join("fanbox-downloads")).unwrap(),
        "501\n501\n"
    );
    h.state
        .db
        .with(|conn| {
            let id = posts::find_by_source_id(conn, "fanbox", "501")?.unwrap();
            let post = posts::get(conn, id)?;
            assert_eq!(post.state, PostState::New);
            assert_eq!(
                post.url.as_deref(),
                Some("https://paper-bird.fanbox.cc/posts/501")
            );
            assert_eq!(post.rating, Rating::Explicit);
            assert!(post.media[0].sensitive);
            assert_eq!(
                post.posted_at.unwrap().to_rfc3339(),
                "2025-09-02T05:11:03+00:00"
            );
            let author = post.author.unwrap();
            assert_eq!(author.handle.as_deref(), Some("paper-bird"));
            assert_eq!(author.name.as_deref(), Some("Paper Bird"));
            assert_eq!(author.url.as_deref(), Some("https://paper-bird.fanbox.cc"));
            assert_eq!(watches::pending_count(conn, watch_id)?, 0);
            Ok(())
        })
        .unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn watched_source_checks_persist_discovery_retries_and_curation() {
    use nujijushi::db::{posts, watches};
    use nujijushi::jobs::worker::JobWorker;
    use std::os::unix::fs::PermissionsExt;

    let mut h = harness();
    let base = h._dir.path();
    let script = base.join("fake-gallery-dl");
    std::fs::write(
        &script,
        r#"#!/bin/sh
set -eu
fixture_dir=$(dirname "$0")
scan=false
staging=
for arg in "$@"; do
    if [ "$staging" = 'next' ]; then staging="$arg"; fi
    if [ "$arg" = '-d' ]; then staging='next'; fi
    if [ "$arg" = '--dump-json' ]; then scan=true; fi
    target="$arg"
done
if "$scan"; then
    printf '%s\n' "$@" > "$fixture_dir/listing-args"
    cat "$fixture_dir/listing.json"
else
    id=$(basename "$target")
    printf '%s\n' "$id" >> "$fixture_dir/downloads"
    cp "$fixture_dir/source.png" "$staging/image.png"
    printf '{"id":%s,"category":"pixiv","tags":["source_tag"]}' "$id" > "$staging/image.png.json"
    if [ -f "$fixture_dir/fail-$id" ]; then exit 1; fi
fi
"#,
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    image::RgbImage::from_pixel(16, 16, image::Rgb([10, 20, 30]))
        .save(base.join("source.png"))
        .unwrap();
    Arc::make_mut(&mut h.state.cfg).gallery_dl = script.to_str().unwrap().into();
    h.ws = WebState::new(h.state.clone()).unwrap();

    let save = format!(
        "csrf={}&name=Pixiv+Art&url=https%3A%2F%2Fwww.pixiv.net%2Fen%2Fusers%2F123&initial_batch=2",
        h.ws.csrf
    );
    assert_eq!(
        h.send(h.post("/watches", &save.replace(&h.ws.csrf, "bad")))
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        h.send(h.post("/watches", &save)).await.status(),
        StatusCode::OK
    );
    let watch_id = h
        .state
        .db
        .with(|conn| Ok(watches::list(conn)?[0].id))
        .unwrap();
    let check_url = format!("/watches/{watch_id}/check");
    let form = format!("csrf={}", h.ws.csrf);
    let check = |h: &Harness| h.post(&check_url, &form);
    let body = |ids: &[(u32, u32)]| {
        let records: Vec<_> = ids.iter().map(|(id, day)| serde_json::json!([
            3, "https://i.pximg.net/image.png", {"id":id,"category":"pixiv","date":format!("2025-01-{day:02}T00:00:00Z")}
        ])).collect();
        serde_json::to_vec(&records).unwrap()
    };
    std::fs::write(base.join("listing.json"), body(&[(3, 3), (2, 2), (1, 1)])).unwrap();
    std::fs::write(base.join("fail-2"), "").unwrap();

    assert_eq!(h.send(check(&h)).await.status(), StatusCode::ACCEPTED);
    let second = h.send(check(&h)).await;
    assert_eq!(Harness::message(&second), "A check is already active");
    assert!(!base.join("listing-args").exists());
    let watches = h.page("/watches").await;
    assert_eq!(watches["watches"][0]["name"], "Pixiv Art");
    assert_eq!(watches["watches"][0]["job"]["active"], true);
    assert!(watches["watches"][0]["last_run_at"].is_null());
    let status = body_text(h.send(h.get("/api/status")).await).await;
    assert!(status.contains("\"watch_jobs\"") && status.contains("\"watch_check\""));

    let worker = JobWorker::new(h.state.clone());
    assert_eq!(worker.drain().await.unwrap(), 1);
    let args = std::fs::read_to_string(base.join("listing-args")).unwrap();
    assert!(args.contains("--post-range\n1-2\n"));
    assert!(
        std::fs::read_to_string(base.join("downloads"))
            .unwrap()
            .contains("2\n3\n")
    );
    let post_id = h
        .state
        .db
        .with(|conn| {
            assert!(posts::find_by_source_id(conn, "pixiv", "1")?.is_none());
            assert!(posts::find_by_source_id(conn, "pixiv", "2")?.is_none());
            assert_eq!(watches::pending_count(conn, watch_id)?, 1);
            let id = posts::find_by_source_id(conn, "pixiv", "3")?.unwrap();
            posts::set_state(conn, id, PostState::Approved)?;
            nujijushi::db::tags::add_manual(conn, id, &["curated".into()])?;
            Ok(id)
        })
        .unwrap();
    let first_check = &h.page("/watches").await["watches"][0];
    assert!(
        first_check["job"]["message"]
            .as_str()
            .unwrap()
            .contains("1 added · 0 skipped (already archived) · 1 failed · 1 pending")
    );
    assert!(first_check["last_run_at"].as_str().is_some());
    assert!(first_check["next_run_at"].as_str().is_some());

    let toggle_url = format!("/watches/{watch_id}/toggle");
    assert_eq!(
        h.send(h.post(&toggle_url, "csrf=bad&action=pause"))
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    let pause = h
        .send(h.post(&toggle_url, &format!("{form}&action=pause")))
        .await;
    assert_eq!(Harness::message(&pause), "Watch paused");
    assert_eq!(h.send(check(&h)).await.status(), StatusCode::BAD_REQUEST);
    let paused = h.page("/watches").await;
    assert_eq!(paused["watches"][0]["enabled"], false);
    assert!(paused["watches"][0]["next_run_at"].is_null());

    std::fs::remove_file(base.join("fail-2")).unwrap();
    let already_archived = h.post_only("6").await;
    h.state
        .db
        .with(|conn| posts::set_notes(conn, already_archived, Some("curator note")))
        .unwrap();
    std::fs::write(
        base.join("listing.json"),
        body(&[(6, 5), (5, 4), (4, 3), (3, 3), (5, 4)]),
    )
    .unwrap();
    let reopened = AppState::open((*h.state.cfg).clone(), h.state.transport.clone()).unwrap();
    reopened
        .db
        .with(|conn| {
            let watch = watches::get(conn, watch_id)?;
            assert!(!watch.enabled);
            assert!(watch.checkpoint.is_some());
            assert_eq!(watches::pending_count(conn, watch_id)?, 1);
            Ok(())
        })
        .unwrap();
    let resume = h
        .send(h.post(&toggle_url, &format!("{form}&action=resume")))
        .await;
    assert_eq!(Harness::message(&resume), "Watch resumed");
    let worker = JobWorker::new(reopened);
    assert_eq!(h.send(check(&h)).await.status(), StatusCode::ACCEPTED);
    assert_eq!(
        h.page("/watches").await["watches"][0]["last_run_at"],
        first_check["last_run_at"]
    );
    assert_eq!(worker.drain().await.unwrap(), 1);
    assert_ne!(
        h.page("/watches").await["watches"][0]["last_run_at"],
        first_check["last_run_at"]
    );
    let downloads = std::fs::read_to_string(base.join("downloads")).unwrap();
    assert_eq!(downloads, "2\n3\n4\n5\n2\n");
    let html = body_text(h.send(h.get("/watches")).await).await;
    assert!(html.contains("3 added · 1 skipped (already archived) · 0 failed"));
    assert!(
        std::fs::read_to_string(base.join("listing-args"))
            .unwrap()
            .contains("--date-after\n")
    );
    h.state
        .db
        .with(|conn| {
            let post = posts::get(conn, post_id)?;
            assert_eq!(post.state, PostState::Approved);
            assert!(post.tags.contains(&"curated".into()));
            assert_eq!(
                posts::get(conn, already_archived)?.notes.as_deref(),
                Some("curator note")
            );
            assert_eq!(watches::pending_count(conn, watch_id)?, 0);
            assert!(nujijushi::db::queue::for_post(conn, post_id)?.is_empty());
            Ok(())
        })
        .unwrap();

    let _response = h.send(check(&h)).await;
    assert_eq!(worker.drain().await.unwrap(), 1);
    assert_eq!(
        std::fs::read_to_string(base.join("downloads")).unwrap(),
        downloads
    );

    let checkpoint = h
        .state
        .db
        .with(|conn| Ok(watches::get(conn, watch_id)?.checkpoint))
        .unwrap();
    std::fs::write(
        base.join("listing.json"),
        br#"[[-1,{"error":"AuthRequired","message":"hidden"}]]"#,
    )
    .unwrap();
    let _response = h.send(check(&h)).await;
    assert_eq!(worker.drain().await.unwrap(), 1);
    let html = body_text(h.send(h.get("/watches")).await).await;
    assert!(html.contains("gallery-dl feed scan failed (AuthRequired)"));
    assert_eq!(
        h.state
            .db
            .with(|conn| Ok(watches::get(conn, watch_id)?.checkpoint))
            .unwrap(),
        checkpoint
    );

    let remove_url = format!("/watches/{watch_id}/remove");
    assert_eq!(
        h.send(h.post(&remove_url, &form)).await.status(),
        StatusCode::OK
    );
    assert!(h.state.db.with(|conn| posts::get(conn, post_id)).is_ok());
}

fn artwork() -> image::RgbImage {
    image::RgbImage::from_fn(180, 144, |x, y| {
        let color = match x / 20 {
            0 | 4 => 230,
            2 | 5 | 8 => 45,
            _ => 130,
        };
        image::Rgb([color - (y / 12) as u8, color, color])
    })
}

/// Smooth gradients and multiple overlapping shapes give perceptual hashes
/// varied low-frequency coefficients, unlike the flat bars above.
fn textured_artwork() -> image::RgbImage {
    image::RgbImage::from_fn(180, 144, |x, y| {
        let (x, y) = (f64::from(x), f64::from(y));
        let red = 125.0
            + 70.0 * (x / 13.0).sin()
            + 35.0 * (y / 11.0).cos()
            + 15.0 * ((x + y) / 7.0).sin();
        let green = 120.0
            + 60.0 * (x / 17.0 + 1.0).sin()
            + 40.0 * (y / 7.0).cos()
            + 20.0 * ((x - y) / 9.0).sin();
        let blue = 130.0
            + 50.0 * (x / 9.0 + 2.0).sin()
            + 45.0 * (y / 13.0).cos()
            + 25.0 * ((x + 2.0 * y) / 11.0).sin();
        image::Rgb([red as u8, green as u8, blue as u8])
    })
}

fn encode_image(img: image::RgbImage, format: image::ImageFormat) -> Vec<u8> {
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::from(img)
        .write_to(&mut bytes, format)
        .unwrap();
    bytes.into_inner()
}

fn archive_test_images(state: &AppState, source: &str, id: &str, files: &[(&[u8], &str)]) -> i64 {
    let mut post = NormalizedPost::new(source, id);
    post.title = Some(format!("{source} artwork"));
    post.url = Some(format!("https://example.test/{source}/{id}"));
    let mut items = Vec::new();
    for (bytes, ext) in files {
        let blob = state.blobs.ingest_bytes(bytes, ext).unwrap();
        state.blobs.write_thumb(&blob.hash, bytes, 512).unwrap();
        items.push(NewMedia {
            blob_hash: blob.hash,
            ext: blob.ext,
            mime: None,
            width: blob.width,
            height: blob.height,
            bytes: blob.bytes,
            is_video: false,
            poster_hash: None,
            sensitive: false,
            meta_json: None,
        });
    }
    state
        .db
        .with(|conn| nujijushi::db::posts::upsert(conn, &post, &items))
        .unwrap()
        .0
}

fn reorder_form(csrf: &str, version: &str, order: &[i64]) -> String {
    let ids = order
        .iter()
        .map(i64::to_string)
        .collect::<Vec<_>>()
        .join(",");
    format!("csrf={csrf}&action=reorder&gallery_version={version}&media_ids={ids}")
}

/// Like `archive_test_images`, but stores an author so author-scoped rules apply.
fn archive_authored_images(
    state: &AppState,
    source: &str,
    id: &str,
    artist: &str,
    files: &[(&[u8], &str)],
) -> i64 {
    let mut post = NormalizedPost::new(source, id);
    post.title = Some(format!("{source} artwork"));
    post.url = Some(format!("https://example.test/{source}/{id}"));
    post.author = Some(PostAuthor {
        source_id: artist.into(),
        name: Some(artist.into()),
        handle: None,
        url: None,
    });
    let mut items = Vec::new();
    for (bytes, ext) in files {
        let blob = state.blobs.ingest_bytes(bytes, ext).unwrap();
        state.blobs.write_thumb(&blob.hash, bytes, 512).unwrap();
        items.push(NewMedia {
            blob_hash: blob.hash,
            ext: blob.ext,
            mime: None,
            width: blob.width,
            height: blob.height,
            bytes: blob.bytes,
            is_video: false,
            poster_hash: None,
            sensitive: false,
            meta_json: None,
        });
    }
    state
        .db
        .with(|conn| nujijushi::db::posts::upsert(conn, &post, &items))
        .unwrap()
        .0
}

#[tokio::test]
async fn gallery_reorder_keeps_duplicate_identity_and_drives_publishing_and_exports() {
    use nujijushi::db::{media_merges as gallery, posts, queue};
    use nujijushi::media::compress::Compression;
    use nujijushi::tg::publish::{PublishOutcome, publish_item};

    let h = harness();
    let channel = h.add_channel().await;
    let [a, b, c, new] = [30, 60, 90, 120].map(|shade| {
        encode_image(
            image::RgbImage::from_pixel(8, 8, image::Rgb([shade, 0, 0])),
            image::ImageFormat::Png,
        )
    });
    let id = archive_test_images(
        &h.state,
        "local",
        "ordered",
        &[(&a, "png"), (&b, "png"), (&a, "png"), (&c, "png")],
    );
    let load = || h.state.db.with(|conn| posts::get(conn, id)).unwrap();
    let version = || {
        h.state
            .db
            .with(|conn| gallery::current_revision(conn, id))
            .unwrap()
    };
    let original = load();
    let [a_id, b_id, second_a, c_id] = std::array::from_fn(|index| original.media[index].id);
    let initial_version = version();
    h.state
        .db
        .with(|conn| gallery::set_hidden(conn, id, second_a, &initial_version, true))
        .unwrap();
    let revision = version();
    let order = [second_a, c_id, b_id, a_id];
    let endpoint = format!("/posts/{id}/media");
    let csrf = &h.ws.csrf;
    let form = reorder_form(csrf, &revision, &order);
    for rejected in [
        reorder_form("bad", &revision, &order),
        reorder_form(csrf, &revision, &[a_id, a_id, b_id, c_id]),
        reorder_form(csrf, &revision, &[a_id, b_id, c_id]),
        reorder_form(csrf, &revision, &[a_id, b_id, c_id, -1]),
        format!("csrf={csrf}&action=reorder&gallery_version={revision}&media_ids=artwork"),
    ] {
        assert_eq!(
            h.send(h.post(&endpoint, &rejected)).await.status(),
            StatusCode::BAD_REQUEST
        );
    }
    let job = h
        .state
        .db
        .with(|conn| {
            Ok(gallery::enqueue_compression(
                conn,
                id,
                None,
                &revision,
                Compression::new(85, false)?,
            )?
            .unwrap())
        })
        .unwrap();
    let active = h.send(h.post(&endpoint, &form)).await;
    assert_eq!(active.status(), StatusCode::BAD_REQUEST);
    assert!(body_text(active).await.contains("gallery edit to finish"));
    let queue_id = h
        .state
        .db
        .with(|conn| {
            job_db::set_state(conn, job, "failed", None)?;
            Ok(queue::enqueue_new(conn, id, channel.id, 0)?.unwrap())
        })
        .unwrap();
    assert!(
        nujijushi::queue::lease::acquire_for_gallery(
            &h.state,
            queue_id,
            channel.tg_id.clone(),
            id,
            revision.clone()
        )
        .await
        .unwrap()
        .is_some()
    );
    let sending = h.send(h.post(&endpoint, &form)).await;
    assert_eq!(sending.status(), StatusCode::BAD_REQUEST);
    assert!(body_text(sending).await.contains("current send"));
    h.state
        .db
        .with(|conn| queue::release(conn, queue_id))
        .unwrap();
    assert_eq!(version(), revision);

    assert_eq!(
        h.send(h.post(&endpoint, &form)).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        load()
            .media
            .into_iter()
            .map(|item| item.id)
            .collect::<Vec<_>>(),
        order
    );
    assert_eq!(
        h.page(&format!("/posts/{id}")).await["media"][0]["hidden"],
        true
    );
    assert_eq!(
        h.send(h.post(&endpoint, &form)).await.status(),
        StatusCode::BAD_REQUEST
    );
    assert!(
        nujijushi::queue::lease::acquire_for_gallery(
            &h.state,
            queue_id,
            channel.tg_id.clone(),
            id,
            revision
        )
        .await
        .unwrap()
        .is_none()
    );

    let export = tempfile::tempdir().unwrap();
    let share = export.path().join("share");
    let mirror = export.path().join("mirror");
    let mut mirrored = h.state.clone();
    Arc::make_mut(&mut mirrored.cfg).storage.local = Some(nujijushi::config::LocalSinkConfig {
        path: mirror.clone(),
    });
    assert_eq!(
        nujijushi::storage::share(&h.state, &share).await.unwrap(),
        (1, 0)
    );
    assert_eq!(
        nujijushi::storage::enqueue(&mirrored, &[id]).await.unwrap(),
        1
    );
    assert_eq!(nujijushi::storage::drain(&mirrored, 10).await.unwrap(), 1);
    let outgoing = h
        .state
        .db
        .with(|conn| gallery::outgoing_post(conn, id))
        .unwrap();
    let planned = nujijushi::storage::plan(&h.state, &outgoing).await.unwrap();
    for root in [&share, &mirror] {
        assert!(!root.join(&planned.dir).join("00.png").exists());
        for (position, bytes) in [&c, &b, &a].into_iter().enumerate() {
            assert_eq!(
                &std::fs::read(
                    root.join(&planned.dir)
                        .join(format!("{:02}.png", position + 1))
                )
                .unwrap(),
                bytes
            );
        }
    }
    assert!(matches!(
        publish_item(&h.state, queue_id, false).await.unwrap(),
        PublishOutcome::Published { .. }
    ));
    let sent = h.mock.sends();
    let sent_paths: Vec<_> = sent
        .iter()
        .flat_map(|send| send.media.iter().map(|item| &item.path))
        .collect();
    assert_eq!(
        sent_paths,
        planned
            .files
            .iter()
            .map(|file| &file.path)
            .collect::<Vec<_>>()
    );

    assert_eq!(
        archive_test_images(
            &h.state,
            "local",
            "ordered",
            &[
                (&b, "png"),
                (&a, "png"),
                (&new, "png"),
                (&a, "png"),
                (&c, "png")
            ]
        ),
        id
    );
    let reimported = load();
    assert_eq!(
        reimported.media[..4]
            .iter()
            .map(|item| item.blob_hash.as_str())
            .collect::<Vec<_>>(),
        [2, 3, 1, 0].map(|index| original.media[index].blob_hash.as_str())
    );
    assert_eq!(
        reimported.media[4].blob_hash,
        blake3::hash(&new).to_hex().as_str()
    );
    assert_eq!(
        h.page(&format!("/posts/{id}")).await["media"][0]["hidden"],
        true
    );
}

#[tokio::test]
async fn gallery_reorder_carries_merge_and_compression_and_undo_expands_at_the_new_position() {
    use nujijushi::db::{media_merges as gallery, posts};
    use nujijushi::jobs::{self, worker::JobWorker};
    use nujijushi::media::compress::Compression;

    let h = harness();
    let panels: Vec<_> = (1..=4)
        .map(|shade| {
            encode_image(
                image::RgbImage::from_pixel(8, 8, image::Rgb([shade, 20, 30])),
                image::ImageFormat::Png,
            )
        })
        .collect();
    let files = panels
        .iter()
        .map(|bytes| (bytes.as_slice(), "png"))
        .collect::<Vec<_>>();
    let id = archive_test_images(&h.state, "local", "ordered-merge", &files);
    let load = || h.state.db.with(|conn| posts::get(conn, id)).unwrap();
    let version = || {
        h.state
            .db
            .with(|conn| gallery::current_revision(conn, id))
            .unwrap()
    };
    let original = load();
    let reorder = |order: &[i64]| {
        let revision = version();
        h.state
            .db
            .with(|conn| gallery::reorder(conn, id, order, &revision))
            .unwrap()
    };
    reorder(&[3, 0, 2, 1].map(|index| original.media[index].id));
    let selected = vec![original.media[2].id, original.media[3].id];
    let worker = JobWorker::new(h.state.clone());
    let job = jobs::create_merge_media_job(&h.state, id, selected, version(), None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(worker.drain().await.unwrap(), 1);
    assert_eq!(h.job_state(job).await, "done");
    let merged = load();
    assert_eq!(merged.media[0].width, Some(16));
    assert_eq!(merged.media[1].blob_hash, original.media[0].blob_hash);
    let job = jobs::create_compress_media_job(
        &h.state,
        id,
        Some(merged.media[0].id),
        version(),
        Compression::new(75, false).unwrap(),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(worker.drain().await.unwrap(), 1);
    assert_eq!(h.job_state(job).await, "done");
    let compressed = load();
    reorder(&[1, 2, 0].map(|index| compressed.media[index].id));
    let moved = load();
    assert_eq!(moved.media[2].blob_hash, compressed.media[0].blob_hash);
    let revision = version();
    let merge = h
        .state
        .db
        .with(|conn| {
            assert_eq!(gallery::compressed_positions(conn, id)?, [2]);
            let merges = gallery::undo_ids(conn, id)?;
            assert_eq!(merges[0].0, 2);
            gallery::undo_compression(conn, id, moved.media[2].id, &revision)?;
            Ok(merges[0].1)
        })
        .unwrap();
    assert_eq!(load().media[2].blob_hash, merged.media[0].blob_hash);
    let revision = version();
    h.state
        .db
        .with(|conn| gallery::undo(conn, id, merge, &revision))
        .unwrap();
    assert_eq!(
        load()
            .media
            .iter()
            .map(|item| item.blob_hash.as_str())
            .collect::<Vec<_>>(),
        [0, 1, 3, 2].map(|index| original.media[index].blob_hash.as_str())
    );
}

#[tokio::test]
async fn batch_compression_preserves_the_gallery_on_encode_failure() {
    use nujijushi::{
        db::{media_merges as gallery, posts},
        jobs::worker::JobWorker,
    };
    let h = harness();
    let left = encode_image(
        image::RgbImage::from_pixel(30, 20, image::Rgb([80, 90, 100])),
        image::ImageFormat::Png,
    );
    let id = archive_test_images(
        &h.state,
        "local",
        "broken-gallery",
        &[(&left, "png"), (b"broken", "png")],
    );
    let original = h.state.db.with(|conn| posts::get(conn, id)).unwrap();
    let version = gallery::gallery_version(&original.media);
    let form = format!(
        "csrf={}&action=compress_all&gallery_version={version}&output=fit",
        h.ws.csrf
    );
    let response = h.send(h.post(&format!("/posts/{id}/media"), &form)).await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let job = Harness::json(&response)["job_ids"][0].as_i64().unwrap();
    assert_eq!(JobWorker::new(h.state.clone()).drain().await.unwrap(), 1);
    let status = h.page(&format!("/jobs/{job}/status")).await;
    assert_eq!(status["state"], "failed");
    assert!(status["message"].as_str().unwrap().contains("Image 2"));
    assert_eq!(
        h.state.db.with(|conn| posts::get(conn, id)).unwrap().media,
        original.media
    );
}

async fn mirrored_sent_post(h: &mut Harness, label: &str, age: chrono::Duration) -> i64 {
    let path = h._dir.path().join("restorable-mirror");
    Arc::make_mut(&mut h.state.cfg).storage.local =
        Some(nujijushi::config::LocalSinkConfig { path });
    h.ws = WebState::new(h.state.clone()).unwrap();
    let channel = h.add_channel().await;
    let post_id = h.post_only(label).await;
    let sent = chrono::Utc::now() - age;
    h.state
        .db
        .with(|conn| {
            conn.execute(
                "UPDATE posts SET imported_at = ?1 WHERE id = ?2",
                nujijushi::params![(sent - chrono::Duration::days(1)).to_rfc3339(), post_id],
            )?;
            let queue = nujijushi::db::queue::enqueue_new(conn, post_id, channel.id, 0)?.unwrap();
            nujijushi::db::queue::mark_sent(conn, queue, "11", sent)
        })
        .unwrap();
    assert_eq!(
        nujijushi::storage::enqueue(&h.state, &[post_id])
            .await
            .unwrap(),
        1
    );
    assert_eq!(nujijushi::storage::drain(&h.state, 10).await.unwrap(), 1);
    post_id
}

fn reclamation_form(preview: &serde_json::Value, csrf: &str) -> String {
    let confirmation = &preview["confirmation"];
    url::form_urlencoded::Serializer::new(String::new())
        .append_pair("csrf", csrf)
        .append_pair("cutoff", confirmation["cutoff"].as_str().unwrap())
        .append_pair(
            "limit",
            &confirmation["limit"].as_i64().unwrap().to_string(),
        )
        .append_pair("revision", confirmation["revision"].as_str().unwrap())
        .finish()
}

#[tokio::test]
async fn mirrored_media_reclamation_at_zero_days_is_a_confirmed_restorable_background_job() {
    let mut h = harness();
    let post_id = mirrored_sent_post(&mut h, "reclaim-me", chrono::Duration::minutes(1)).await;
    let unsent_id = h.post_only("mirrored-but-unsent").await;
    nujijushi::storage::enqueue(&h.state, &[unsent_id])
        .await
        .unwrap();
    assert_eq!(nujijushi::storage::drain(&h.state, 10).await.unwrap(), 1);
    let unsent = h
        .state
        .db
        .with(|conn| nujijushi::db::posts::get(conn, unsent_id))
        .unwrap();
    let unsent_path = h
        .state
        .blobs
        .path_for(&unsent.media[0].blob_hash, &unsent.media[0].ext);
    let original = h
        .state
        .db
        .with(|conn| nujijushi::db::posts::get(conn, post_id))
        .unwrap();
    let media = &original.media[0];
    let path = h.state.blobs.path_for(&media.blob_hash, &media.ext);
    let original_bytes = std::fs::read(&path).unwrap();
    let settings = h.page("/settings").await;
    assert_eq!(settings["system"]["storage_retention_days"], 0);
    assert_eq!(
        settings["system"]["storage_restorable_sinks"],
        serde_json::json!(["local"])
    );
    let automatic = nujijushi::storage::prune::run_pass(&h.state, 0, 500)
        .await
        .unwrap();
    assert!(
        !automatic.applied,
        "zero still disables the automatic sweep"
    );
    assert!(path.is_file());
    let one_day = h.page("/storage/prune?older_than_days=1").await;
    assert_eq!(
        one_day["report"]["posts"], 0,
        "the latest send was only a minute ago"
    );
    let preview = h.page("/storage/prune?older_than_days=0&limit=500").await;
    assert_eq!(
        preview["report"]["posts"], 1,
        "the mirrored unsent post is not eligible"
    );
    assert_eq!(preview["report"]["files"], 1);
    assert!(preview["report"]["bytes"].as_u64().unwrap() > 0);
    assert!(path.is_file(), "preview must never remove media");
    assert_eq!(
        h.send(h.post("/storage/prune", &reclamation_form(&preview, "wrong")))
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    let form = reclamation_form(&preview, &h.ws.csrf);
    assert_eq!(
        h.send(h.post("/storage/prune", &form)).await.status(),
        StatusCode::ACCEPTED
    );
    assert!(path.is_file(), "the request only creates a background job");
    let job = h
        .state
        .db
        .with(|conn| job_db::latest_kind(conn, "storage_prune"))
        .unwrap()
        .unwrap();
    assert_eq!(job.state, "pending");
    assert_eq!(
        h.send(h.post("/storage/prune", &form)).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        h.state
            .db
            .with(|conn| job_db::latest_kind(conn, "storage_prune"))
            .unwrap()
            .unwrap()
            .id,
        job.id
    );
    assert_eq!(
        nujijushi::jobs::worker::JobWorker::new(h.state.clone())
            .drain()
            .await
            .unwrap(),
        1
    );
    let job = h
        .state
        .db
        .with(|conn| job_db::get(conn, job.id))
        .unwrap()
        .unwrap();
    assert_eq!(job.state, "done", "{:?}", job.message);
    assert!(!path.is_file());
    assert!(
        unsent_path.is_file(),
        "mirrored but unsent media stays local"
    );
    let current = h
        .state
        .db
        .with(|conn| nujijushi::db::posts::get(conn, post_id))
        .unwrap();
    assert_eq!(
        current.media, original.media,
        "reclamation keeps the archive/undo metadata"
    );
    let finished = h.page("/settings").await;
    assert_eq!(finished["prune_job"]["state"], "done");
    assert!(
        finished["prune_job"]["payload"]
            .as_str()
            .unwrap()
            .contains("up to 500 post(s)"),
        "the jobs table shows a readable target, not the raw confirmation JSON"
    );
    let (_, restored) = nujijushi::storage::prune::restore(&h.state, post_id, None, None, 14)
        .await
        .unwrap();
    assert_eq!(restored.restored, 1);
    assert_eq!(std::fs::read(&path).unwrap(), original_bytes);
    assert_eq!(
        h.mock.send_count(),
        0,
        "reclamation never publishes to Telegram"
    );
}

#[tokio::test]
async fn mirrored_media_reclamation_rechecks_a_stale_confirmation() {
    let mut h = harness();
    let post_id = mirrored_sent_post(&mut h, "keep-me-local", chrono::Duration::days(3)).await;
    let preview = h.page("/storage/prune?older_than_days=1").await;
    let original = h
        .state
        .db
        .with(|conn| nujijushi::db::posts::get(conn, post_id))
        .unwrap();
    h.state
        .db
        .with(|conn| {
            nujijushi::db::prune::keep_local_until(
                conn,
                post_id,
                chrono::Utc::now() + chrono::Duration::days(14),
            )
        })
        .unwrap();
    let form = reclamation_form(&preview, &h.ws.csrf);
    assert_eq!(
        h.send(h.post("/storage/prune", &form)).await.status(),
        StatusCode::ACCEPTED
    );
    assert_eq!(
        nujijushi::jobs::worker::JobWorker::new(h.state.clone())
            .drain()
            .await
            .unwrap(),
        1
    );
    let job = h
        .state
        .db
        .with(|conn| job_db::latest_kind(conn, "storage_prune"))
        .unwrap()
        .unwrap();
    assert_eq!(job.state, "failed");
    assert!(
        job.message
            .as_deref()
            .unwrap()
            .to_lowercase()
            .contains("changed")
    );
    assert!(
        h.state
            .blobs
            .path_for(&original.media[0].blob_hash, &original.media[0].ext)
            .is_file()
    );
}

#[tokio::test]
async fn mirrored_media_reclamation_rejects_invalid_limits_and_missing_sinks() {
    let h = harness();
    assert_eq!(
        h.send(h.get("/storage/prune?limit=0")).await.status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        h.send(h.get("/storage/prune?limit=5001")).await.status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        h.send(h.get("/storage/prune?older_than_days=-1"))
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        h.send(h.get("/storage/prune?older_than_days=4294967295"))
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    let preview = h.page("/storage/prune?older_than_days=0").await;
    assert_eq!(preview["restorable_sinks"], serde_json::json!([]));
    assert_eq!(preview["report"]["files"], 0);
    let form = reclamation_form(&preview, &h.ws.csrf);
    assert_eq!(
        h.send(h.post("/storage/prune", &form)).await.status(),
        StatusCode::BAD_REQUEST
    );
    assert!(
        h.state
            .db
            .with(|conn| job_db::latest_kind(conn, "storage_prune"))
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn rejected_media_cleanup_keeps_rejection_and_only_reclaims_unreferenced_media() {
    use nujijushi::db::{media_merges, posts, queue, tags};
    use nujijushi::jobs::worker::JobWorker;
    use nujijushi::queue::lease;
    use nujijushi::source::PostFile;

    let h = harness();
    let panel = |red| {
        encode_image(
            image::RgbImage::from_pixel(8, 8, image::Rgb([red, 50, 30])),
            image::ImageFormat::Png,
        )
    };
    let (shared, unique, independent) = (panel(10), panel(20), panel(30));
    let approved = archive_test_images(&h.state, "local", "keep", &[(&shared, "png")]);
    let rejected = archive_test_images(
        &h.state,
        "local",
        "refuse",
        &[(&shared, "png"), (&unique, "png"), (&independent, "png")],
    );
    let orphan = h.state.blobs.ingest_bytes(&panel(40), "png").unwrap();
    let independent_path = h._dir.path().join("independent.png");
    std::fs::write(&independent_path, &independent).unwrap();
    let mut import = NormalizedPost::new("local", "independent");
    import.files.push(PostFile {
        path: independent_path,
        is_video: false,
        sensitive: false,
        meta: None,
    });
    let mut archive_only = h.state.clone();
    Arc::make_mut(&mut archive_only.cfg).create_saved_post = false;
    let imported = nujijushi::jobs::import_posts(&archive_only, vec![import], None, None)
        .await
        .unwrap();
    assert!(imported.post_ids.is_empty());

    let channel = h.add_channel().await;
    let (original, version, queue_id) = h
        .state
        .db
        .with(|conn| {
            posts::set_state(conn, approved, PostState::Approved)?;
            let queue_id = queue::enqueue_new(conn, rejected, channel.id, 0)?.unwrap();
            let original = posts::get(conn, rejected)?;
            let version = media_merges::edit_version(conn, rejected, &original.media)?;
            Ok((original, version, queue_id))
        })
        .unwrap();
    nujijushi::jobs::create_merge_media_job(
        &h.state,
        rejected,
        vec![original.media[0].id, original.media[1].id],
        version,
        None,
    )
    .await
    .unwrap()
    .unwrap();
    let worker = JobWorker::new(h.state.clone());
    assert_eq!(worker.drain().await.unwrap(), 1);
    let merged = h
        .state
        .db
        .with(|conn| {
            posts::set_state(conn, rejected, PostState::Rejected)?;
            tags::add_manual(conn, rejected, &["keep_verdict".to_owned()])?;
            posts::get(conn, rejected)
        })
        .unwrap();
    let detail = format!("/posts/{rejected}");
    let source = h.page(&detail).await["source_post_ids"][0]
        .as_i64()
        .unwrap();
    let endpoint = "/storage/rejected-media";
    let preview = h.page(endpoint).await;
    assert_eq!(preview["posts"], 1);
    let valid = format!(
        "csrf={}&revision={}",
        h.ws.csrf,
        preview["revision"].as_str().unwrap()
    );
    assert_eq!(
        h.send(h.post(endpoint, "csrf=bad&revision=bad"))
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        h.send(h.post(endpoint, &format!("csrf={}&revision=invalid", h.ws.csrf)))
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );

    // A changed verdict must invalidate the preview, no matter when the job runs.
    let stale = h.send(h.post(endpoint, &valid)).await;
    assert_eq!(stale.status(), StatusCode::ACCEPTED);
    let job_id = Harness::json(&stale)["job_ids"][0].as_i64().unwrap();
    h.state
        .db
        .with(|conn| posts::set_state(conn, rejected, PostState::Approved))
        .unwrap();
    assert_eq!(worker.drain().await.unwrap(), 1);
    let failed = h.page(&format!("/jobs/{job_id}/status")).await;
    assert_eq!(failed["state"], "failed");
    assert!(
        failed["message"]
            .as_str()
            .unwrap()
            .contains("Preview it again")
    );
    assert_eq!(h.page(&detail).await["media"].as_array().unwrap().len(), 2);

    h.state
        .db
        .with(|conn| posts::set_state(conn, rejected, PostState::Rejected))
        .unwrap();
    let preview = h.page(endpoint).await;
    let valid = format!(
        "csrf={}&revision={}",
        h.ws.csrf,
        preview["revision"].as_str().unwrap()
    );
    assert!(
        lease::acquire(&h.state, queue_id, channel.tg_id.clone())
            .await
            .unwrap()
            .is_some()
    );
    let blocked = h.send(h.post(endpoint, &valid)).await;
    let job_id = Harness::json(&blocked)["job_ids"][0].as_i64().unwrap();
    assert_eq!(worker.drain().await.unwrap(), 1);
    let failed = h.page(&format!("/jobs/{job_id}/status")).await;
    assert_eq!(failed["state"], "failed");
    assert!(failed["message"].as_str().unwrap().contains("current send"));
    assert_eq!(h.page(&detail).await["media"].as_array().unwrap().len(), 2);
    lease::release(&h.state, queue_id).await.unwrap();

    let accepted = h.send(h.post(endpoint, &valid)).await;
    assert_eq!(accepted.status(), StatusCode::ACCEPTED);
    let job_id = Harness::json(&accepted)["job_ids"][0].as_i64().unwrap();
    assert_eq!(
        h.page("/settings").await["rejected_media_job"]["id"],
        job_id
    );
    assert_eq!(worker.drain().await.unwrap(), 1);
    assert_eq!(h.job_state(job_id).await, "done");
    let post = h.page(&detail).await;
    assert_eq!(post["post"]["state"], "rejected");
    assert_eq!(post["post"]["manual_tags"], "keep_verdict");
    assert_eq!(post["media"], serde_json::json!([]));
    assert_eq!(post["source_post_ids"][0], source);
    assert_eq!(
        h.page(&format!("/sources/{source}")).await["saved_post_ids"][0],
        rejected
    );
    assert_eq!(h.page(endpoint).await["posts"], 0);
    assert_eq!(
        h.state
            .db
            .with(|conn| queue::get(conn, queue_id))
            .unwrap()
            .state,
        QueueState::Skipped
    );

    let exists = |ordinal: usize| {
        let item = &original.media[ordinal];
        h.state.blobs.path_for(&item.blob_hash, &item.ext).is_file()
    };
    assert!(exists(0), "another saved post still uses this file");
    assert!(!exists(1), "unused source behind the merge is removed");
    assert!(exists(2), "an independent source still uses this file");
    assert!(
        !h.state
            .blobs
            .path_for(&merged.media[0].blob_hash, &merged.media[0].ext)
            .exists()
    );
    assert!(
        h.state.blobs.path_for(&orphan.hash, "png").exists(),
        "cleanup is scoped to rejected files"
    );
}

#[tokio::test]
async fn sent_cleanup_keeps_batch_edits_hides_and_saved_tags_and_rechecks_the_preview() {
    use nujijushi::db::{media_merges as gallery, posts, queue, tags};
    use nujijushi::jobs::worker::JobWorker;
    let h = harness();
    let panel = |color| {
        encode_image(
            image::RgbImage::from_pixel(24, 16, image::Rgb(color)),
            image::ImageFormat::Png,
        )
    };
    let shared = panel([70, 0, 0]);
    let right = panel([0, 70, 0]);
    let hidden = panel([0, 0, 70]);
    let input = [
        (shared.as_slice(), "png"),
        (&right, "png"),
        (&hidden, "png"),
        (b"video", "mp4"),
    ];
    let id = archive_test_images(&h.state, "local", "sent", &input);
    archive_test_images(&h.state, "local", "shared", &[(&shared, "png")]);
    let original = h.state.db.with(|conn| posts::get(conn, id)).unwrap();
    let version = |conn: &nujijushi::db::sql::Connection<'_>| gallery::current_revision(conn, id);
    let old_version = h.state.db.with(|conn| version(conn)).unwrap();
    let merge = nujijushi::jobs::create_merge_media_job(
        &h.state,
        id,
        original.media[..2].iter().map(|item| item.id).collect(),
        old_version,
        None,
    )
    .await
    .unwrap();
    assert!(merge.is_some());
    let worker = JobWorker::new(h.state.clone());
    worker.drain().await.unwrap();
    h.state
        .db
        .with(|conn| {
            let hidden_id = posts::get(conn, id)?.media[1].id;
            gallery::set_hidden(conn, id, hidden_id, &version(conn)?, true)
        })
        .unwrap();
    let gallery_version = h.state.db.with(|conn| version(conn)).unwrap();
    let action = format!("/posts/{id}/media");
    let form = format!(
        "csrf={}&action=compress_all&gallery_version={gallery_version}&output=quality&quality=78",
        h.ws.csrf
    );
    assert_eq!(
        h.send(h.post(&action, &form)).await.status(),
        StatusCode::ACCEPTED
    );
    worker.drain().await.unwrap();
    let edited = h.state.db.with(|conn| posts::get(conn, id)).unwrap();
    let outgoing = h
        .state
        .db
        .with(|conn| gallery::outgoing_post(conn, id))
        .unwrap()
        .media;
    assert_eq!(
        edited
            .media
            .iter()
            .map(|item| item.ext.as_str())
            .collect::<Vec<_>>(),
        ["jpg", "jpg", "mp4"]
    );
    assert_eq!(
        outgoing.iter().map(|item| item.ordinal).collect::<Vec<_>>(),
        [0, 2]
    );
    let gallery_version = h.state.db.with(|conn| version(conn)).unwrap();
    h.state
        .db
        .with(|conn| gallery::undo_compression(conn, id, edited.media[1].id, &gallery_version))
        .unwrap();
    let gallery_version = h.state.db.with(|conn| version(conn)).unwrap();
    let form = format!(
        "csrf={}&action=compress_all&gallery_version={gallery_version}",
        h.ws.csrf
    );
    assert_eq!(
        h.send(h.post(&action, &form)).await.status(),
        StatusCode::ACCEPTED
    );
    worker.drain().await.unwrap();
    let edited = h.state.db.with(|conn| posts::get(conn, id)).unwrap();
    let outgoing = h
        .state
        .db
        .with(|conn| gallery::outgoing_post(conn, id))
        .unwrap()
        .media;

    let channel = h.add_channel().await;
    let sent = chrono::Utc::now() - chrono::Duration::days(31);
    let queue_id = h.state.db.with(|conn| {
        conn.execute("UPDATE posts SET imported_at = ?1 WHERE id = ?2", [(sent - chrono::Duration::days(1)).to_rfc3339(), id.to_string()])?;
        let queue_id = queue::enqueue_new(conn, id, channel.id, 0)?.unwrap();
        queue::mark_sent(conn, queue_id, "123", sent)?;
        tags::add_manual(conn, id, &["saved_tag".into()])?;
        let (job_id, _) = nujijushi::db::tag_suggestions::enqueue(conn, id, "suggest_tags")?;
        job_db::set_state(conn, job_id, "done", None)?;
        conn.execute("INSERT INTO post_tag_suggestions (job_id, kind, tag, evidence) VALUES (?1, 'character', 'unsaved', 'test')", [job_id])?;
        Ok(queue_id)
    }).unwrap();

    let path = "/storage/cleanup";
    assert_eq!(
        h.page("/storage/cleanup?older_than_days=32").await["posts"],
        0
    );
    let preview = h.page(path).await;
    assert_eq!(preview["posts"], 1);
    assert_eq!(preview["suggestions"], 1);
    assert!(preview["estimated_bytes"].as_u64().unwrap() > 0);
    let form = |preview: &serde_json::Value, csrf: &str| {
        url::form_urlencoded::Serializer::new(String::new())
            .append_pair("csrf", csrf)
            .append_pair(
                "cutoff",
                preview["confirmation"]["cutoff"].as_str().unwrap(),
            )
            .append_pair(
                "revision",
                preview["confirmation"]["revision"].as_str().unwrap(),
            )
            .finish()
    };
    assert_eq!(
        h.send(h.post(path, &form(&preview, "invalid")))
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );

    h.state
        .db
        .with(|conn| {
            conn.execute(
                "UPDATE queue SET state = 'unknown' WHERE id = ?1",
                [queue_id],
            )?;
            Ok(())
        })
        .unwrap();
    let response = h.send(h.post(path, &form(&preview, &h.ws.csrf))).await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let stale = Harness::json(&response)["job_ids"][0].as_i64().unwrap();
    worker.drain().await.unwrap();
    let status = h.page(&format!("/jobs/{stale}/status")).await;
    assert_eq!(status["state"], "failed");
    assert!(
        status["message"]
            .as_str()
            .unwrap()
            .contains("Preview cleanup again")
    );
    assert_eq!(h.page(path).await["posts"], 0);
    h.state
        .db
        .with(|conn| queue::mark_sent(conn, queue_id, "123", sent))
        .unwrap();

    let preview = h.page(path).await;
    let response = h.send(h.post(path, &form(&preview, &h.ws.csrf))).await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let job = Harness::json(&response)["job_ids"][0].as_i64().unwrap();
    worker.drain().await.unwrap();
    assert_eq!(h.job_state(job).await, "done");
    h.state
        .db
        .with(|conn| {
            assert_eq!(posts::get(conn, id)?.media, edited.media);
            assert_eq!(gallery::outgoing_post(conn, id)?.media, outgoing);
            assert_eq!(posts::get(conn, id)?.tags, ["saved_tag"]);
            assert_eq!(queue::get(conn, queue_id)?.state, QueueState::Sent);
            assert!(gallery::undo_ids(conn, id)?.is_empty());
            assert!(gallery::compressed_positions(conn, id)?.is_empty());
            assert!(nujijushi::db::tag_suggestions::latest_job(conn, id)?.is_none());
            Ok(())
        })
        .unwrap();
    assert!(
        h.state
            .blobs
            .path_for(&original.media[0].blob_hash, "png")
            .is_file()
    );
    assert!(
        !h.state
            .blobs
            .path_for(&original.media[1].blob_hash, "png")
            .exists()
    );
    assert_eq!(h.page(path).await["posts"], 0);
    assert_eq!(archive_test_images(&h.state, "local", "sent", &input), id);
    let restored = h.state.db.with(|conn| posts::get(conn, id)).unwrap();
    assert_eq!(
        restored
            .media
            .iter()
            .map(|item| &item.blob_hash)
            .collect::<Vec<_>>(),
        original
            .media
            .iter()
            .map(|item| &item.blob_hash)
            .collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn duplicate_review_finds_exact_same_source_copies_before_indexing() {
    use nujijushi::db::{duplicates, posts};

    let h = harness();
    let png = encode_image(artwork(), image::ImageFormat::Png);
    let mut gif = Vec::new();
    image::codecs::gif::GifEncoder::new(&mut gif)
        .encode_frames([
            image::Frame::new(image::RgbaImage::new(10, 10)),
            image::Frame::new(image::RgbaImage::from_pixel(
                10,
                10,
                image::Rgba([0, 0, 0, 255]),
            )),
        ])
        .unwrap();
    let left = archive_test_images(
        &h.state,
        "local",
        "duplicate-one",
        &[(&png, "png"), (&png, "png"), (&gif, "gif")],
    );
    let right = archive_test_images(
        &h.state,
        "local",
        "duplicate-two",
        &[(&png, "png"), (&gif, "gif")],
    );

    let page = h.page("/duplicates").await;
    assert_eq!(page["pending"], 3);
    assert_eq!(page["failed"], 0);
    assert_eq!(page["pairs"].as_array().unwrap().len(), 1);
    assert_eq!(page["pairs"][0]["left"]["id"], left);
    assert_eq!(page["pairs"][0]["right"]["id"], right);
    let evidence = page["pairs"][0]["matches"].as_array().unwrap();
    assert_eq!(evidence.len(), 3);
    assert!(evidence.iter().all(|item| item["exact"] == true));
    assert_eq!(evidence[2]["left"]["position"], 3);
    assert_eq!(evidence[2]["right"]["position"], 2);
    let detail = h.page(&format!("/posts/{left}")).await;
    assert_eq!(detail["duplicates"].as_array().unwrap().len(), 1);
    assert_eq!(detail["duplicates"][0]["id"], right);
    assert_eq!(detail["duplicates"][0]["exact"], true);
    assert_eq!(detail["duplicates"][0]["matches"], 3);
    h.state
        .db
        .with(|conn| {
            posts::set_state(conn, right, PostState::Rejected)?;
            assert!(
                duplicates::pairs(conn, 0)?.is_empty(),
                "rejecting either post resolves the pair in the inbox"
            );
            Ok(())
        })
        .unwrap();
    let rejected = h.page(&format!("/posts/{left}")).await;
    assert_eq!(
        rejected["duplicates"][0]["state"], "rejected",
        "the post page keeps showing the matching rejected post"
    );
    h.state
        .db
        .with(|conn| {
            posts::set_state(conn, right, PostState::New)?;
            assert!(duplicates::evidence(conn, left, left)?.is_empty());
            assert!(duplicates::dismiss(conn, left, right)?);
            assert!(duplicates::pairs(conn, 0)?.is_empty());
            Ok(())
        })
        .unwrap();
    let dismissed = h.page(&format!("/posts/{left}")).await;
    assert!(
        dismissed["duplicates"].as_array().unwrap().is_empty(),
        "a dismissed inbox pair is also hidden on the post page"
    );
}

#[tokio::test]
async fn duplicate_index_retries_missing_blobs_and_reports_progress_across_restarts() {
    use nujijushi::db::{duplicates, posts};

    let h = harness();
    let original = textured_artwork();
    let bytes = encode_image(original.clone(), image::ImageFormat::Png);
    let resized =
        image::imageops::resize(&original, 270, 216, image::imageops::FilterType::Triangle);
    let jpeg = encode_image(resized, image::ImageFormat::Jpeg);
    let left = archive_test_images(&h.state, "pixiv", "unreadable", &[(&bytes, "png")]);
    let exact = archive_test_images(&h.state, "pixiv", "unreadable-copy", &[(&bytes, "png")]);
    let near = archive_test_images(&h.state, "twitter", "similar", &[(&jpeg, "jpg")]);
    let hash = h
        .state
        .db
        .with(|conn| Ok(posts::get(conn, left)?.media[0].blob_hash.clone()))
        .unwrap();
    let blob = h.state.blobs.path_for(&hash, "png");
    let backup = h._dir.path().join("missing.png");
    std::fs::rename(&blob, &backup).unwrap();

    nujijushi::duplicates::index_batch(&h.state).await.unwrap();
    let failed = h.page("/duplicates").await;
    assert_eq!(failed["pending"], 0);
    assert_eq!(failed["failed"], 2);
    assert_eq!(failed["pairs"].as_array().unwrap().len(), 1);
    assert_eq!(failed["pairs"][0]["right"]["id"], exact);
    let reopened = AppState::open((*h.state.cfg).clone(), None).unwrap();
    let attempts = || {
        reopened
            .db
            .with(|conn| {
                conn.query_row(
                    "SELECT attempts FROM duplicate_fingerprint_failures",
                    [],
                    |row| row.get::<_, i64>(0),
                )
            })
            .unwrap()
    };
    assert_eq!(attempts(), 1);
    nujijushi::duplicates::index_batch(&reopened).await.unwrap();
    assert_eq!(attempts(), 1);
    reopened
        .db
        .with(|conn| {
            conn.execute(
                "UPDATE duplicate_fingerprint_failures SET retry_at = unixepoch()",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    nujijushi::duplicates::index_batch(&reopened).await.unwrap();
    assert_eq!(attempts(), 2);

    let retry_path = "/duplicates/retry";
    let wrong = h.send(h.post(retry_path, "csrf=bad")).await;
    assert_eq!(wrong.status(), StatusCode::BAD_REQUEST);
    let retry = format!("csrf={}", h.ws.csrf);
    assert_eq!(
        h.send(h.post(retry_path, &retry)).await.status(),
        StatusCode::OK
    );
    assert_eq!(h.page("/duplicates").await["pending"], 2);
    std::fs::rename(&backup, &blob).unwrap();
    nujijushi::duplicates::index_batch(&reopened).await.unwrap();
    let recovered = h.page("/duplicates").await;
    assert_eq!(recovered["pending"], 0);
    assert_eq!(recovered["failed"], 0);
    reopened
        .db
        .with(|conn| {
            for (first, second) in [(left, exact), (left, near), (exact, near)] {
                let evidence = duplicates::evidence(conn, first, second)?;
                assert_eq!(evidence.len(), 1);
                assert_eq!(evidence[0].exact, second == exact);
            }
            Ok(())
        })
        .unwrap();
}

#[tokio::test]
async fn duplicate_index_works_through_older_images_first() {
    use nujijushi::db::{duplicates, posts};

    let h = harness();
    let bytes = encode_image(artwork(), image::ImageFormat::Png);
    let oldest = archive_test_images(&h.state, "local", "oldest", &[(&bytes, "png")]);
    let repeated = [(&bytes[..], "png"); 16];
    let newest = archive_test_images(&h.state, "local", "newest", &repeated);
    nujijushi::duplicates::index_batch(&h.state).await.unwrap();
    h.state
        .db
        .with(|conn| {
            let waiting = duplicates::pending(conn, 20)?;
            let newest = posts::get(conn, newest)?;
            assert_eq!(waiting.len(), 1);
            assert_ne!(waiting[0].post_id, oldest);
            assert_eq!(waiting[0].id, newest.media[15].id);
            Ok(())
        })
        .unwrap();
}

#[tokio::test]
async fn duplicate_inbox_indexes_and_dismisses_cross_source_media_pairs() {
    use nujijushi::db::{duplicates, posts, queue};
    let h = harness();
    let channel = h.add_channel().await;
    let pattern = textured_artwork();
    let original = encode_image(pattern.clone(), image::ImageFormat::Png);
    let resized =
        image::imageops::resize(&pattern, 270, 216, image::imageops::FilterType::Triangle);
    let recompressed = encode_image(resized, image::ImageFormat::Jpeg);
    let unrelated = encode_image(
        image::imageops::flip_horizontal(&pattern),
        image::ImageFormat::Png,
    );
    let blank = encode_image(
        image::RgbImage::from_pixel(30, 200, image::Rgb([50, 90, 120])),
        image::ImageFormat::Png,
    );
    let mut animated = Vec::new();
    image::codecs::gif::GifEncoder::new(&mut animated)
        .encode_frames([
            image::Frame::new(image::DynamicImage::ImageRgb8(pattern).to_rgba8()),
            image::Frame::new(image::RgbaImage::new(180, 144)),
        ])
        .unwrap();

    let left = archive_test_images(
        &h.state,
        "pixiv",
        "100",
        &[(&blank, "png"), (&original, "png")],
    );
    let right = archive_test_images(&h.state, "twitter", "102", &[(&recompressed, "jpg")]);
    let exact = archive_test_images(&h.state, "danbooru", "103", &[(&original, "png")]);
    archive_test_images(&h.state, "local", "104", &[(&unrelated, "png")]);
    archive_test_images(&h.state, "twitter", "105", &[(&animated, "gif")]);

    h.state
        .db
        .with(|conn| {
            posts::set_state(conn, left, PostState::Approved)?;
            queue::enqueue(conn, left, channel.id, 0)?;
            Ok(())
        })
        .unwrap();
    assert_eq!(h.page("/duplicates").await["indexing"], true);
    nujijushi::duplicates::index_batch(&h.state).await.unwrap();
    let pairs = h.state.db.with(|conn| duplicates::pairs(conn, 0)).unwrap();
    assert_eq!(pairs.first(), Some(&(left, exact)));
    assert!(pairs.contains(&(left, right)));
    assert_eq!(pairs.len(), 3, "{pairs:?}");
    let page = h.page("/duplicates").await;
    let pair = page["pairs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|pair| pair["left"]["source"] == "twitter" || pair["right"]["source"] == "twitter")
        .unwrap();
    let matches = page["pairs"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|pair| pair["matches"].as_array().unwrap())
        .collect::<Vec<_>>();
    assert!(matches.iter().any(|item| item["exact"] == true));
    assert!(matches.iter().any(|item| item["exact"] == false));
    let twitter = [&pair["left"], &pair["right"]]
        .into_iter()
        .find(|post| post["source"] == "twitter")
        .unwrap();
    assert_eq!(twitter["url"], "https://example.test/twitter/102");

    let reject = format!("csrf=bad&left={left}&right={right}");
    assert_eq!(
        h.send(h.post("/duplicates/dismiss", &reject))
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    let confirm = format!("csrf={}&left={right}&right={left}", h.ws.csrf);
    assert_eq!(
        h.send(h.post("/duplicates/dismiss", &confirm))
            .await
            .status(),
        StatusCode::OK
    );
    let reopened = AppState::open((*h.state.cfg).clone(), h.state.transport.clone()).unwrap();
    let updated = archive_test_images(
        &reopened,
        "twitter",
        "102",
        &[(&unrelated, "png"), (&recompressed, "jpg")],
    );
    assert_eq!(updated, right);
    nujijushi::duplicates::index_batch(&reopened).await.unwrap();
    reopened
        .db
        .with(|conn| {
            assert!(!duplicates::pairs(conn, 0)?.contains(&(left, right)));
            assert_eq!(posts::get(conn, left)?.state, PostState::Approved);
            assert_eq!(queue::for_post(conn, left)?[0].2, QueueState::Queued);
            assert_eq!(
                duplicates::evidence(conn, right, exact)?[0].left_position,
                2
            );
            Ok(())
        })
        .unwrap();
}

#[tokio::test]
async fn duplicate_reindex_resets_visual_index_and_keeps_exact_pairs_and_dismissals() {
    use nujijushi::db::duplicates;

    let h = harness();
    let pattern = textured_artwork();
    let original = encode_image(pattern.clone(), image::ImageFormat::Png);
    let resized =
        image::imageops::resize(&pattern, 270, 216, image::imageops::FilterType::Triangle);
    let recompressed = encode_image(resized, image::ImageFormat::Jpeg);
    let left = archive_test_images(&h.state, "pixiv", "reindex-1", &[(&original, "png")]);
    let near = archive_test_images(&h.state, "twitter", "reindex-2", &[(&recompressed, "jpg")]);
    let exact = archive_test_images(&h.state, "danbooru", "reindex-3", &[(&original, "png")]);
    nujijushi::duplicates::index_batch(&h.state).await.unwrap();
    h.state
        .db
        .with(|conn| {
            assert!(duplicates::pairs(conn, 0)?.contains(&(left, near)));
            assert!(duplicates::dismiss(conn, left, near)?);
            Ok(())
        })
        .unwrap();

    let bad = h.send(h.post("/duplicates/reindex", "csrf=bad")).await;
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);
    assert!(
        h.state
            .db
            .with(|conn| Ok(duplicates::pairs(conn, 0)?.contains(&(left, exact))))
            .unwrap()
    );

    let response = h
        .send(h.post("/duplicates/reindex", &format!("csrf={}", h.ws.csrf)))
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        Harness::message(&response),
        "Visual checks queued for reindexing"
    );
    h.state
        .db
        .with(|conn| {
            assert_eq!(duplicates::pending(conn, 10)?.len(), 3);
            let pairs = duplicates::pairs(conn, 0)?;
            assert!(
                pairs.contains(&(left, exact)),
                "exact pairs stay visible while visual matches are rebuilt"
            );
            assert!(!pairs.contains(&(left, near)));
            Ok(())
        })
        .unwrap();

    nujijushi::duplicates::index_batch(&h.state).await.unwrap();
    h.state
        .db
        .with(|conn| {
            let pairs = duplicates::pairs(conn, 0)?;
            assert_eq!(pairs.len(), 2, "{pairs:?}");
            assert!(pairs.contains(&(left, exact)));
            assert!(pairs.contains(&(near, exact)));
            assert!(
                !pairs.contains(&(left, near)),
                "the dismissal still hides the rebuilt near pair"
            );
            let evidence = duplicates::evidence(conn, left, exact)?;
            assert!(evidence.iter().all(|item| item.exact));
            Ok(())
        })
        .unwrap();
}

#[tokio::test]
async fn recurring_media_rules_hide_an_artists_image_and_suppress_its_pair() {
    use nujijushi::db::posts;

    let h = harness();
    let bytes = encode_image(artwork(), image::ImageFormat::Png);
    let shared: [(&[u8], &str); 1] = [(&bytes, "png")];
    let left = archive_authored_images(
        &h.state,
        "pixiv",
        "recurring-1",
        "Recurring Artist",
        &shared,
    );
    let right = archive_authored_images(
        &h.state,
        "pixiv",
        "recurring-2",
        "Recurring Artist",
        &shared,
    );
    let other =
        archive_authored_images(&h.state, "danbooru", "recurring-3", "Other Artist", &shared);
    let stranger = archive_authored_images(
        &h.state,
        "local",
        "recurring-4",
        "Stranger",
        &[(
            &encode_image(
                image::RgbImage::from_pixel(40, 40, image::Rgb([9, 40, 90])),
                image::ImageFormat::Png,
            ),
            "png",
        )],
    );
    let hash = h
        .state
        .db
        .with(|conn| Ok(posts::get(conn, left)?.media[0].blob_hash.clone()))
        .unwrap();
    let stranger_hash = h
        .state
        .db
        .with(|conn| Ok(posts::get(conn, stranger)?.media[0].blob_hash.clone()))
        .unwrap();
    let author_id = h
        .state
        .db
        .with(|conn| Ok(posts::get(conn, left)?.author.unwrap().id))
        .unwrap();
    let anonymous = archive_test_images(&h.state, "local", "recurring-5", &shared);
    let has_pair = |page: &serde_json::Value, a: i64, b: i64| {
        page["pairs"].as_array().unwrap().iter().any(|pair| {
            (pair["left"]["id"] == a && pair["right"]["id"] == b)
                || (pair["left"]["id"] == b && pair["right"]["id"] == a)
        })
    };

    let page = h.page("/duplicates").await;
    assert!(has_pair(&page, left, right));
    assert!(has_pair(&page, left, other));
    assert!(page["recurring"].as_array().unwrap().is_empty());

    let endpoint = "/recurring";
    let reject = format!("csrf=bad&post_id={left}&blob_hash={hash}");
    assert_eq!(
        h.send(h.post(endpoint, &reject)).await.status(),
        StatusCode::BAD_REQUEST
    );
    let short = format!("csrf={}&post_id={left}&blob_hash=abc", h.ws.csrf);
    assert_eq!(
        h.send(h.post(endpoint, &short)).await.status(),
        StatusCode::BAD_REQUEST
    );
    let unknown = format!("csrf={}&post_id=999999&blob_hash={hash}", h.ws.csrf);
    assert_eq!(
        h.send(h.post(endpoint, &unknown)).await.status(),
        StatusCode::NOT_FOUND
    );
    let foreign = format!(
        "csrf={}&post_id={left}&blob_hash={stranger_hash}",
        h.ws.csrf
    );
    assert_eq!(
        h.send(h.post(endpoint, &foreign)).await.status(),
        StatusCode::BAD_REQUEST
    );
    let no_author = format!("csrf={}&post_id={anonymous}&blob_hash={hash}", h.ws.csrf);
    assert_eq!(
        h.send(h.post(endpoint, &no_author)).await.status(),
        StatusCode::BAD_REQUEST
    );

    let create = format!("csrf={}&post_id={left}&blob_hash={hash}", h.ws.csrf);
    let response = h.send(h.post(endpoint, &create)).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(Harness::message(&response).contains("Recurring Artist"));
    assert_eq!(h.page(&format!("/posts/{left}")).await["outgoing_count"], 0);
    assert_eq!(
        h.page(&format!("/posts/{right}")).await["outgoing_count"],
        0
    );
    assert_eq!(
        h.page(&format!("/posts/{other}")).await["outgoing_count"],
        1
    );

    let page = h.page("/duplicates").await;
    assert!(
        !has_pair(&page, left, right),
        "a same-author exact pair is suppressed by the rule"
    );
    assert!(has_pair(&page, left, other));
    assert!(has_pair(&page, right, other));
    let rules = page["recurring"].as_array().unwrap();
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0]["blob_hash"], hash);
    assert_eq!(rules[0]["author_id"], author_id);
    assert_eq!(rules[0]["author_name"], "Recurring Artist");
    assert_eq!(rules[0]["thumb"], true);
    assert_eq!(h.page(endpoint).await["rules"].as_array().unwrap().len(), 1);

    // Adding the same rule is idempotent and reports the existing rule.
    let repeated = h.send(h.post(endpoint, &create)).await;
    assert_eq!(repeated.status(), StatusCode::OK);
    assert_eq!(h.page(endpoint).await["rules"].as_array().unwrap().len(), 1);

    let wrong = format!("csrf=bad&blob_hash={hash}&author_id={author_id}");
    assert_eq!(
        h.send(h.delete(endpoint, &wrong)).await.status(),
        StatusCode::BAD_REQUEST
    );
    let remove = format!("csrf={}&blob_hash={hash}&author_id={author_id}", h.ws.csrf);
    let response = h.send(h.delete(endpoint, &remove)).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        h.page(endpoint).await["rules"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    // Removal stops future hiding; what the rule already hid stays hidden.
    assert_eq!(h.page(&format!("/posts/{left}")).await["outgoing_count"], 0);
    let again = h.send(h.delete(endpoint, &remove)).await;
    assert_eq!(again.status(), StatusCode::OK);
}

#[cfg(unix)]
#[tokio::test]
async fn automatic_watched_scan_does_not_delay_a_later_publish_job() {
    use std::os::unix::fs::PermissionsExt;
    let mut h = harness();
    let base = h._dir.path();
    let script = base.join("blocked-gallery-dl");
    std::fs::write(
        &script,
        r#"#!/bin/sh
dir=$(dirname "$0")
: > "$dir/watch-started"
while [ ! -f "$dir/watch-release" ]; do sleep 0.05; done
printf '[]\n'
"#,
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    Arc::make_mut(&mut h.state.cfg).gallery_dl = script.to_str().unwrap().into();
    h.state
        .db
        .with(|conn| {
            nujijushi::db::watches::create(
                conn,
                "Artist",
                "https://www.pixiv.net/users/10/artworks",
                10,
            )
        })
        .unwrap();
    let channel = h.add_channel().await;
    let (_, queue_id) = h.queue_a_post("95", &channel).await;
    let worker = nujijushi::jobs::worker::JobWorker::new(h.state.clone());
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(async move {
        worker
            .run(async {
                let _ = stop_rx.await;
            })
            .await
            .unwrap();
    });
    tokio::time::timeout(std::time::Duration::from_secs(8), async {
        while !base.join("watch-started").exists() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let id = nujijushi::jobs::create_publish_item_job(&h.state, queue_id)
            .await
            .unwrap()
            .unwrap();
        while h.job_state(id).await != "done" {
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
    let page = h.page("/watches").await;
    let watch = &page["watches"][0];
    assert_eq!(watch["job"]["state"], "running");
    assert!(watch["last_run_at"].as_str().is_some());
    let job_id = watch["job"]["id"].as_i64().unwrap();
    assert_eq!(h.mock.send_count(), 1);
    std::fs::write(base.join("watch-release"), "").unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(4), async {
        while h.job_state(job_id).await != "done" {
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
    stop_tx.send(()).unwrap();
    task.await.unwrap();
}

fn tagger_harness(port: u16) -> Harness {
    let mut h = harness();
    let cfg = Arc::make_mut(&mut h.state.cfg);
    cfg.tag_suggestions.enabled = true;
    cfg.tag_suggestions.tagger_port = std::num::NonZeroU16::new(port).unwrap();
    h.ws = WebState::new(h.state.clone()).unwrap();
    h
}

fn rating_harness(port: u16) -> Harness {
    let mut h = harness();
    let cfg = Arc::make_mut(&mut h.state.cfg);
    cfg.rating_suggestions.enabled = true;
    cfg.rating_suggestions.port = std::num::NonZeroU16::new(port).unwrap();
    h.ws = WebState::new(h.state.clone()).unwrap();
    h
}

async fn rating_post(h: &Harness, id: i64) -> nujijushi::model::Post {
    h.state
        .db
        .call(move |conn| nujijushi::db::posts::get(conn, id))
        .await
        .unwrap()
}

#[tokio::test]
async fn post_detail_renders_with_tag_suggestions_enabled_before_the_first_job() {
    let mut h = harness();
    Arc::make_mut(&mut h.state.cfg).tag_suggestions.enabled = true;
    h.ws = WebState::new(h.state.clone()).unwrap();
    let post_id = h.post_only("suggestions-not-started").await;
    for query in ["", "?section=suggestions"] {
        let response = h
            .send(h.get(&format!("/api/v1/posts/{post_id}{query}")))
            .await;
        let status = response.status();
        let body = body_text(response).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let view: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(view["can_suggest_tags"], true);
        assert!(view["tag_review"].is_null());
    }
}

fn foidfinder_reply(
    strong: &[(&str, f32)],
    guesses: &[(&str, f32)],
    series: &[(&str, f32)],
) -> axum::Json<serde_json::Value> {
    let entries = |hits: &[(&str, f32)]| {
        hits.iter()
            .map(|(tag, score)| serde_json::json!({"tag": tag, "score": score}))
            .collect::<Vec<_>>()
    };
    axum::Json(serde_json::json!({
        "tags": { "character": entries(strong), "copyright": entries(series) },
        "candidates": { "character": entries(guesses) }
    }))
}

async fn add_tagger_post(h: &Harness, source_id: &str) -> i64 {
    let mut post = NormalizedPost::new("local", source_id);
    post.tags = vec!["hidden_source".into(), "original".into()];
    post.raw_json = Some(r#"{"tag_string_copyright":"source_series"}"#.into());
    let media = [
        (b"still-one".as_slice(), false),
        (b"video".as_slice(), true),
        (b"still-two".as_slice(), false),
        (b"animated".as_slice(), false),
    ]
    .iter()
    .enumerate()
    .map(|(index, &(bytes, is_video))| {
        let hash = format!("{source_id}{index}deadbeef");
        let ext = if is_video { "mp4" } else { "png" };
        let path = h.state.blobs.path_for(&hash, ext);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
        NewMedia {
            blob_hash: hash,
            ext: ext.into(),
            mime: None,
            width: None,
            height: None,
            bytes: bytes.len() as i64,
            is_video,
            poster_hash: None,
            sensitive: false,
            meta_json: None,
        }
    })
    .collect::<Vec<_>>();
    h.state
        .db
        .call(move |conn| Ok(nujijushi::db::posts::upsert(conn, &post, &media)?.0))
        .await
        .unwrap()
}

#[tokio::test]
async fn tag_suggestions_review_is_explicit_and_preserves_existing_tags_and_removals() {
    use axum::{
        Router,
        body::{Bytes, to_bytes},
        response::IntoResponse,
        routing::post,
    };
    use nujijushi::db::{posts, tag_suggestions, tags};
    use nujijushi::jobs::worker::JobWorker;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    let companion = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut h = tagger_harness(companion.local_addr().unwrap().port());
    Arc::make_mut(&mut h.state.cfg).proxy_url =
        Some(format!("http://{}", proxy.local_addr().unwrap()));
    h.ws = WebState::new(h.state.clone()).unwrap();
    let requests = Arc::new(AtomicUsize::new(0));
    let handler = {
        let requests = requests.clone();
        move |body: Bytes| {
            let requests = requests.clone();
            async move {
                requests.fetch_add(1, Ordering::Relaxed);
                match body.as_ref() {
                    b"still-one" => foidfinder_reply(
                        &[
                            ("pikachu", 0.96),
                            ("hidden_source", 0.39),
                            ("unknown_character", 0.38),
                            ("pikachu_alias", 0.36),
                            ("original", 0.35),
                        ],
                        &[("weak_character", 0.18), ("other_guess", 0.2)],
                        &[("model_series", 0.55)],
                    )
                    .into_response(),
                    b"still-two" => foidfinder_reply(
                        &[("pikachu", 0.97)],
                        &[("unknown_character", 0.26), ("weak_character", 0.24)],
                        &[("model_series", 0.77)],
                    )
                    .into_response(),
                    b"animated" => StatusCode::UNPROCESSABLE_ENTITY.into_response(),
                    _ => panic!("unexpected image request"),
                }
            }
        }
    };
    let server = tokio::spawn(async move {
        axum::serve(companion, Router::new().route("/api/tag", post(handler)))
            .await
            .unwrap()
    });
    let post_id = add_tagger_post(&h, "tagged01").await;
    h.state
        .db
        .with(|conn| {
            let source = tags::provenance(conn, post_id)?
                .into_iter()
                .find(|tag| tag.name == "hidden_source")
                .unwrap();
            assert!(tags::suppress_source(conn, post_id, source.id)?);
            tags::set_alias(conn, "pikachu_alias", "pikachu")?;
            tags::set_alias(conn, "variant_spelling", "fixed_character")
        })
        .unwrap();

    let path = format!("/posts/{post_id}/tag-suggestions");
    let generate = format!("csrf={}&action=generate", h.ws.csrf);
    let mut anonymous = h.post(&path, &generate);
    anonymous.headers_mut().remove(header::COOKIE);
    assert_eq!(h.send(anonymous).await.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        h.send(h.post(&path, "action=generate&csrf=bad"))
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    let (first, second) = tokio::join!(
        h.send(h.post(&path, &generate)),
        h.send(h.post(&path, &generate))
    );
    let mut statuses = [first.status(), second.status()];
    statuses.sort();
    assert_eq!(statuses, [StatusCode::OK, StatusCode::ACCEPTED]);
    assert!(h.jobs().await.len() == 1);
    assert_eq!(requests.load(Ordering::Relaxed), 0);
    let job = &h.jobs().await[0];
    assert_eq!(job.state, "pending");

    h.state
        .db
        .with(|conn| {
            for _ in 0..26 {
                let id = job_db::create(conn, "test", "", 0)?;
                job_db::set_state(conn, id, "done", None)?;
            }
            Ok(())
        })
        .unwrap();
    let status = h
        .send(h.get(&format!("/api/status?tag_post={post_id}")))
        .await;
    let body = to_bytes(status.into_body(), usize::MAX).await.unwrap();
    let status: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(status["tag_suggestion_job"]["id"], job.id);
    assert!(
        status["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .all(|entry| entry["id"] != job.id)
    );

    assert_eq!(JobWorker::new(h.state.clone()).drain().await.unwrap(), 1);
    assert_eq!(h.job_state(job.id).await, "done");
    assert_eq!(requests.load(Ordering::Relaxed), 3);
    assert!(
        tokio::time::timeout(Duration::from_millis(40), proxy.accept())
            .await
            .is_err()
    );
    let detail = h.page(&format!("/posts/{post_id}")).await;
    let suggestions = detail["tag_review"]["suggestions"].as_array().unwrap();
    let positions = suggestions
        .iter()
        .flat_map(|suggestion| suggestion["images"].as_array().unwrap())
        .collect::<Vec<_>>();
    assert!(positions.iter().any(|position| **position == 1));
    assert!(positions.iter().any(|position| **position == 3));
    assert!(!positions.iter().any(|position| **position == 2));
    assert!(suggestions.iter().any(|suggestion| {
        suggestion["evidence"]
            .as_str()
            .unwrap()
            .contains("Low confidence")
    }));
    let review = h
        .state
        .db
        .with(|conn| {
            assert_eq!(tags::for_post(conn, post_id)?, vec!["original"]);
            Ok(tag_suggestions::review(conn, &posts::get(conn, post_id)?)?.unwrap())
        })
        .unwrap();
    assert_eq!(
        review
            .suggestions
            .iter()
            .map(|item| item.tag.as_str())
            .collect::<Vec<_>>(),
        [
            "pikachu",
            "unknown_character",
            "weak_character",
            "source_series",
            "pokemon",
            "model_series"
        ]
    );
    assert_eq!(review.suggestions[0].images, [1, 3]);
    assert_eq!(review.suggestions[0].character_tag_id, Some(3861));
    assert_eq!(review.suggestions[1].images, [1]);
    assert_eq!(review.suggestions[2].images, [3]);
    assert_eq!(review.suggestions[5].images, [1, 3]);
    assert!(review.suggestions[5].evidence.contains("FoidFinder"));
    let resolve = |id, action, input| {
        format!(
            "csrf={}&job_id={}&suggestion_id={id}&action={action}&tag={input}",
            h.ws.csrf, job.id
        )
    };
    let character = review.suggestions[0].id;
    let status = h
        .send(h.post(&path, &resolve(character, "accept", "hidden_source")))
        .await
        .status();
    assert_eq!(status, StatusCode::BAD_REQUEST);
    h.state
        .db
        .with(|conn| tags::add_manual(conn, post_id, &["keep_manual".into()]))
        .unwrap();
    let saved = h
        .send(h.post(&path, &resolve(character, "accept", "Variant+Spelling")))
        .await;
    assert_eq!(saved.status(), StatusCode::OK);
    let discarded = h
        .send(h.post(
            &path,
            &resolve(review.suggestions[4].id, "discard", "pokemon"),
        ))
        .await;
    assert_eq!(discarded.status(), StatusCode::OK);
    h.state
        .db
        .with(|conn| {
            assert_eq!(
                tags::for_post(conn, post_id)?,
                vec!["original", "keep_manual", "fixed_character"]
            );
            assert_eq!(tags::removals(conn, post_id)?[0].name, "hidden_source");
            let review = tag_suggestions::review(conn, &posts::get(conn, post_id)?)?.unwrap();
            assert_eq!(review.suggestions.len(), 4);
            let mut updated = NormalizedPost::new("local", "tagged01");
            updated.tags = vec!["hidden_source".into(), "original".into()];
            updated.raw_json = Some("{}".into());
            posts::upsert(conn, &updated, &[])?;
            assert!(
                tag_suggestions::review(conn, &posts::get(conn, post_id)?)?
                    .unwrap()
                    .stale
            );
            Ok(())
        })
        .unwrap();
    let stale = h
        .send(h.post(&path, &resolve(review.suggestions[2].id, "accept", "stale")))
        .await;
    assert_eq!(stale.status(), StatusCode::BAD_REQUEST);
    let discard_all = format!("csrf={}&job_id={}&action=discard_all", h.ws.csrf, job.id);
    assert_eq!(
        h.send(h.post(&path, &discard_all)).await.status(),
        StatusCode::BAD_REQUEST
    );
    h.state
        .db
        .with(|conn| {
            let mut updated = NormalizedPost::new("local", "tagged01");
            updated.tags = vec!["hidden_source".into(), "original".into()];
            updated.raw_json = Some(r#"{"tag_string_copyright":"source_series"}"#.into());
            posts::upsert(conn, &updated, &[])?;
            Ok(())
        })
        .unwrap();
    assert_eq!(
        h.page(&format!("/posts/{post_id}")).await["tag_review"]["suggestions"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    assert_eq!(
        h.send(h.post(&path, &discard_all)).await.status(),
        StatusCode::OK
    );
    let detail = h.page(&format!("/posts/{post_id}")).await;
    assert_eq!(detail["tag_review"]["suggestions"], serde_json::json!([]));
    h.state
        .db
        .with(|conn| {
            let mut remaining = tags::for_post(conn, post_id)?;
            remaining.sort();
            assert_eq!(remaining, ["fixed_character", "keep_manual", "original"]);
            assert_eq!(tags::removals(conn, post_id)?[0].name, "hidden_source");
            Ok(())
        })
        .unwrap();
    server.abort();
}

#[tokio::test]
async fn weak_character_guesses_fill_three_slots_and_use_no_franchise_lookup() {
    use axum::{Router, routing::post};
    use nujijushi::db::{posts, tag_suggestions};
    use nujijushi::jobs::worker::JobWorker;

    let companion = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut h = tagger_harness(companion.local_addr().unwrap().port());
    let config = Arc::make_mut(&mut h.state.cfg);
    config.tag_suggestions.online_fallback = true;
    config.proxy_url = Some(format!("http://{}", proxy.local_addr().unwrap()));
    let router = Router::new().route(
        "/api/tag",
        post(|| async {
            foidfinder_reply(
                &[],
                &[
                    ("pikachu", 0.25),
                    ("second_guess", 0.2),
                    ("third_guess", 0.1),
                ],
                &[],
            )
        }),
    );
    let server = tokio::spawn(async move { axum::serve(companion, router).await.unwrap() });
    let post_id = add_tagger_post(&h, "weak-guesses").await;
    nujijushi::jobs::create_tag_suggestions_job(&h.state, post_id)
        .await
        .unwrap();
    assert_eq!(JobWorker::new(h.state.clone()).drain().await.unwrap(), 1);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(40), proxy.accept())
            .await
            .is_err()
    );
    h.state
        .db
        .with(|conn| {
            let review = tag_suggestions::review(conn, &posts::get(conn, post_id)?)?.unwrap();
            assert_eq!(review.job.state, "done");
            assert_eq!(
                review
                    .suggestions
                    .iter()
                    .map(|item| item.tag.as_str())
                    .collect::<Vec<_>>(),
                ["pikachu", "second_guess", "third_guess", "source_series"],
            );
            for item in &review.suggestions[..3] {
                assert!(item.evidence.contains("Low confidence"));
                assert_eq!(item.images, [1]);
            }
            Ok(())
        })
        .unwrap();
    server.abort();
}

#[tokio::test]
async fn restarted_suggestion_worker_fails_abandoned_jobs_and_keeps_pending_requests() {
    let h = tagger_harness(8790);
    let abandoned = add_tagger_post(&h, "abandoned01").await;
    let pending = add_tagger_post(&h, "pending001").await;
    let (abandoned, _) = nujijushi::jobs::create_tag_suggestions_job(&h.state, abandoned)
        .await
        .unwrap();
    let (pending, _) = nujijushi::jobs::create_tag_suggestions_job(&h.state, pending)
        .await
        .unwrap();
    h.state
        .db
        .with(|conn| {
            assert_eq!(job_db::claim_pending(conn, 1)?[0].id, abandoned);
            Ok(())
        })
        .unwrap();
    assert_eq!(
        nujijushi::jobs::worker::reconcile(&h.state).await.unwrap(),
        1
    );
    assert_eq!(h.job_state(abandoned).await, "failed");
    assert_eq!(h.job_state(pending).await, "pending");
}

#[tokio::test]
async fn a_slow_tagger_keeps_its_archive_lock_and_does_not_delay_publishing() {
    use nujijushi::jobs::worker::{JobWorker, reconcile};
    use std::time::Duration;
    use tokio::sync::Notify;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let h = tagger_harness(listener.local_addr().unwrap().port());
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let handler = {
        let started = started.clone();
        let release = release.clone();
        move |body: axum::body::Bytes| {
            let started = started.clone();
            let release = release.clone();
            async move {
                if body.as_ref() == b"still-one" {
                    started.notify_one();
                    release.notified().await;
                }
                foidfinder_reply(&[], &[], &[])
            }
        }
    };
    let server = tokio::spawn(async move {
        let router = axum::Router::new().route("/api/tag", axum::routing::post(handler));
        axum::serve(listener, router).await.unwrap();
    });
    let post = add_tagger_post(&h, "slowtag01").await;
    let waiting = add_tagger_post(&h, "waiting01").await;
    let (slow, _) = nujijushi::jobs::create_tag_suggestions_job(&h.state, post)
        .await
        .unwrap();
    let (waiting, _) = nujijushi::jobs::create_tag_suggestions_job(&h.state, waiting)
        .await
        .unwrap();
    let worker = JobWorker::new(h.state.clone());
    let active = tokio::spawn(async move { worker.drain().await.unwrap() });
    tokio::time::timeout(Duration::from_secs(5), started.notified())
        .await
        .unwrap();
    let other = AppState::open((*h.state.cfg).clone(), Some(h.mock.clone())).unwrap();
    assert_eq!(reconcile(&other).await.unwrap(), 0);
    let (_, duplicate) = nujijushi::jobs::create_tag_suggestions_job(&other, post)
        .await
        .unwrap();
    assert!(!duplicate);
    let channel = h.add_channel().await;
    let (_, queue_id) = h.queue_a_post("95", &channel).await;
    let publish = nujijushi::jobs::create_publish_item_job(&other, queue_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), JobWorker::new(other).drain())
            .await
            .unwrap()
            .unwrap(),
        1
    );
    assert_eq!(h.job_state(publish).await, "done");
    assert_eq!(h.mock.send_count(), 1);
    assert_eq!(h.job_state(slow).await, "running");
    assert_eq!(h.job_state(waiting).await, "pending");
    release.notify_one();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), active)
            .await
            .unwrap()
            .unwrap(),
        1
    );
    assert_eq!(h.job_state(slow).await, "done");
    server.abort();
}

#[tokio::test]
async fn rating_suggestion_is_hidden_and_disabled_by_default() {
    let h = harness();
    let post_id = h.post_only("rating-disabled").await;
    let detail = h.page(&format!("/posts/{post_id}")).await;
    assert_eq!(detail["can_suggest_rating"], false);
    assert!(detail["rating_suggestion"].is_null());
    assert!(detail["rating_job"].is_null());
    let path = format!("/posts/{post_id}/rating-suggestion");
    let response = h
        .send(h.post(&path, &format!("csrf={}&action=run", h.ws.csrf)))
        .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert!(
        Harness::message(&response).contains("disabled"),
        "{}",
        Harness::message(&response)
    );
    assert!(h.jobs().await.is_empty());
}

#[tokio::test]
async fn rating_suggestion_flow_is_explicit_scoped_and_never_changes_policy_or_rating_until_apply()
{
    use axum::{Router, routing::post};
    use nujijushi::db::{posts, queue, tags as tag_db};
    use nujijushi::jobs::worker::JobWorker;
    use nujijushi::nsfw::{Verdict, evaluate};
    use std::sync::atomic::{AtomicUsize, Ordering};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let requests = Arc::new(AtomicUsize::new(0));
    let handler = {
        let requests = requests.clone();
        move || {
            let requests = requests.clone();
            async move {
                requests.fetch_add(1, Ordering::Relaxed);
                axum::Json(serde_json::json!({
                    "label": "explicit",
                    "scores": {"sfw": 0.05, "questionable": 0.15, "explicit": 0.8},
                    "model": "mock-rating@1"
                }))
            }
        }
    };
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            Router::new().route("/api/classify", post(handler)),
        )
        .await
        .unwrap();
    });
    let h = rating_harness(port);
    let post_id = h.post_only("rating-web").await;
    let path = format!("/posts/{post_id}/rating-suggestion");
    let detail = h.page(&format!("/posts/{post_id}")).await;
    assert_eq!(detail["can_suggest_rating"], true);
    assert!(detail["rating_suggestion"].is_null());
    assert!(detail["rating_job"].is_null());

    let mut channel = h.add_channel().await;
    channel.nsfw_policy = NsfwPolicy::Spoil;
    let rules = h
        .state
        .db
        .with(|conn| tag_db::TagRules::load(conn))
        .unwrap();
    let before = evaluate(&rating_post(&h, post_id).await, &channel, &rules);
    assert_eq!(before.verdict, Verdict::Send);

    let mut anonymous = h.post(&path, &format!("csrf={}&action=run", h.ws.csrf));
    anonymous.headers_mut().remove(header::COOKIE);
    assert_eq!(h.send(anonymous).await.status(), StatusCode::UNAUTHORIZED);
    for body in [
        "csrf=wrong&action=run".to_string(),
        format!("csrf={}&action=unknown", h.ws.csrf),
        format!("csrf={}&action=apply", h.ws.csrf),
    ] {
        let response = h.send(h.post(&path, &body)).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "body: {body}");
    }
    assert!(h.jobs().await.is_empty());

    let (_, view_token) = h.create_admin("Rating viewer", "view").await;
    let view_cookie = h.login(&view_token).await;
    let view_csrf = h.session_json(&view_cookie).await["csrf"]
        .as_str()
        .unwrap()
        .to_string();
    let denied = h
        .send(h.post_as(&path, &view_cookie, &format!("csrf={view_csrf}&action=run")))
        .await;
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    assert!(h.jobs().await.is_empty());

    let (_, token) = h.create_admin("Rating curator", "view,curate").await;
    let curator = h.login(&token).await;
    let curator_csrf = h.session_json(&curator).await["csrf"]
        .as_str()
        .unwrap()
        .to_string();
    let queued = h
        .send(h.post_as(&path, &curator, &format!("csrf={curator_csrf}&action=run")))
        .await;
    assert_eq!(queued.status(), StatusCode::ACCEPTED);
    let job_id = Harness::json(&queued)["job_ids"][0].as_i64().unwrap();
    let duplicate = h
        .send(h.post(&path, &format!("csrf={}&action=run", h.ws.csrf)))
        .await;
    assert_eq!(duplicate.status(), StatusCode::OK);
    assert!(
        Harness::message(&duplicate).contains("already queued"),
        "{}",
        Harness::message(&duplicate)
    );
    let jobs = h.jobs().await;
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].kind, nujijushi::jobs::KIND_RATING_SUGGESTIONS);
    let pending = h.page(&format!("/posts/{post_id}")).await;
    assert_eq!(pending["rating_job"]["id"], job_id);
    assert_eq!(pending["rating_job"]["state"], "pending");
    assert_eq!(requests.load(Ordering::Relaxed), 0);

    assert_eq!(JobWorker::new(h.state.clone()).drain().await.unwrap(), 1);
    assert_eq!(h.job_state(job_id).await, "done");
    assert_eq!(requests.load(Ordering::Relaxed), 1);
    let detail = h.page(&format!("/posts/{post_id}")).await;
    let suggestion = &detail["rating_suggestion"];
    assert_eq!(suggestion["label"], "explicit");
    assert!((suggestion["score"].as_f64().unwrap() - 0.8).abs() < 1e-9);
    assert_eq!(suggestion["scores"]["sfw"], 0.05);
    assert_eq!(suggestion["scores"]["questionable"], 0.15);
    assert_eq!(suggestion["scores"]["explicit"], 0.8);
    assert_eq!(suggestion["model"], "mock-rating@1");
    assert_eq!(suggestion["images"], serde_json::json!([1]));
    assert_eq!(suggestion["stale"], false);
    let untouched = rating_post(&h, post_id).await;
    assert_eq!(
        untouched.rating,
        Rating::Sfw,
        "suggestion must not change rating"
    );
    assert_eq!(untouched.state, PostState::New);
    assert_eq!(untouched.nsfw_override, None);
    let after = evaluate(&untouched, &channel, &rules);
    assert_eq!(
        after, before,
        "checking a rating must not affect NSFW policy"
    );
    h.state
        .db
        .with(|conn| {
            assert!(queue::for_post(conn, post_id)?.is_empty());
            Ok(())
        })
        .unwrap();

    // A wrong CSRF cannot apply the suggestion.
    let rejected = h
        .send(h.post_as(&path, &curator, "csrf=wrong&action=apply"))
        .await;
    assert_eq!(rejected.status(), StatusCode::BAD_REQUEST);
    assert_eq!(rating_post(&h, post_id).await.rating, Rating::Sfw);

    let applied = h
        .send(h.post_as(
            &path,
            &curator,
            &format!("csrf={curator_csrf}&action=apply"),
        ))
        .await;
    assert_eq!(applied.status(), StatusCode::OK);
    assert!(
        Harness::message(&applied).contains("Rating applied"),
        "{}",
        Harness::message(&applied)
    );
    let updated = rating_post(&h, post_id).await;
    assert_eq!(updated.rating, Rating::Explicit);
    assert_eq!(
        updated.state,
        PostState::New,
        "apply must not review the post"
    );
    assert_eq!(
        updated.nsfw_override, None,
        "apply must not set an override"
    );
    h.state
        .db
        .with(|conn| {
            assert!(queue::for_post(conn, post_id)?.is_empty());
            Ok(())
        })
        .unwrap();
    // Existing NSFW policy still decides the outcome from the updated rating.
    assert_eq!(
        evaluate(&updated, &channel, &rules).verdict,
        Verdict::SendSpoilered
    );
    let detail = h.page(&format!("/posts/{post_id}")).await;
    assert!(detail["rating_suggestion"].is_null());
    let again = h
        .send(h.post_as(
            &path,
            &curator,
            &format!("csrf={curator_csrf}&action=apply"),
        ))
        .await;
    assert_eq!(again.status(), StatusCode::BAD_REQUEST);

    // Dismiss clears a fresh suggestion without changing the rating.
    let queued = h
        .send(h.post_as(&path, &curator, &format!("csrf={curator_csrf}&action=run")))
        .await;
    assert_eq!(queued.status(), StatusCode::ACCEPTED);
    assert_eq!(JobWorker::new(h.state.clone()).drain().await.unwrap(), 1);
    assert!(h.page(&format!("/posts/{post_id}")).await["rating_suggestion"].is_object());
    let denied = h
        .send(h.post_as(&path, &curator, "csrf=wrong&action=dismiss"))
        .await;
    assert_eq!(denied.status(), StatusCode::BAD_REQUEST);
    let dismissed = h
        .send(h.post_as(
            &path,
            &curator,
            &format!("csrf={curator_csrf}&action=dismiss"),
        ))
        .await;
    assert_eq!(dismissed.status(), StatusCode::OK);
    let detail = h.page(&format!("/posts/{post_id}")).await;
    assert!(detail["rating_suggestion"].is_null());
    assert_eq!(rating_post(&h, post_id).await.rating, Rating::Explicit);

    // Changing source metadata marks the cached suggestion stale; it is shown
    // with the notice, cannot be applied, and can still be dismissed.
    let queued = h
        .send(h.post_as(&path, &curator, &format!("csrf={curator_csrf}&action=run")))
        .await;
    assert_eq!(queued.status(), StatusCode::ACCEPTED);
    assert_eq!(JobWorker::new(h.state.clone()).drain().await.unwrap(), 1);
    h.state
        .db
        .with(|conn| {
            let mut changed = NormalizedPost::new("pixiv", "rating-web");
            changed.raw_json = Some(r#"{"title":"changed after check"}"#.into());
            posts::upsert(conn, &changed, &[])?;
            Ok(())
        })
        .unwrap();
    let detail = h.page(&format!("/posts/{post_id}")).await;
    assert_eq!(detail["rating_suggestion"]["stale"], true);
    assert_eq!(detail["rating_suggestion"]["label"], "explicit");
    let stale_rating = rating_post(&h, post_id).await.rating;
    let stale = h
        .send(h.post_as(
            &path,
            &curator,
            &format!("csrf={curator_csrf}&action=apply"),
        ))
        .await;
    assert_eq!(stale.status(), StatusCode::BAD_REQUEST);
    assert!(
        Harness::message(&stale).contains("stale"),
        "{}",
        Harness::message(&stale)
    );
    // The rejected stale apply left the current rating unchanged.
    assert_eq!(rating_post(&h, post_id).await.rating, stale_rating);
    let dismissed = h
        .send(h.post_as(
            &path,
            &curator,
            &format!("csrf={curator_csrf}&action=dismiss"),
        ))
        .await;
    assert_eq!(dismissed.status(), StatusCode::OK);
    assert!(h.page(&format!("/posts/{post_id}")).await["rating_suggestion"].is_null());
    server.abort();
}

#[tokio::test]
async fn gallery_merges_keep_the_post_and_can_restore_source_panels_after_reopening() {
    use nujijushi::db::{duplicates, media_merges, mirrors, posts, queue, reputation, tags};
    use nujijushi::jobs::{self, worker::JobWorker};
    use nujijushi::source::PostFile;

    let mut h = harness();
    let channel = h.add_channel().await;
    let mut imported = NormalizedPost::new("twitter", "panels");
    imported.url = Some("https://x.test/artist/status/123".into());
    imported.tags = vec!["original".into()];
    for i in 0..5 {
        let path = h._dir.path().join(format!("panel-{i}.png"));
        image::RgbaImage::from_pixel(8 + i, 8, image::Rgba([i as u8 * 40, 130, 10, 250]))
            .save(&path)
            .unwrap();
        imported.files.push(PostFile {
            path,
            is_video: false,
            sensitive: i == 1,
            meta: Some(format!(r#"{{"index":{i}}}"#)),
        });
    }
    let outcome = jobs::import_posts(&h.state, vec![imported.clone()], None, None)
        .await
        .unwrap();
    let id = outcome.post_ids[0];
    let get_post = || h.state.db.with(|conn| posts::get(conn, id)).unwrap();
    let originals = get_post();
    let queue_id = h
        .state
        .db
        .with(|conn| {
            tags::add_manual(conn, id, &["favorite".into()])?;
            let queue_id = queue::enqueue_new(conn, id, channel.id, 0)?.unwrap();
            queue::mark_sent(conn, queue_id, "481", chrono::Utc::now())?;
            mirrors::enqueue(conn, id, "local")?;
            mirrors::mark_done(conn, id, "local", Some("past-copy"), 125)?;
            Ok(queue_id)
        })
        .unwrap();
    let path = format!("/posts/{id}/media");
    let form = |media: &[nujijushi::model::MediaItem], selected: &[usize]| {
        let version = media_merges::gallery_version(media);
        let mut body = format!("csrf={}&action=merge&gallery_version={version}", h.ws.csrf);
        for &index in selected {
            body.push_str(&format!("&sel_{}=on", media[index].id));
        }
        body
    };
    assert_eq!(h.page(&format!("/posts/{id}")).await["can_merge"], true);
    assert_eq!(
        h.send(h.post(&path, "csrf=wrong&action=merge"))
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        h.send(h.post(&path, &form(&originals.media, &[0])))
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    let first_merge = form(&originals.media, &[1, 0]);
    let mut anonymous = h.post(&path, &first_merge);
    anonymous.headers_mut().remove(header::COOKIE);
    assert_eq!(h.send(anonymous).await.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        h.send(h.post(&path, &first_merge)).await.status(),
        StatusCode::ACCEPTED
    );
    assert_eq!(
        h.send(h.post(&path, &first_merge)).await.status(),
        StatusCode::OK
    );
    let pending = h
        .state
        .db
        .with(|conn| media_merges::latest_job(conn, id))
        .unwrap()
        .unwrap();
    assert_eq!(pending.state, "pending");
    assert_eq!(get_post().media, originals.media);
    let status = body_text(h.send(h.get(&format!("/api/status?merge_post={id}"))).await).await;
    let status: serde_json::Value = serde_json::from_str(&status).unwrap();
    assert_eq!(status["media_merge_job"]["id"], pending.id);
    assert_eq!(status["media_merge_job"]["progress"], 0);
    assert_eq!(status["media_merge_job"]["total"], 2);
    let worker = JobWorker::new(h.state.clone());
    assert_eq!(worker.drain().await.unwrap(), 1);
    let partial = get_post();
    assert_eq!(partial.media.len(), 4);
    assert_eq!(partial.media[0].width, Some(17));
    assert!(partial.media[0].sensitive);
    assert_eq!(partial.media[1].blob_hash, originals.media[2].blob_hash);
    assert!(h.state.blobs.thumb_exists(&partial.media[0].blob_hash));
    let done = h.page(&format!("/posts/{id}")).await;
    assert!(done["media"][0]["undo_id"].is_number());
    assert!(
        done["merge_job"]["message"]
            .as_str()
            .unwrap()
            .contains("Merged 2 images")
    );
    assert_eq!(done["merge_job"]["progress"], 2);
    assert_eq!(done["merge_job"]["total"], 2);

    let panel = std::fs::read(&imported.files[0].path).unwrap();
    let other = encode_image(
        image::RgbImage::from_pixel(7, 8, image::Rgb([7, 8, 9])),
        image::ImageFormat::Png,
    );
    let other_id = archive_test_images(
        &h.state,
        "pixiv",
        "matching-panel",
        &[(&panel, "png"), (&other, "png")],
    );
    let check_retained_match = || {
        h.state
            .db
            .with(|conn| {
                assert!(duplicates::pairs(conn, 0)?.contains(&(id, other_id)));
                assert!(
                    duplicates::evidence(conn, id, other_id)?
                        .iter()
                        .any(|evidence| evidence.exact
                            && evidence.left_hash == originals.media[0].blob_hash)
                );
                Ok(())
            })
            .unwrap();
    };
    check_retained_match();
    let other_post = h.state.db.with(|conn| posts::get(conn, other_id)).unwrap();
    assert_eq!(
        h.send(h.post(
            &format!("/posts/{other_id}/media"),
            &form(&other_post.media, &[0, 1]),
        ))
        .await
        .status(),
        StatusCode::ACCEPTED
    );
    assert_eq!(worker.drain().await.unwrap(), 1);
    check_retained_match();
    h.state
        .db
        .with(|conn| {
            assert!(duplicates::dismiss(conn, id, other_id)?);
            assert!(!duplicates::pairs(conn, 0)?.contains(&(id, other_id)));
            Ok(())
        })
        .unwrap();

    assert_eq!(
        h.send(h.post(&path, &form(&partial.media, &[2, 3])))
            .await
            .status(),
        StatusCode::ACCEPTED
    );
    assert_eq!(worker.drain().await.unwrap(), 1);
    let two_merges = get_post();
    assert_eq!(
        two_merges
            .media
            .iter()
            .map(|item| item.width.unwrap())
            .collect::<Vec<_>>(),
        [17, 10, 23]
    );
    h.state
        .db
        .with(|conn| {
            assert_eq!(
                media_merges::undo_ids(conn, id)?
                    .iter()
                    .map(|(position, _)| *position)
                    .collect::<Vec<_>>(),
                [0, 2]
            );
            let source_media: Vec<_> = originals.media.iter().map(NewMedia::from).collect();
            let duplicate = reputation::match_suggestion(
                conn,
                &h.state.cfg.access,
                "local",
                "copy-of-panels",
                &source_media,
                91,
            )?;
            assert_eq!(duplicate.unwrap().post_id, Some(id));
            Ok(())
        })
        .unwrap();
    let gallery_before_refresh = get_post().media;
    imported.files[4].sensitive = true;
    imported.files[4].meta = Some(r#"{"refreshed":true}"#.into());
    let updated = jobs::import_posts(&h.state, vec![imported.clone()], None, None)
        .await
        .unwrap();
    assert_eq!(updated.gallery_edits_reset, 0);
    let kept = get_post();
    assert_eq!(kept.media.len(), 3);
    assert_eq!(kept.media[2].blob_hash, gallery_before_refresh[2].blob_hash);
    assert!(kept.media[2].sensitive);
    assert_eq!(
        h.send(h.post(&path, &form(&kept.media, &[0, 1, 2])))
            .await
            .status(),
        StatusCode::ACCEPTED
    );
    assert_eq!(worker.drain().await.unwrap(), 1);
    let combined = get_post();
    assert_eq!(combined.media.len(), 1);
    assert_eq!(combined.media[0].width, Some(50));
    assert_eq!(combined.url, originals.url);
    assert_eq!(combined.state, originals.state);
    assert_eq!(combined.tags, ["favorite", "original"]);
    let rules = h.state.db.with(|conn| tags::TagRules::load(conn)).unwrap();
    let decision = nujijushi::nsfw::evaluate(&combined, &channel, &rules);
    let preview =
        nujijushi::tg::publish::build_plan(&h.state, &channel, &combined, queue_id, decision)
            .unwrap();
    assert_eq!(preview.messages[0].media.len(), 1);
    assert_eq!(
        preview.messages[0].media[0].path,
        h.state.blobs.path_for(&combined.media[0].blob_hash, "png")
    );
    h.state
        .db
        .with(|conn| {
            let sent = queue::get(conn, queue_id)?;
            assert_eq!(sent.state, QueueState::Sent);
            assert_eq!(sent.tg_message_ids.as_deref(), Some("481"));
            assert_eq!(
                mirrors::get(conn, id, "local")?
                    .unwrap()
                    .external_id
                    .as_deref(),
                Some("past-copy")
            );
            Ok(())
        })
        .unwrap();
    assert_eq!(h.mock.send_count(), 0);

    let reopened = AppState::open((*h.state.cfg).clone(), h.state.transport.clone()).unwrap();
    reopened.db.with(|conn| reopened.blobs.gc(conn)).unwrap();
    for source in &originals.media {
        assert!(
            reopened
                .blobs
                .path_for(&source.blob_hash, &source.ext)
                .is_file()
        );
    }
    let undo_id = reopened
        .db
        .with(|conn| media_merges::undo_ids(conn, id))
        .unwrap()[0]
        .1;
    h.ws = WebState::new(reopened).unwrap();
    let version = media_merges::gallery_version(&combined.media);
    let undo = format!(
        "csrf={}&action=undo&merge_id={undo_id}&gallery_version={version}",
        h.ws.csrf
    );
    assert_eq!(h.send(h.post(&path, &undo)).await.status(), StatusCode::OK);
    let restored = h.state.db.with(|conn| posts::get(conn, id)).unwrap();
    assert_eq!(
        restored
            .media
            .iter()
            .map(|item| item.blob_hash.as_str())
            .collect::<Vec<_>>(),
        originals
            .media
            .iter()
            .map(|item| item.blob_hash.as_str())
            .collect::<Vec<_>>()
    );
    assert_eq!(
        restored.media[4].meta_json.as_deref(),
        Some(r#"{"refreshed":true}"#)
    );
    assert!(restored.media[4].sensitive);
    let version = media_merges::gallery_version(&restored.media);
    assert!(
        jobs::create_merge_media_job(
            &h.state,
            id,
            restored.media[..2].iter().map(|item| item.id).collect(),
            version,
            None,
        )
        .await
        .unwrap()
        .is_some()
    );
    assert_eq!(worker.drain().await.unwrap(), 1);
    let merged = h.state.db.with(|conn| posts::get(conn, id)).unwrap();
    h.state
        .db
        .with(|conn| {
            let version = media_merges::edit_version(conn, id, &merged.media)?;
            media_merges::set_hidden(conn, id, merged.media[1].id, &version, true)
        })
        .unwrap();
    imported.files.swap(0, 1);
    imported.files.swap(2, 3);
    let refreshed = jobs::import_posts(&h.state, vec![imported.clone()], None, None)
        .await
        .unwrap();
    assert_eq!(refreshed.post_ids, [id]);
    assert_eq!(refreshed.gallery_edits_reset, 0);
    h.state
        .db
        .with(|conn| {
            let post = posts::get(conn, id)?;
            assert_eq!(post.media.len(), 4);
            assert_eq!(post.media[0].blob_hash, merged.media[0].blob_hash);
            assert_eq!(media_merges::hidden_positions(conn, id, &post.media)?, [2]);
            Ok(())
        })
        .unwrap();

    imported.files.remove(0);
    let refreshed = jobs::import_posts(&h.state, vec![imported], None, None)
        .await
        .unwrap();
    assert_eq!(refreshed.gallery_edits_reset, 1);
    assert!(refreshed.summary().contains("source gallery changed"));
    let refreshed = h.state.db.with(|conn| posts::get(conn, id)).unwrap();
    assert_eq!(refreshed.media.len(), 4);
    assert_eq!(refreshed.media[0].blob_hash, originals.media[0].blob_hash);
}

#[tokio::test]
async fn invalid_and_stale_merge_jobs_leave_the_current_gallery_intact() {
    use nujijushi::db::{media_merges, posts};
    use nujijushi::jobs::{self, worker::JobWorker};

    let h = harness();
    let panel = |height| {
        encode_image(
            image::RgbImage::from_pixel(8, height, image::Rgb([12, 34, 56])),
            image::ImageFormat::Png,
        )
    };
    let left = panel(8);
    let wrong_height = panel(10);
    let changed = panel(12);
    let id = archive_test_images(
        &h.state,
        "twitter",
        "fails",
        &[(&left, "png"), (&wrong_height, "png")],
    );
    let get = || h.state.db.with(|conn| posts::get(conn, id)).unwrap();
    let enqueue = |post: nujijushi::model::Post| {
        let version = media_merges::gallery_version(&post.media);
        let ids = post.media.iter().map(|item| item.id).collect();
        jobs::create_merge_media_job(&h.state, id, ids, version, None)
    };
    let latest_job = || {
        h.state
            .db
            .with(|conn| media_merges::latest_job(conn, id))
            .unwrap()
            .unwrap()
    };
    let original = get();
    let worker = JobWorker::new(h.state.clone());
    assert!(enqueue(original.clone()).await.unwrap().is_some());
    assert_eq!(worker.drain().await.unwrap(), 1);
    assert_eq!(latest_job().state, "failed");
    assert!(latest_job().message.unwrap().contains("same height"));
    assert_eq!(get().media, original.media);
    assert!(enqueue(original).await.unwrap().is_some());
    assert_eq!(
        archive_test_images(
            &h.state,
            "twitter",
            "fails",
            &[(&changed, "png"), (&left, "png")]
        ),
        id
    );
    let replaced = get();
    assert_eq!(worker.drain().await.unwrap(), 1);
    assert_eq!(latest_job().state, "failed");
    assert!(latest_job().message.unwrap().contains("gallery changed"));
    assert_eq!(get().media, replaced.media);
}

#[cfg(unix)]
fn video_fitting_fixture(h: &mut Harness, label: &str) -> i64 {
    use std::os::unix::fs::PermissionsExt;
    let ffmpeg = h._dir.path().join("ffmpeg");
    let ffprobe = h._dir.path().join("ffprobe");
    std::fs::write(
        &ffmpeg,
        "#!/bin/sh\nprintf '%s\\n' \"$@\" >> \"$0.calls\"\nfor arg do output=$arg; done\nif [ \"$output\" != /dev/null ] && [ \"$output\" != - ]; then printf 'fitted-mp4-data' > \"$output\"; fi\n",
    )
    .unwrap();
    std::fs::write(
        &ffprobe,
        "#!/bin/sh\nprintf '%s\\n' '{\"format\":{\"duration\":\"10\",\"format_name\":\"mp4\"},\"streams\":[{\"codec_type\":\"video\",\"codec_name\":\"h264\",\"width\":1280,\"height\":720,\"duration\":\"10\"}]}'\n",
    )
    .unwrap();
    for path in [&ffmpeg, &ffprobe] {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let cfg = Arc::make_mut(&mut h.state.cfg);
    cfg.ffmpeg = ffmpeg.display().to_string();
    cfg.max_upload_bytes = 1_000_000;
    h.ws = WebState::new(h.state.clone()).unwrap();
    let blob = h
        .state
        .blobs
        .ingest_bytes(&vec![42; 2_000_000], "mp4")
        .unwrap();
    let post = NormalizedPost::new("pawchive", label);
    let media = NewMedia {
        blob_hash: blob.hash,
        ext: "mp4".into(),
        mime: Some("video/mp4".into()),
        width: Some(1280),
        height: Some(720),
        bytes: blob.bytes,
        is_video: true,
        poster_hash: None,
        sensitive: true,
        meta_json: Some("{\"source\":\"original-video\"}".into()),
    };
    h.state
        .db
        .with(|conn| nujijushi::db::posts::upsert(conn, &post, &[media]))
        .unwrap()
        .0
}

#[cfg(unix)]
#[tokio::test]
async fn video_fitting_is_a_csrf_checked_reversible_background_job() {
    use nujijushi::db::{media_merges, posts};
    use nujijushi::jobs::worker::JobWorker;

    let mut h = harness();
    let post_id = video_fitting_fixture(&mut h, "fitted-video");
    let post_url = format!("/posts/{post_id}");
    let action_url = format!("{post_url}/media");
    let original = h.state.db.with(|conn| posts::get(conn, post_id)).unwrap();
    let first = &original.media[0];
    let page = h.page(&post_url).await;
    assert_eq!(page["media"][0]["can_compress"], false);
    assert_eq!(page["media"][0]["can_compress_video"], true);
    assert_eq!(page["media"][0]["over_upload_limit"], true);
    let version = page["gallery_version"].as_str().unwrap();
    let form = format!(
        "action=compress_video&media_id={}&gallery_version={version}",
        first.id
    );
    assert_eq!(
        h.send(h.post(&action_url, &format!("csrf=wrong&{form}")))
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    let form = format!("csrf={}&{form}", h.ws.csrf);
    assert_eq!(
        h.send(h.post(&action_url, &form)).await.status(),
        StatusCode::ACCEPTED
    );
    assert!(
        !h._dir.path().join("ffmpeg.calls").exists(),
        "request must not run ffmpeg"
    );
    let job = h
        .state
        .db
        .with(|conn| media_merges::latest_job(conn, post_id))
        .unwrap()
        .unwrap();
    assert_eq!(job.kind, "compress_video");
    assert_eq!(job.state, "pending");
    assert_eq!(
        h.send(h.post(&action_url, &form)).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        h.state
            .db
            .with(|conn| media_merges::latest_job(conn, post_id))
            .unwrap()
            .unwrap()
            .id,
        job.id,
        "duplicate clicks must not start a second edit"
    );
    let worker = JobWorker::new(h.state.clone());
    assert_eq!(worker.drain().await.unwrap(), 1);
    let job = h
        .state
        .db
        .with(|conn| job_db::get(conn, job.id))
        .unwrap()
        .unwrap();
    assert_eq!(job.state, "done", "{:?}", job.message);
    let fitted = h.state.db.with(|conn| posts::get(conn, post_id)).unwrap();
    let video = &fitted.media[0];
    assert!(video.is_video);
    assert_eq!(video.ext, "mp4");
    assert!(video.bytes < first.bytes);
    assert!(video.bytes <= h.state.cfg.max_upload_bytes as i64);
    assert!(video.sensitive);
    assert_eq!(video.meta_json, first.meta_json);
    assert!(
        h.state
            .blobs
            .path_for(&first.blob_hash, &first.ext)
            .is_file()
    );
    let page = h.page(&post_url).await;
    assert_eq!(page["media"][0]["compressed"], true);
    assert_eq!(page["media"][0]["over_upload_limit"], false);
    let version = page["gallery_version"].as_str().unwrap();
    let undo = format!(
        "csrf={}&action=undo_compression&media_id={}&gallery_version={version}",
        h.ws.csrf, video.id
    );
    assert_eq!(
        h.send(h.post(&action_url, &undo)).await.status(),
        StatusCode::OK
    );
    let restored = h.state.db.with(|conn| posts::get(conn, post_id)).unwrap();
    assert_eq!(restored.media[0].blob_hash, first.blob_hash);
    assert!(restored.media[0].is_video);
}

#[cfg(unix)]
#[tokio::test]
async fn a_video_encoding_failure_keeps_the_original_gallery() {
    let mut h = harness();
    let post_id = video_fitting_fixture(&mut h, "failed-video");
    std::fs::write(h._dir.path().join("ffmpeg"), "#!/bin/sh\nexit 1\n").unwrap();
    let original = h
        .state
        .db
        .with(|conn| nujijushi::db::posts::get(conn, post_id))
        .unwrap();
    let version = nujijushi::db::media_merges::gallery_version(&original.media);
    let id = nujijushi::jobs::create_compress_video_job(
        &h.state,
        post_id,
        original.media[0].id,
        version,
    )
    .await
    .unwrap()
    .unwrap();
    let worker = nujijushi::jobs::worker::JobWorker::new(h.state.clone());
    assert_eq!(worker.drain().await.unwrap(), 1);
    let job = h
        .state
        .db
        .with(|conn| job_db::get(conn, id))
        .unwrap()
        .unwrap();
    assert_eq!(job.state, "failed");
    let current = h
        .state
        .db
        .with(|conn| nujijushi::db::posts::get(conn, post_id))
        .unwrap();
    assert_eq!(current.media, original.media);
    assert!(
        !std::fs::read_dir(h.state.cfg.staging_dir())
            .unwrap()
            .any(|entry| {
                entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with("fit-video-")
            })
    );
}

#[tokio::test]
async fn fit_photo_is_reversible_and_merge_output_can_use_the_same_settings() {
    use nujijushi::db::{media_merges, posts};
    use nujijushi::jobs::worker::JobWorker;

    let mut h = harness();
    let left = encode_image(
        image::RgbImage::from_pixel(190, 8, image::Rgb([250, 40, 30])),
        image::ImageFormat::Png,
    );
    let right = encode_image(
        image::RgbImage::from_pixel(250, 8, image::Rgb([30, 70, 250])),
        image::ImageFormat::Png,
    );
    let inputs = [(left.as_slice(), "png"), (right.as_slice(), "png")];
    let post_id = archive_test_images(&h.state, "twitter", "panorama", &inputs);
    let post_url = format!("/posts/{post_id}");
    let action_url = format!("{post_url}/media");
    let get = |state: &AppState| state.db.with(|conn| posts::get(conn, post_id)).unwrap();
    let original = get(&h.state);
    let first = &original.media[0];
    let version = media_merges::gallery_version(&original.media);
    let page = h.page(&post_url).await;
    assert_eq!(page["media"][0]["can_compress"], true);
    assert_eq!(page["media"][0]["over_photo_limit"], true);
    let form = format!(
        "action=compress&media_id={}&gallery_version={version}&output=fit",
        first.id
    );
    assert_eq!(
        h.send(h.post(&action_url, &format!("csrf=wrong&{form}")))
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    let form = format!("csrf={}&{form}", h.ws.csrf);
    let exact = form.replace("output=fit", "output=quality");
    assert_eq!(
        h.send(h.post(&action_url, &format!("{exact}&quality=101")))
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        h.send(h.post(&action_url, &format!("{form}&quality=101")))
            .await
            .status(),
        StatusCode::ACCEPTED
    );
    let job = h
        .state
        .db
        .with(|conn| media_merges::latest_job(conn, post_id))
        .unwrap()
        .unwrap();
    assert!(job.payload.unwrap().ends_with(":85:true"));
    let worker = JobWorker::new(h.state.clone());
    assert_eq!(worker.drain().await.unwrap(), 1);
    let compressed = get(&h.state);
    let preview = &compressed.media[0];
    assert_eq!(
        (preview.ext.as_str(), preview.width, preview.height),
        ("jpg", Some(190), Some(10))
    );
    assert_eq!(compressed.media[1].blob_hash, original.media[1].blob_hash);
    let status = body_text(
        h.send(h.get(&format!("/api/status?merge_post={post_id}")))
            .await,
    )
    .await;
    let status: serde_json::Value = serde_json::from_str(&status).unwrap();
    assert_eq!(status["media_merge_job"]["kind"], "compress_media");
    assert_eq!(status["media_merge_job"]["state"], "done");
    assert_eq!(h.page(&post_url).await["media"][0]["compressed"], true);

    assert_eq!(
        archive_test_images(&h.state, "twitter", "panorama", &inputs),
        post_id
    );
    assert_eq!(get(&h.state).media[0].blob_hash, preview.blob_hash);
    let reopened = AppState::open((*h.state.cfg).clone(), h.state.transport.clone()).unwrap();
    reopened.db.with(|conn| reopened.blobs.gc(conn)).unwrap();
    assert!(
        reopened
            .blobs
            .path_for(&first.blob_hash, &first.ext)
            .is_file()
    );
    let current = get(&reopened);
    h.ws = WebState::new(reopened).unwrap();
    let version = media_merges::gallery_version(&current.media);
    let undo = format!(
        "csrf={}&action=undo_compression&gallery_version={version}&media_id={}",
        h.ws.csrf, current.media[0].id
    );
    assert_eq!(
        h.send(h.post(&action_url, &undo)).await.status(),
        StatusCode::OK
    );
    let restored = get(&h.state);
    assert_eq!(restored.media[0].blob_hash, first.blob_hash);
    let version = media_merges::gallery_version(&restored.media);
    let merge_form = format!(
        "csrf={}&action=merge&output=fit&quality=90&gallery_version={version}&sel_{}=on&sel_{}=on",
        h.ws.csrf, restored.media[0].id, restored.media[1].id
    );
    assert_eq!(
        h.send(h.post(&action_url, &merge_form)).await.status(),
        StatusCode::ACCEPTED
    );
    assert_eq!(worker.drain().await.unwrap(), 1);
    let merged = get(&h.state);
    assert_eq!(merged.media.len(), 1);
    assert_eq!(
        (
            merged.media[0].ext.as_str(),
            merged.media[0].width,
            merged.media[0].height
        ),
        ("jpg", Some(440), Some(22))
    );
    assert!(h.page(&post_url).await["media"][0]["undo_id"].is_number());
}

#[tokio::test]
async fn setup_explains_credentials_and_accepts_web_only_publishing() {
    let mut h = harness();
    let cfg = Arc::make_mut(&mut h.state.cfg);
    let token = cfg.bot_token.take();
    cfg.bot_enabled = false;
    cfg.access.admins.clear();
    h.ws = WebState::new(h.state.clone()).unwrap();
    assert_eq!(
        h.page("/").await["setup"]["next"]["href"],
        "#telegram-setup"
    );

    Arc::make_mut(&mut h.state.cfg).bot_token = token;
    h.ws = WebState::new(h.state.clone()).unwrap();
    assert_eq!(
        h.page("/").await["setup"]["next"]["href"],
        "/channels#add-channel"
    );

    (*h.mock)
        .clone()
        .with_chat(nujijushi::tg::botapi::ChatInfo {
            id: -1001234567890,
            title: Some("Test channel".into()),
            username: Some("test_channel".into()),
            is_channel: true,
            is_private: false,
        });
    let response = h
        .send(h.post(
            "/channels",
            &format!(
                "csrf={}&title=Art&alias=art&tg_id=%40test_channel",
                h.ws.csrf
            ),
        ))
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let channel = h
        .state
        .db
        .with(|conn| nujijushi::db::channels::get(conn, 1))
        .unwrap();
    assert!(!channel.enabled);
}

#[tokio::test]
async fn setup_holds_the_first_post_until_preview_and_survives_an_empty_queue() {
    use nujijushi::db::queue;
    use nujijushi::tg::publish::{PublishOutcome, publish_channel, publish_item};

    let h = harness();
    let channel = h.add_channel().await;
    let post_id = h.post_only("1").await;
    h.state
        .db
        .set_setting(
            nujijushi::queue::scheduler::TICK_KEY,
            &chrono::Utc::now().to_rfc3339(),
        )
        .unwrap();

    assert_eq!(h.page("/posts?setup=true").await["setup"], true);
    let preview_path = format!("/channels/{}/preview", channel.id);
    let form = format!(
        "csrf={}&channel={}&post_id={post_id}",
        h.ws.csrf, channel.id
    );
    let response = h.send(h.post("/setup/queue", &form)).await;
    assert_eq!(Harness::json(&response)["location"], preview_path);
    let item = h
        .state
        .db
        .with(|conn| queue::list(conn, channel.id, &[QueueState::Held], 1))
        .unwrap()
        .pop()
        .expect("the queue holds a review item");
    assert!(!matches!(
        publish_channel(&h.state, &channel, false, false)
            .await
            .unwrap(),
        PublishOutcome::Published { .. }
    ));
    assert!(matches!(
        publish_item(&h.state, item.id, false).await.unwrap(),
        PublishOutcome::NotDue(_)
    ));
    assert_eq!(h.mock.send_count(), 0);

    assert_eq!(h.page("/").await["setup"]["next"]["action"], "Open preview");
    let preview = h.page(&preview_path).await;
    assert_eq!(preview["held"]["post_id"], post_id);
    assert_eq!(preview["enable_item"]["post_id"], post_id);
    assert!(
        preview["held"]["caption"]
            .as_str()
            .unwrap()
            .contains("#original")
    );
    assert_eq!(h.mock.send_count(), 0);

    let confirm = |csrf| {
        format!(
            "csrf={csrf}&queue_id={}&post_id={post_id}&held=true&target=%40test_channel",
            item.id
        )
    };
    let invalid = h.send(h.post(&preview_path, &confirm("wrong"))).await;
    assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
    h.state
        .db
        .with(|conn| nujijushi::db::posts::set_state(conn, post_id, PostState::Rejected))
        .unwrap();
    let blocked = h.send(h.post(&preview_path, &confirm(&h.ws.csrf))).await;
    assert_eq!(blocked.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        h.state
            .db
            .with(|conn| queue::get(conn, item.id))
            .unwrap()
            .state,
        QueueState::Held
    );
    h.state
        .db
        .with(|conn| nujijushi::db::posts::set_state(conn, post_id, PostState::Approved))
        .unwrap();

    let response = h.send(h.post(&preview_path, &confirm(&h.ws.csrf))).await;
    assert_eq!(response.status(), StatusCode::OK);
    let duplicate = h.send(h.post(&preview_path, &confirm(&h.ws.csrf))).await;
    assert_eq!(duplicate.status(), StatusCode::BAD_REQUEST);
    assert_eq!(h.mock.send_count(), 0, "the web request never sends");
    assert!(matches!(
        publish_channel(&h.state, &channel, false, false)
            .await
            .unwrap(),
        PublishOutcome::Published { .. }
    ));
    assert_eq!(h.mock.send_count(), 1);
    h.state
        .db
        .with(|conn| queue::delete(conn, item.id))
        .unwrap();
    h.state
        .db
        .set_setting(nujijushi::queue::scheduler::TICK_KEY, "stale")
        .unwrap();
    assert!(h.page("/").await["setup"].is_null());
    assert_eq!(h.page("/").await["scheduler"]["stale"], true);
}

#[tokio::test]
async fn setup_links_to_preview_when_only_stopped_channels_have_queued_posts() {
    let h = harness();
    let channel = h.add_channel().await;
    let (post_id, queue_id) = h.queue_a_post("1", &channel).await;
    h.state
        .db
        .with(|conn| {
            nujijushi::db::channels::set_enabled(conn, channel.id, false)?;
            nujijushi::db::channels::set_paused(conn, channel.id, true)
        })
        .unwrap();
    h.state
        .db
        .set_setting(
            nujijushi::queue::scheduler::TICK_KEY,
            &chrono::Utc::now().to_rfc3339(),
        )
        .unwrap();

    assert_eq!(h.page("/").await["setup"]["next"]["action"], "Open preview");
    let path = format!("/channels/{}/preview", channel.id);
    let preview = h.page(&path).await;
    assert_eq!(preview["stopped"], true);
    assert_eq!(preview["enable_item"]["post_id"], post_id);
    assert!(
        preview["items"][0]["caption"]
            .as_str()
            .unwrap()
            .contains("#original")
    );
    let form = format!(
        "csrf={}&queue_id={queue_id}&post_id={post_id}&held=false&target=%40test_channel",
        h.ws.csrf
    );
    assert_eq!(h.send(h.post(&path, &form)).await.status(), StatusCode::OK);
    let stored = h
        .state
        .db
        .with(|conn| nujijushi::db::channels::get(conn, channel.id))
        .unwrap();
    assert!(stored.enabled && !stored.paused);
    assert_eq!(h.mock.send_count(), 0);
    assert!(h.page("/").await["setup"].is_null());
}

#[tokio::test]
async fn posts_per_page_is_bounded_and_preserved_while_paging() {
    let h = harness();
    for n in 1..=51 {
        h.post_only(&n.to_string()).await;
    }
    let defaults = h.page("/posts?per_page=10000").await;
    assert_eq!(ids(&defaults["cards"]).len(), 24);
    let first = h
        .page("/posts?per_page=48&source=pixiv&search=Artwork&setup=true")
        .await;
    assert_eq!(ids(&first["cards"]).len(), 48);
    assert_eq!(first["page_count"], 2);
    let next = first["next_page"].as_str().unwrap();
    assert!(next.contains("search=Artwork&source=pixiv&setup=true&per_page=48&page=2"));
    let second = h.page("/posts?page=999&per_page=48").await;
    assert_eq!(ids(&second["cards"]).len(), 3);
    assert_eq!(second["page_number"], 2);
    assert!(second["next_page"].is_null());
    assert_eq!(ids(&h.page("/posts?per_page=96").await["cards"]).len(), 51);
}

#[tokio::test]
async fn post_page_deletion_requires_confirmation_and_waits_for_an_active_send() {
    use nujijushi::db::{posts, queue};
    use nujijushi::queue::lease;

    let h = harness();
    let channel = h.add_channel().await;
    let (id, queue_id) = h.queue_a_post("65", &channel).await;
    let other = h.post_only("66").await;
    let path = format!("/posts/{id}");
    let confirmation = format!("{path}/delete");
    let view = h.page(&confirmation).await;
    assert_eq!(view["id"], id);
    assert_eq!(view["sending"], false);
    assert_eq!(h.send(h.get(&path)).await.status(), StatusCode::OK);

    let imported = h
        .state
        .db
        .with(|conn| posts::get(conn, id))
        .unwrap()
        .imported_at;
    let form = |csrf: &str, stamp: chrono::DateTime<chrono::Utc>| {
        url::form_urlencoded::Serializer::new(String::new())
            .append_pair("csrf", csrf)
            .append_pair("imported_at", &stamp.to_rfc3339())
            .finish()
    };
    let valid = form(&h.ws.csrf, imported);
    let wrong_csrf = form("wrong", imported);
    assert_eq!(
        h.send(h.post(&confirmation, &wrong_csrf)).await.status(),
        StatusCode::BAD_REQUEST
    );
    let stale = form(&h.ws.csrf, imported - chrono::Duration::seconds(1));
    assert_eq!(
        h.send(h.post(&confirmation, &stale)).await.status(),
        StatusCode::BAD_REQUEST
    );

    assert!(
        lease::acquire(&h.state, queue_id, channel.tg_id)
            .await
            .unwrap()
            .is_some()
    );
    let blocked = h.send(h.post(&confirmation, &valid)).await;
    assert!(Harness::message(&blocked).contains("Wait for the current send"));
    assert_eq!(h.page(&confirmation).await["sending"], true);
    assert_eq!(
        h.state
            .db
            .with(|conn| queue::get(conn, queue_id))
            .unwrap()
            .state,
        QueueState::Sending
    );
    lease::release(&h.state, queue_id).await.unwrap();

    let response = h.send(h.post(&confirmation, &valid)).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(Harness::json(&response)["location"], "/posts");
    assert_eq!(h.send(h.get(&path)).await.status(), StatusCode::NOT_FOUND);
    assert!(h.state.db.with(|conn| queue::get(conn, queue_id)).is_err());
    assert!(h.state.db.with(|conn| posts::get(conn, other)).is_ok());
}

#[tokio::test]
async fn gapped_merge_visibility_and_outgoing_copies_use_the_same_gallery() {
    use nujijushi::db::{media_merges as gallery, posts, queue};
    use nujijushi::jobs::{self, worker::JobWorker};
    use nujijushi::tg::publish::{PublishOutcome, publish_item};

    let h = harness();
    let channel = h.add_channel().await;
    let panels: Vec<_> = (1..=4_u8)
        .map(|n| {
            encode_image(
                image::RgbImage::from_pixel(8, 8, image::Rgb([n, 50, 30])),
                image::ImageFormat::Png,
            )
        })
        .collect();
    let files: Vec<_> = panels
        .iter()
        .map(|bytes| (bytes.as_slice(), "png"))
        .collect();
    let id = archive_test_images(&h.state, "local", "gapped", &files);
    let load = || h.state.db.with(|conn| posts::get(conn, id)).unwrap();
    let version = || {
        h.state
            .db
            .with(|conn| gallery::edit_version(conn, id, &posts::get(conn, id)?.media))
            .unwrap()
    };
    let original = load();
    let ids = [0, 1, 3].map(|index| original.media[index].id);
    let path = format!("/api/v1/posts/{id}/media");
    let mut form = format!(
        "csrf={}&action=merge&gallery_version={}",
        h.ws.csrf,
        version()
    );
    for media in ids {
        form.push_str(&format!("&sel_{media}=on"));
    }
    let response = h.send(h.post(&path, &form)).await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let body: serde_json::Value = serde_json::from_str(&body_text(response).await).unwrap();
    let job = body["job_ids"][0].as_i64().unwrap();
    assert_eq!(JobWorker::new(h.state.clone()).drain().await.unwrap(), 1);
    let status: serde_json::Value = serde_json::from_str(
        &body_text(h.send(h.get(&format!("/api/v1/jobs/{job}/status"))).await).await,
    )
    .unwrap();
    assert_eq!(status["state"], "done");
    let merged = load();
    assert_eq!(merged.media[0].width, Some(24));
    assert_eq!(merged.media[1].blob_hash, original.media[2].blob_hash);
    let merge_id = h
        .state
        .db
        .with(|conn| Ok(gallery::undo_ids(conn, id)?[0].1))
        .unwrap();
    let previous_version = version();
    h.state
        .db
        .with(|conn| gallery::undo(conn, id, merge_id, &previous_version))
        .unwrap();
    assert_eq!(
        load()
            .media
            .iter()
            .map(|item| &item.blob_hash)
            .collect::<Vec<_>>(),
        original
            .media
            .iter()
            .map(|item| &item.blob_hash)
            .collect::<Vec<_>>()
    );

    let queue_id = h
        .state
        .db
        .with(|conn| Ok(queue::enqueue_new(conn, id, channel.id, 0)?.unwrap()))
        .unwrap();
    let before = load();
    let publish_revision = version();
    let set_hidden = |media_id, hidden| {
        let edit = version();
        h.state
            .db
            .with(|conn| gallery::set_hidden(conn, id, media_id, &edit, hidden))
            .unwrap()
    };
    set_hidden(before.media[2].id, true);
    assert!(
        nujijushi::queue::lease::acquire_for_gallery(
            &h.state,
            queue_id,
            channel.tg_id.clone(),
            before.id,
            publish_revision
        )
        .await
        .unwrap()
        .is_none()
    );
    let trimmed = h
        .state
        .db
        .with(|conn| gallery::outgoing_post(conn, id))
        .unwrap();
    assert_eq!(
        trimmed
            .media
            .iter()
            .map(|item| item.ordinal)
            .collect::<Vec<_>>(),
        [0, 1, 3]
    );
    let mirror = nujijushi::storage::plan(&h.state, &trimmed).await.unwrap();
    assert!(
        !mirror
            .files
            .iter()
            .any(|file| file.relative.ends_with("/02.png"))
    );
    let parent = tempfile::tempdir().unwrap();
    let exported = parent.path().join("share");
    assert_eq!(
        nujijushi::storage::share(&h.state, &exported)
            .await
            .unwrap(),
        (1, 0)
    );
    assert!(!exported.join(&mirror.dir).join("02.png").exists());
    assert!(exported.join(mirror.meta_name()).exists());
    assert!(
        matches!(publish_item(&h.state, queue_id, true).await.unwrap(), PublishOutcome::DryRun(plan) if plan.media_count() == 3)
    );
    let mut mirrored = h.state.clone();
    let root = parent.path().join("mirror");
    std::sync::Arc::make_mut(&mut mirrored.cfg).storage.local =
        Some(nujijushi::config::LocalSinkConfig { path: root.clone() });
    assert_eq!(
        nujijushi::storage::enqueue(&mirrored, &[id]).await.unwrap(),
        1
    );
    assert_eq!(nujijushi::storage::drain(&mirrored, 10).await.unwrap(), 1);
    assert!(!root.join(&mirror.dir).join("02.png").exists());
    assert!(root.join(mirror.meta_name()).exists());
    assert!(matches!(
        publish_item(&h.state, queue_id, false).await.unwrap(),
        PublishOutcome::Published { .. }
    ));
    let sent = h.mock.sends();
    assert_eq!(sent.iter().map(|batch| batch.media.len()).sum::<usize>(), 3);
    let hidden_path = h.state.blobs.path_for(&before.media[2].blob_hash, "png");
    assert!(
        sent.iter()
            .flat_map(|batch| &batch.media)
            .all(|media| media.path != hidden_path)
    );

    let rejected = jobs::create_merge_media_job(
        &h.state,
        id,
        before.media[..3].iter().map(|m| m.id).collect(),
        version(),
        None,
    )
    .await;
    assert!(
        rejected
            .unwrap_err()
            .to_string()
            .contains("Restore hidden images")
    );
    set_hidden(before.media[2].id, false);
    let restored = parent.path().join("restored");
    assert_eq!(
        nujijushi::storage::share(&h.state, &restored)
            .await
            .unwrap(),
        (1, 0)
    );
    assert!(restored.join(&mirror.dir).join("02.png").exists());
    assert_eq!(
        h.state
            .db
            .with(|conn| gallery::outgoing_post(conn, id))
            .unwrap()
            .media
            .len(),
        4
    );
}

#[tokio::test]
async fn zip_gallery_visibility_is_reversible_and_keeps_the_source_media() {
    use nujijushi::source::PostFile;
    use serde_json::{Value, json};

    let h = harness();
    let folder = tempfile::tempdir().unwrap();
    let mut post = NormalizedPost::new("pawchive", "zip-gallery");
    let archive_entry = |index, entry| {
        Some(json!({"archive": "pack.zip", "archive_index": index, "entry": entry}).to_string())
    };
    for (ordinal, (red, meta)) in [
        (10, None),
        (10, archive_entry(2, "duplicate.png")),
        (20, archive_entry(2, "panel.png")),
        (30, archive_entry(3, "other.png")),
        (
            40,
            Some(json!({"archive": "old.zip", "entry": "old.png"}).to_string()),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let path = folder.path().join(format!("{ordinal}.png"));
        image::RgbImage::from_pixel(8, 8, image::Rgb([red, 50, 30]))
            .save(&path)
            .unwrap();
        post.files.push(PostFile {
            path,
            is_video: false,
            sensitive: false,
            meta,
        });
    }
    let outcome = nujijushi::jobs::import_posts(&h.state, vec![post], None, None)
        .await
        .unwrap();
    let path = format!("/posts/{}", outcome.post_ids[0]);
    let edit = format!("{path}/media");
    let source = format!("/sources/{}", outcome.source_post_ids[0]);
    let original_source = h.page(&source).await;
    let imported = h.page(&path).await;
    let archives = imported["gallery_archives"].as_array().unwrap();
    assert_eq!(archives.len(), 3);
    let first = archives[0]["id"].as_u64().unwrap();
    let second = archives[1]["id"].as_u64().unwrap();
    assert_ne!(first, second);
    assert_eq!(archives[0]["name"], "pack.zip");
    assert_eq!(archives[1]["name"], "pack.zip");
    assert_eq!(archives[2]["name"], "old.zip");
    assert_eq!(archives[0]["count"], 2);
    let media = &imported["media"];
    assert_eq!(media[0]["hash"], media[1]["hash"]);
    assert_eq!(media[0]["archive_ids"], json!([]));
    assert_eq!(media[1]["archive_ids"], json!([first]));
    assert_eq!(media[3]["archive_ids"], json!([second]));

    let response = h
        .send(h.post(
            &edit,
            &format!(
                "csrf={}&action=merge&gallery_version={}&sel_{}=on&sel_{}=on",
                h.ws.csrf,
                imported["gallery_version"].as_str().unwrap(),
                media[2]["id"],
                media[3]["id"],
            ),
        ))
        .await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    h.run_worker_once().await;
    let merged = h.page(&path).await;
    assert_eq!(merged["media"][2]["archive_ids"], json!([first, second]));
    assert_eq!(merged["outgoing_count"], 4);

    let form = |action: &str, id, page: &Value| {
        format!(
            "csrf={}&action={action}&archive_id={id}&gallery_version={}",
            h.ws.csrf,
            page["gallery_version"].as_str().unwrap()
        )
    };
    let invalid = h
        .send(h.post(&edit, &form("hide_archive", 999, &merged)))
        .await;
    assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
    let hide = h
        .send(h.post(&edit, &form("hide_archive", first, &merged)))
        .await;
    assert_eq!(hide.status(), StatusCode::OK);
    let hidden = h.page(&path).await;
    assert_eq!(hidden["gallery_archives"][0]["hidden_count"], 2);
    assert_eq!(hidden["gallery_archives"][1]["hidden_count"], 0);
    assert_eq!(hidden["media"][0]["hidden"], false);
    assert_eq!(hidden["media"][1]["hidden"], true);
    assert_eq!(hidden["media"][2]["hidden"], true);
    assert_eq!(hidden["outgoing_count"], 2);
    assert_eq!(h.page(&source).await, original_source);
    let stale = h
        .send(h.post(&edit, &form("restore_archive", first, &merged)))
        .await;
    assert_eq!(stale.status(), StatusCode::BAD_REQUEST);

    let hide = h
        .send(h.post(&edit, &form("hide_archive", second, &hidden)))
        .await;
    assert_eq!(hide.status(), StatusCode::OK);
    let both_hidden = h.page(&path).await;
    assert_ne!(both_hidden["gallery_version"], hidden["gallery_version"]);
    assert_eq!(both_hidden["outgoing_count"], 2);
    let restore = h
        .send(h.post(&edit, &form("restore_archive", first, &both_hidden)))
        .await;
    assert_eq!(restore.status(), StatusCode::OK);
    let restored = h.page(&path).await;
    assert_eq!(restored["media"][1]["hidden"], false);
    assert_eq!(restored["media"][2]["hidden"], true);
    let restore = h
        .send(h.post(&edit, &form("restore_archive", second, &restored)))
        .await;
    assert_eq!(restore.status(), StatusCode::OK);
    assert_eq!(h.page(&path).await["outgoing_count"], 4);
}

#[tokio::test]
async fn web_channels_require_a_verified_broadcast_destination_and_posting_rights() {
    use nujijushi::db::channels;
    use nujijushi::tg::{botapi::ChatInfo, transport::AdminStatus};

    let mut h = harness();
    let public = ChatInfo {
        id: -1001234567810,
        title: Some("Public".into()),
        username: Some("mock_public".into()),
        is_channel: true,
        is_private: false,
    };
    let private = ChatInfo {
        id: -1001234567820,
        title: Some("Private channel".into()),
        username: None,
        ..public.clone()
    };
    let group = ChatInfo {
        id: -1001234567830,
        username: Some("mock_group".into()),
        is_channel: false,
        ..public.clone()
    };
    (*h.mock)
        .clone()
        .with_chat(public)
        .with_chat(private)
        .with_chat(group);
    let form = |csrf: &str, alias: &str, target: &str| {
        url::form_urlencoded::Serializer::new(String::new())
            .append_pair("csrf", csrf)
            .append_pair("title", alias)
            .append_pair("alias", alias)
            .append_pair("tg_id", target)
            .append_pair("tz", "Pacific/Chatham")
            .finish()
    };
    let created = |alias, target| form(&h.ws.csrf, alias, target);
    for (alias, target) in [("public", "@mock_public"), ("private", "-1001234567820")] {
        let response = h
            .send(h.post("/api/v1/channels", &created(alias, target)))
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(body_text(response).await.contains("verified and created"));
    }
    let list = || h.state.db.with(|conn| channels::list(conn)).unwrap();
    assert_eq!(list().len(), 2);
    assert!(list().iter().all(|channel| channel.tz == "Pacific/Chatham"));

    for (target, reason) in [
        ("@missing", "could not find this channel"),
        ("@mock_group", "broadcast channel"),
    ] {
        let response = h
            .send(h.post("/api/v1/channels", &created("bad", target)))
            .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert!(body_text(response).await.contains(reason));
    }

    (*h.mock).clone().with_admin(AdminStatus {
        title: None,
        kind: "administrator".into(),
        is_admin: true,
        can_post: false,
    });
    let response = h
        .send(h.post("/api/v1/channels", &created("denied", "@mock_public")))
        .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert!(
        body_text(response)
            .await
            .contains("permission to post messages")
    );
    assert_eq!(list().len(), 2);
    let public_channel = list()
        .into_iter()
        .find(|channel| channel.tg_id == "@mock_public")
        .unwrap();
    let edit = format!("/api/v1/channels/{}/edit", public_channel.id);
    let rejected = h
        .send(h.post(&edit, &created("modified", "-1001234567820")))
        .await;
    assert_eq!(rejected.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        h.state
            .db
            .with(|conn| channels::get(conn, public_channel.id))
            .unwrap(),
        public_channel
    );

    let saved = h
        .send(h.post(&edit, &created("renamed", "@mock_public")))
        .await;
    assert_eq!(saved.status(), StatusCode::OK);

    let timeout_transport = Arc::new(
        (*h.mock)
            .clone()
            .with_chat_delay(std::time::Duration::from_secs(60)),
    );
    h.state.transport = Some(timeout_transport);
    h.ws = WebState::new(h.state.clone()).unwrap();
    let response = h
        .send(h.post(
            "/api/v1/channels",
            &form(&h.ws.csrf, "slow", "@mock_public"),
        ))
        .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert!(
        body_text(response)
            .await
            .contains("did not respond in time")
    );
    assert_eq!(
        h.state.db.with(|conn| channels::list(conn)).unwrap().len(),
        2
    );
}

#[tokio::test]
async fn channel_template_names_are_validated_before_saving() {
    use nujijushi::db::channels;

    let h = harness();
    let form = |csrf: &str, target: &str, template: &str| {
        url::form_urlencoded::Serializer::new(String::new())
            .append_pair("csrf", csrf)
            .append_pair("title", "Template test")
            .append_pair("alias", "template-test")
            .append_pair("tg_id", target)
            .append_pair("template_name", template)
            .finish()
    };

    let response = h
        .send(h.post(
            "/api/v1/channels",
            &form(&h.ws.csrf, "@template_test", "does-not-exist"),
        ))
        .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert!(
        body_text(response)
            .await
            .contains("unknown caption template"),
        "the API must name the bad template"
    );
    assert!(
        h.state
            .db
            .with(|conn| channels::list(conn))
            .unwrap()
            .is_empty(),
        "nothing is saved when the template is invalid"
    );

    let stored = h.add_channel().await;
    let edit = format!("/api/v1/channels/{}/edit", stored.id);
    let response = h
        .send(h.post(&edit, &form(&h.ws.csrf, &stored.tg_id, "does-not-exist")))
        .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        h.state
            .db
            .with(|conn| channels::get(conn, stored.id))
            .unwrap()
            .template_name,
        "default",
        "the stored channel is untouched"
    );
}

#[tokio::test]
async fn channel_shuffle_queue_setting_can_be_enabled_preserved_and_disabled() {
    let h = harness();
    let channel = h.add_channel().await;
    let path = format!("/channels/{}/edit", channel.id);
    let api = format!("/api/v1{path}");
    let form = format!(
        "csrf={}&title=Art&tg_id={}&enabled=true",
        h.ws.csrf, channel.tg_id
    );
    assert_eq!(h.page(&path).await["channel"]["shuffle_queue"], false);

    for (field, expected) in [
        ("&shuffle_queue=true", true),
        ("", true),
        ("&shuffle_queue=false", false),
    ] {
        let response = h.send(h.post(&api, &format!("{form}{field}"))).await;
        assert!(response.status().is_success());
        assert_eq!(h.page(&path).await["channel"]["shuffle_queue"], expected);
        let queue = h.page(&format!("/channels/{}/queue", channel.id)).await;
        assert_eq!(queue["channel"]["shuffle_queue"], expected);
    }
}

#[tokio::test]
async fn channel_adaptive_pacing_setting_can_be_enabled_preserved_and_disabled() {
    let h = harness();
    let channel = h.add_channel().await;
    let path = format!("/channels/{}/edit", channel.id);
    let api = format!("/api/v1{path}");
    let form = format!(
        "csrf={}&title=Art&tg_id={}&enabled=true",
        h.ws.csrf, channel.tg_id
    );
    assert_eq!(h.page(&path).await["channel"]["adaptive_pacing"], false);

    for (field, expected) in [
        ("&adaptive_pacing=true", true),
        ("", true),
        ("&adaptive_pacing=false", false),
    ] {
        let response = h.send(h.post(&api, &format!("{form}{field}"))).await;
        assert!(response.status().is_success());
        assert_eq!(h.page(&path).await["channel"]["adaptive_pacing"], expected);
        let stored = h
            .state
            .db
            .with(|conn| nujijushi::db::channels::get(conn, channel.id))
            .unwrap();
        assert_eq!(stored.adaptive_pacing, expected);
    }
}

#[tokio::test]
async fn channel_balance_queue_and_auto_cover_round_trip_through_views() {
    use nujijushi::db::channels;

    let h = harness();
    let channel = h.add_channel().await;
    let path = format!("/channels/{}/edit", channel.id);
    let api = format!("/api/v1{path}");
    let queue_path = format!("/channels/{}/queue", channel.id);
    let preview_path = format!("/channels/{}/preview", channel.id);
    let form = format!(
        "csrf={}&title=Art&tg_id={}&enabled=true",
        h.ws.csrf, channel.tg_id
    );

    let edit = h.page(&path).await;
    assert_eq!(edit["channel"]["balance_queue"], false);
    assert_eq!(edit["channel"]["auto_cover"], false);
    assert_eq!(h.page(&queue_path).await["channel"]["balance_queue"], false);
    assert_eq!(h.page(&queue_path).await["channel"]["auto_cover"], false);
    assert_eq!(
        h.page(&preview_path).await["channel"]["balance_queue"],
        false
    );
    assert_eq!(h.page(&preview_path).await["channel"]["auto_cover"], false);
    let dashboard = h.page("/").await;
    assert_eq!(dashboard["channels"][0]["balance_queue"], false);
    assert_eq!(dashboard["channels"][0]["auto_cover"], false);

    for (field, balance, cover) in [
        ("&balance_queue=true", true, false),
        ("", true, false),
        ("&auto_cover=true", true, true),
        ("&balance_queue=false", false, true),
        ("&auto_cover=false", false, false),
    ] {
        let response = h.send(h.post(&api, &format!("{form}{field}"))).await;
        assert!(response.status().is_success(), "POST {field}");
        let edit = h.page(&path).await;
        assert_eq!(edit["channel"]["balance_queue"], balance, "edit {field}");
        assert_eq!(edit["channel"]["auto_cover"], cover, "edit {field}");
        let queue = h.page(&queue_path).await;
        assert_eq!(queue["channel"]["balance_queue"], balance, "queue {field}");
        assert_eq!(queue["channel"]["auto_cover"], cover, "queue {field}");
        let preview = h.page(&preview_path).await;
        assert_eq!(
            preview["channel"]["balance_queue"], balance,
            "preview {field}"
        );
        assert_eq!(preview["channel"]["auto_cover"], cover, "preview {field}");
        let dashboard = h.page("/").await;
        assert_eq!(dashboard["channels"][0]["balance_queue"], balance);
        assert_eq!(dashboard["channels"][0]["auto_cover"], cover);
        let stored = h
            .state
            .db
            .with(|conn| channels::get(conn, channel.id))
            .unwrap();
        assert_eq!(stored.balance_queue, balance, "stored {field}");
        assert_eq!(stored.auto_cover, cover, "stored {field}");
    }
}

#[tokio::test]
async fn post_detail_lists_each_channel_delivery_state() {
    let h = harness();
    let channel = h.add_channel().await;
    let (post_id, queue_id) = h.queue_a_post("delivery", &channel).await;

    let page = h.page(&format!("/posts/{post_id}")).await;
    let queues = page["queues"].as_array().expect("queues array");
    assert_eq!(queues.len(), 1);
    assert_eq!(queues[0]["queue_id"], queue_id);
    assert_eq!(queues[0]["channel_id"], channel.id);
    assert_eq!(queues[0]["state"], "queued");
    assert_eq!(queues[0]["state_label"], "Queued");
    assert_eq!(queues[0]["alias"], channel.alias);
    assert!(queues[0]["url"].is_null());
}

#[tokio::test]
async fn the_new_posts_probe_counts_only_newer_matching_posts() {
    let h = harness();
    let first = h.post_only("a").await;
    let second = h.post_only("b").await;

    let response = h
        .send(h.get(&format!("/api/v1/posts/new?after={first}")))
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body: serde_json::Value = serde_json::from_str(&body_text(response).await).unwrap();
    assert_eq!(body["count"], 1, "only the second post is newer");

    let response = h
        .send(h.get(&format!("/api/v1/posts/new?after={second}")))
        .await;
    let body: serde_json::Value = serde_json::from_str(&body_text(response).await).unwrap();
    assert_eq!(body["count"], 0);
}

#[tokio::test]
async fn a_stale_sending_row_is_resolvable_from_the_queue_page() {
    use nujijushi::db::queue;

    let h = harness();
    let channel = h.add_channel().await;
    let (_post_id, queue_id) = h.queue_a_post("stale", &channel).await;
    h.state
        .db
        .call(move |conn| {
            conn.execute(
                "UPDATE queue SET state = 'sending', lease_token = 'dead', lease_at = ?1
                 WHERE id = ?2",
                nujijushi::params![
                    (chrono::Utc::now() - chrono::Duration::hours(1))
                        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                    queue_id
                ],
            )?;
            Ok(())
        })
        .await
        .unwrap();

    let path = format!("/api/v1/channels/{}/queue", channel.id);
    let response = h.send(h.get(&path)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page: serde_json::Value = serde_json::from_str(&body_text(response).await).unwrap();
    let row = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"].as_i64() == Some(queue_id))
        .expect("queue row");
    assert_eq!(row["stale_sending"], true);
    assert_eq!(row["state_label"], "Interrupted send");

    let form = format!(
        "csrf={}&id={queue_id}&channel={}&action=delivered",
        h.ws.csrf, channel.id
    );
    let response = h.send(h.post("/queue/action", &form)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let stored = h
        .state
        .db
        .call(move |conn| queue::get(conn, queue_id))
        .await
        .unwrap();
    assert_eq!(stored.state, QueueState::Sent);
}

#[tokio::test]
async fn unavailable_media_does_not_lock_the_channel_editor() {
    let h = harness_at("/admin");
    let channel = h.add_channel().await;
    let channel_id = channel.id;
    let (missing, missing_queue) = h.queue_a_post("missing-preview-file", &channel).await;
    let missing_media = h
        .state
        .db
        .with(|conn| nujijushi::db::posts::get(conn, missing))
        .unwrap()
        .media
        .remove(0);
    std::fs::remove_file(
        h.state
            .blobs
            .path_for(&missing_media.blob_hash, &missing_media.ext),
    )
    .unwrap();
    let post = NormalizedPost::new("local", "oversized-preview-video");
    let video = h.state.blobs.ingest_bytes(b"video fixture", "mp4").unwrap();
    std::fs::OpenOptions::new()
        .write(true)
        .open(h.state.blobs.path_for(&video.hash, &video.ext))
        .unwrap()
        .set_len(h.state.cfg.telegram_upload_limit() + 1)
        .unwrap();
    let video_queue = h
        .state
        .db
        .with(|conn| {
            let (id, _) = nujijushi::db::posts::upsert(
                conn,
                &post,
                &[NewMedia {
                    blob_hash: video.hash,
                    ext: video.ext,
                    mime: None,
                    width: None,
                    height: None,
                    bytes: video.bytes,
                    is_video: true,
                    poster_hash: None,
                    sensitive: false,
                    meta_json: None,
                }],
            )?;
            Ok(nujijushi::db::queue::enqueue_new(conn, id, channel_id, 0)?.unwrap())
        })
        .unwrap();
    let edit_path = format!("/api/v1/channels/{channel_id}/edit");
    let preview_path = format!("/api/v1/channels/{channel_id}/preview");
    let template_path = format!("/api/v1/channels/{channel_id}/template-preview");
    let editor = h.send(h.bearer(&edit_path, UI_TOKEN, None)).await;
    assert_eq!(
        editor.status(),
        StatusCode::OK,
        "{}",
        Harness::message(&editor)
    );
    let page = Harness::json(&editor);
    assert_eq!(page["channel"]["id"], channel_id);
    assert!(page["sample"].is_null());

    let form = format!("csrf={}&template=Working+preview", h.ws.csrf);
    let template = h
        .send(h.bearer(&template_path, UI_TOKEN, Some(&form)))
        .await;
    assert_eq!(template.status(), StatusCode::OK);
    let template = Harness::json(&template);
    assert!(template["error"].is_null());
    assert_eq!(template["queued"], false);
    assert_eq!(template["caption"], "Working preview");

    let (ready, _) = h.queue_a_post("ready-preview-file", &channel).await;
    let editor = h.send(h.bearer(&edit_path, UI_TOKEN, None)).await;
    assert_eq!(editor.status(), StatusCode::OK);
    assert_eq!(Harness::json(&editor)["sample"]["media"], 1);
    let preview = h.send(h.bearer(&preview_path, UI_TOKEN, None)).await;
    assert_eq!(preview.status(), StatusCode::OK);
    let items = Harness::json(&preview)["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["post_id"], ready);

    for (queue_id, message) in [
        (missing_queue, "storage restore"),
        (video_queue, "upload limit"),
    ] {
        let err = nujijushi::tg::publish::publish_item(&h.state, queue_id, false)
            .await
            .unwrap_err();
        assert!(err.to_string().contains(message), "{err}");
        let queued = h
            .state
            .db
            .with(|conn| nujijushi::db::queue::get(conn, queue_id))
            .unwrap();
        assert_eq!(queued.state, QueueState::Queued);
        assert!(
            queued.last_error.is_none(),
            "preview did not write to the queue"
        );
    }
    assert_eq!(h.mock.send_count(), 0);
}

#[tokio::test]
async fn the_channel_editor_exposes_a_saved_template_error_without_hiding_settings() {
    let h = harness();
    let mut channel = h.add_channel().await;
    h.queue_a_post("saved-template-error", &channel).await;
    channel.template = Some("{% if %}".into());
    h.state
        .db
        .with(|conn| nujijushi::db::channels::update(conn, &channel))
        .unwrap();

    let page = h.page(&format!("/channels/{}/edit", channel.id)).await;
    assert_eq!(page["channel"]["template"], "{% if %}");
    assert!(page["sample"].is_null());
    assert!(
        page["sample_error"]
            .as_str()
            .is_some_and(|error| error.contains("syntax error"))
    );
}

#[tokio::test]
async fn the_channel_editor_previews_unsaved_caption_templates() {
    let h = harness();
    let channel = h.add_channel().await;
    h.queue_a_post("template-preview", &channel).await;

    let form = |template: &str| {
        url::form_urlencoded::Serializer::new(String::new())
            .append_pair("csrf", &h.ws.csrf)
            .append_pair("template", template)
            .append_pair("template_name", "default")
            .finish()
    };
    let path = format!("/channels/{}/template-preview", channel.id);
    let response = h
        .send(h.post(
            &path,
            &form("<b>Live {{ author.name }}</b> / {{ post.id }}"),
        ))
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let preview = Harness::json(&response);
    assert_eq!(preview["error"], serde_json::Value::Null);
    assert!(
        preview["caption"]
            .as_str()
            .unwrap()
            .contains("Live Test Artist"),
        "preview: {preview}"
    );
    assert_eq!(preview["queued"], true);
    assert_eq!(preview["messages"], 1);
    assert!(preview["length"].as_u64().unwrap() > 0);

    let response = h.send(h.post(&path, &form("{% if %}"))).await;
    assert_eq!(response.status(), StatusCode::OK);
    let broken = Harness::json(&response);
    assert!(
        broken["error"]
            .as_str()
            .is_some_and(|error| !error.is_empty()),
        "a broken template must explain itself: {broken}"
    );
}

#[tokio::test]
async fn a_channel_editor_summarizes_sends_and_links_the_messages() {
    use nujijushi::db::queue;

    let h = harness();
    let channel = h.add_channel().await;
    let (first_post, first_queue) = h.queue_a_post("activity-ok", &channel).await;
    let (failed_post, failed_queue) = h.queue_a_post("activity-fail", &channel).await;

    h.state
        .db
        .with(|conn| {
            queue::log_send(
                conn,
                queue::SendRecord {
                    channel_id: channel.id,
                    queue_id: first_queue,
                    post_id: first_post,
                    ok: true,
                    caption: None,
                    message_ids: Some("501"),
                    error: None,
                    destination: Some(queue::DeliveryDestination {
                        target: &channel.tg_id,
                        chat_id: None,
                        username: Some("test_channel"),
                    }),
                },
            )?;
            queue::log_send(
                conn,
                queue::SendRecord {
                    channel_id: channel.id,
                    queue_id: failed_queue,
                    post_id: failed_post,
                    ok: false,
                    caption: None,
                    message_ids: None,
                    error: Some("chat not found"),
                    destination: None,
                },
            )
        })
        .unwrap();

    let page = h.page(&format!("/channels/{}/edit", channel.id)).await;
    let analytics = &page["analytics"];
    assert_eq!(analytics["sent_7d"], 1);
    assert_eq!(analytics["failed_7d"], 1);
    assert_eq!(analytics["sent_30d"], 1);
    assert_eq!(analytics["failed_30d"], 1);
    let sends = analytics["sends"].as_array().unwrap();
    assert_eq!(sends.len(), 2);
    assert_eq!(sends[0]["ok"], false);
    assert_eq!(sends[0]["error"], "chat not found");
    assert_eq!(sends[1]["post_id"], first_post);
    assert_eq!(sends[1]["url"], "https://t.me/test_channel/501");
}

#[tokio::test]
async fn removing_a_channel_cascades_its_queue_and_keeps_the_posts() {
    let h = harness();
    let channel = h.add_channel().await;
    let (post_id, queue_id) = h.queue_a_post("channel-removal", &channel).await;

    let page = h.page(&format!("/channels/{}/delete", channel.id)).await;
    assert_eq!(page["queued"], 1);
    assert_eq!(page["sends"], 0);
    assert_eq!(page["sending"], false);

    let form = format!("csrf={}", h.ws.csrf);
    let response = h
        .send(h.post(&format!("/channels/{}/delete", channel.id), &form))
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(Harness::json(&response)["location"], "/channels");

    assert!(
        h.state
            .db
            .with(|conn| nujijushi::db::channels::list(conn))
            .unwrap()
            .is_empty()
    );
    let queue_gone = h
        .state
        .db
        .with(|conn| nujijushi::db::queue::get(conn, queue_id))
        .is_err();
    assert!(queue_gone);
    assert!(
        h.state
            .db
            .with(|conn| nujijushi::db::posts::get(conn, post_id))
            .is_ok()
    );
}

#[tokio::test]
async fn a_channel_with_a_send_in_flight_cannot_be_removed() {
    let h = harness();
    let channel = h.add_channel().await;
    let (_post_id, queue_id) = h.queue_a_post("channel-sending", &channel).await;
    h.state
        .db
        .with(|conn| {
            conn.execute(
                "UPDATE queue SET state = 'sending' WHERE id = ?1",
                [queue_id],
            )?;
            Ok(())
        })
        .unwrap();

    let form = format!("csrf={}", h.ws.csrf);
    let response = h
        .send(h.post(&format!("/channels/{}/delete", channel.id), &form))
        .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert!(
        h.state
            .db
            .with(|conn| nujijushi::db::channels::get(conn, channel.id))
            .is_ok()
    );
}

#[tokio::test]
async fn queue_status_tracks_worker_and_scheduled_deliveries_for_its_channel() {
    use nujijushi::db::{jobs, queue};
    use nujijushi::jobs::worker::JobWorker;

    let h = harness();
    let channel = h.add_channel().await;
    let (post_id, queue_id) = h.queue_a_post("live", &channel).await;
    let status_path = format!("/api/v1/channels/{}/queue/status", channel.id);
    let status = || async {
        let response = h.send(h.get(&status_path)).await;
        assert_eq!(response.status(), StatusCode::OK);
        serde_json::from_str::<serde_json::Value>(&body_text(response).await).unwrap()
    };
    let first = status().await;
    assert_eq!(first["revision"], status().await["revision"]);
    let publish_url = format!("/channels/{}/queue", channel.id);
    let form = format!("csrf={}&queue_id={queue_id}&back={publish_url}", h.ws.csrf);
    let response = h.send(h.post("/api/v1/publish", &form)).await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let pending = status().await;
    assert_ne!(first["revision"], pending["revision"]);
    assert_eq!(pending["jobs"][0]["state"], "pending");
    assert_eq!(pending["jobs"][0]["queue_id"], queue_id);
    let job_id = pending["jobs"][0]["id"].as_i64().unwrap();
    h.state
        .db
        .with(|conn| jobs::set_state(conn, job_id, "running", None))
        .unwrap();
    assert_eq!(status().await["jobs"][0]["state"], "running");
    h.state
        .db
        .with(|conn| jobs::set_state(conn, job_id, "pending", None))
        .unwrap();
    assert_eq!(JobWorker::new(h.state.clone()).drain().await.unwrap(), 1);
    let sent = status().await;
    assert_eq!(sent["jobs"][0]["state"], "done");
    assert_eq!(sent["latest_attempt"]["state"], "Sent");
    assert_eq!(sent["latest_attempt"]["post_id"], post_id);

    let (next_post, next_queue) = h.queue_a_post("scheduled", &channel).await;
    let fresh = h
        .state
        .db
        .with(|conn| {
            nujijushi::db::channels::set_next_due(conn, channel.id, None)?;
            nujijushi::db::channels::get(conn, channel.id)
        })
        .unwrap();
    let outcome = nujijushi::tg::publish::publish_channel(&h.state, &fresh, false, true)
        .await
        .unwrap();
    assert!(matches!(
        outcome,
        nujijushi::tg::publish::PublishOutcome::Published { .. }
    ));
    let updated = status().await;
    assert_eq!(updated["latest_attempt"]["post_id"], next_post);
    assert_eq!(updated["jobs"].as_array().unwrap().len(), 1);
    assert_ne!(updated["revision"], sent["revision"]);
    let distinct = h
        .state
        .db
        .with(|conn| queue::get(conn, next_queue))
        .unwrap();
    assert_eq!(distinct.state, QueueState::Sent);
}

#[tokio::test]
async fn tag_autocomplete_ranks_visible_prefix_matches_and_skips_existing_tags() {
    use nujijushi::db::{posts, tags};

    let h = harness();
    let first = h.post_only("autocomplete-first").await;
    let second = h.post_only("autocomplete-second").await;
    h.state
        .db
        .with(|conn| {
            let mut post = NormalizedPost::new("pixiv", "autocomplete-first");
            post.tags = vec!["night_sky".into(), "night_snow".into()];
            posts::upsert(conn, &post, &[])?;
            tags::add_manual(
                conn,
                first,
                &["night_sky".into(), "nightxs".into(), "night_sea".into()],
            )?;
            tags::add_manual(conn, second, &["night_sky".into(), "night_stars".into()])?;
            let snow = tags::provenance(conn, first)?
                .into_iter()
                .find(|tag| tag.name == "night_snow")
                .unwrap();
            tags::suppress_source(conn, first, snow.id)?;
            Ok(())
        })
        .unwrap();

    let endpoint = "/api/v1/tags/autocomplete";
    let unauthenticated = Request::get(endpoint).body(Body::empty()).unwrap();
    assert_eq!(
        h.send(unauthenticated).await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(h.page(endpoint).await, serde_json::json!([]));

    let query = format!("{endpoint}?q=%23NiGhT+S");
    assert_eq!(
        h.page(&query).await,
        serde_json::json!([
            {"name": "night_sky", "count": 2},
            {"name": "night_sea", "count": 1},
            {"name": "night_stars", "count": 1}
        ])
    );
    assert_eq!(
        h.page(&format!("{query}&post_id={first}")).await,
        serde_json::json!([{"name": "night_stars", "count": 1}])
    );
}

#[tokio::test]
async fn posts_cursor_filter_and_web_default_follow_archive_state() {
    use nujijushi::db::{channels, posts, queue, tags};
    let h = harness();
    let channel = h.add_channel().await;
    let first = h.post_only("first").await;
    let second = h.post_only("second").await;
    let third = h.post_only("third").await;
    let fourth = h.post_only("fourth").await;
    let private = h.post_only("private").await;
    let history = h.post_only("history").await;
    h.state
        .db
        .with(|conn| {
            // Equal times exercise the ID tiebreaker on both sides of a cursor.
            conn.execute(
                "UPDATE posts SET imported_at = '2025-01-01T00:00:00+00:00'",
                [],
            )?;
            posts::set_state(conn, fourth, PostState::Archived)?;
            posts::set_state(conn, second, PostState::Approved)?;
            let job = queue::enqueue_new(conn, private, channel.id, 0)?.unwrap();
            queue::mark_failed(conn, job, "assigned but failed")?;
            queue::log_send(
                conn,
                queue::SendRecord {
                    channel_id: channel.id,
                    queue_id: job,
                    post_id: history,
                    ok: true,
                    caption: None,
                    message_ids: None,
                    error: None,
                    destination: None,
                },
            )?;
            tags::add_manual(
                conn,
                second,
                &[
                    "rare".into(),
                    "landscape".into(),
                    "water".into(),
                    "fourth_tag".into(),
                ],
            )?;
            Ok(())
        })
        .unwrap();

    let page = h.page("/posts?sent=not_queued").await;
    let shown = ids(&page["cards"]);
    for included in [first, second, third] {
        assert!(shown.contains(&included));
    }
    for excluded in [fourth, private, history] {
        assert!(!shown.contains(&excluded));
    }
    let tagged = h.page("/posts?tag=rare&sent=not_queued").await;
    assert_eq!(tagged["top_tags"][0]["active"], true);
    assert_eq!(tagged["top_tags"][0]["tag"], "rare");
    assert_eq!(tagged["top_tags"][0]["count"], 1);

    let cursor = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("cursor", &format!("2025-01-01T00:00:00+00:00|{third}"))
        .append_pair("sent", "not_queued")
        .finish();
    let batch = h.page(&format!("/api/v1/posts/cards?{cursor}")).await;
    let shown = ids(&batch["cards"]);
    assert!(shown.contains(&first) && shown.contains(&second) && !shown.contains(&third));
    let tags = batch["cards"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|card| card["tags"].as_array().unwrap())
        .map(|tag| tag["name"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert!(tags.contains(&"rare") && tags.contains(&"landscape") && !tags.contains(&"fourth_tag"));

    let form = format!("csrf={}&channel={}", h.ws.csrf, channel.id);
    let response = h.send(h.post("/api/v1/settings", &form)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let reopened = AppState::open((*h.state.cfg).clone(), h.state.transport.clone()).unwrap();
    assert_eq!(
        reopened
            .db
            .with(|conn| { nujijushi::db::web_queue_default(conn, &channels::list(conn)?) })
            .unwrap(),
        Some(channel.id)
    );
    for path in ["/posts".into(), format!("/posts/{second}")] {
        assert_eq!(h.page(&path).await["default_channel"], channel.id);
    }

    h.state
        .db
        .with(|conn| channels::delete(conn, channel.id))
        .unwrap();
    assert!(h.page("/settings").await["default_channel"].is_null());
}

#[tokio::test]
async fn admin_login_uses_a_separate_challenge_and_bootstraps_the_session() {
    assert_admin_login("").await;
}

#[tokio::test]
async fn secure_cookies_and_hardening_headers_are_applied() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("config.toml"),
        format!("[web]\ntoken = \"{UI_TOKEN}\"\nsecure_cookies = true\n"),
    )
    .unwrap();
    let cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
    let state = AppState::open(cfg, None).unwrap();
    let ws = WebState::new(state).unwrap();
    let app = routes::router(ws);

    let response = app
        .clone()
        .oneshot(Request::get("/api/v1/login").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let cookie = response.headers()[header::SET_COOKIE].to_str().unwrap();
    assert!(cookie.contains("; Secure"), "{cookie}");
    assert_eq!(
        response.headers()["x-frame-options"].to_str().unwrap(),
        "DENY"
    );
    assert_eq!(
        response.headers()["x-content-type-options"]
            .to_str()
            .unwrap(),
        "nosniff"
    );
    assert!(
        response.headers()["content-security-policy"]
            .to_str()
            .unwrap()
            .contains("frame-ancestors 'none'")
    );

    let response = app
        .oneshot(Request::get("/healthz").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(
        response.headers()["x-frame-options"].to_str().unwrap(),
        "DENY"
    );
}

#[tokio::test]
async fn the_prefixed_admin_serves_metrics_and_scopes_auth_and_redirects() {
    let prefix = "/tools/archive";
    assert_admin_login(prefix).await;

    let h = harness_at(prefix);
    for (path, expected) in [
        ("/metrics", StatusCode::NOT_FOUND),
        ("/tools/archives/metrics", StatusCode::NOT_FOUND),
        ("/tools/archive/metrics", StatusCode::OK),
    ] {
        let response = h
            .send(Request::get(path).body(Body::empty()).unwrap())
            .await;
        assert_eq!(response.status(), expected, "{path}");
    }
    let protected = h
        .send(
            Request::get(format!("{prefix}/api/status?sample=1"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(protected.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        protected.headers()[header::LOCATION],
        "/tools/archive/login?next=%2Fapi%2Fstatus%3Fsample%3D1"
    );
}

async fn assert_admin_login(prefix: &str) {
    let h = harness_at(prefix);
    let request = |path, form: Option<String>, cookie: Option<&str>| {
        let mut builder = Request::builder()
            .uri(format!("{prefix}{path}"))
            .method(if form.is_some() { "POST" } else { "GET" });
        if let Some(cookie) = cookie {
            builder = builder.header(header::COOKIE, cookie);
        }
        if form.is_some() {
            builder = builder.header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        }
        builder.body(Body::from(form.unwrap_or_default())).unwrap()
    };

    let challenge = h.send(request("/api/v1/login", None, None)).await;
    assert_eq!(challenge.headers()[header::CACHE_CONTROL], "no-store");
    let csrf = Harness::json(&challenge)["csrf"].as_str().unwrap();
    assert_ne!(csrf, h.ws.csrf);
    let cookie = challenge.headers()[header::SET_COOKIE].to_str().unwrap();
    assert!(cookie.contains("HttpOnly; SameSite=Strict"));
    assert!(cookie.contains(&format!("Path={prefix}/api/v1/login;")));
    let cookie = cookie.split(';').next().unwrap();
    let form = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("csrf", csrf)
        .append_pair("token", UI_TOKEN)
        .append_pair("next", "/posts?nsfw=no")
        .finish();
    let denied = h
        .send(request("/api/v1/login", Some(form.clone()), None))
        .await;
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    let login = h
        .send(request("/api/v1/login", Some(form), Some(cookie)))
        .await;
    assert_eq!(login.status(), StatusCode::OK);
    assert_eq!(Harness::json(&login)["location"], "/posts?nsfw=no");
    let session_path = if prefix.is_empty() { "/" } else { prefix };
    let cookies: Vec<_> = login
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|value| value.to_str().unwrap())
        .collect();
    assert!(cookies[0].contains(&format!("Path={session_path};")));
    assert!(cookies[1].contains(&format!("Path={prefix}/api/v1/login;")));
    assert!(cookies[1].ends_with("Max-Age=0"));
    let session_cookie = cookies[0].split(';').next().unwrap();
    let session = h
        .send(request("/api/v1/session", None, Some(session_cookie)))
        .await;
    assert_eq!(Harness::json(&session)["csrf"], h.ws.csrf);
    let logout = h
        .send(request(
            "/api/v1/logout",
            Some(format!("csrf={}", h.ws.csrf)),
            Some(session_cookie),
        ))
        .await;
    assert_eq!(logout.status(), StatusCode::OK);
    let cookie = logout.headers()[header::SET_COOKIE].to_str().unwrap();
    assert!(cookie.contains(&format!("Path={session_path};")));
    assert!(cookie.ends_with("Max-Age=0"));
    let expired = h.send(request("/api/v1/session", None, None)).await;
    assert_eq!(expired.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(expired.headers()[header::CACHE_CONTROL], "no-store");
}

#[tokio::test]
async fn owner_session_reports_full_permissions_and_keeps_admin_user_access() {
    let h = harness();
    let response = h.send(h.get("/session")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let session = Harness::json(&response).clone();
    assert_eq!(session["csrf"], h.ws.csrf);
    assert_eq!(session["principal"]["label"], "Owner");
    assert_eq!(session["principal"]["owner"], true);
    let expected: Vec<&str> = Permission::ALL.iter().map(|p| p.as_str()).collect();
    assert_eq!(
        session["principal"]["permissions"],
        serde_json::json!(expected)
    );
    let users = h.send(h.get("/users")).await;
    assert_eq!(users.status(), StatusCode::OK);
    assert!(Harness::json(&users)["users"].is_array());
}

#[tokio::test]
async fn named_admin_login_scopes_reads_and_writes_by_permission() {
    let h = harness();
    let (principal_id, token) = h.create_admin("Curator", "view,curate").await;
    assert_eq!(token.len(), 64);
    assert!(token.chars().all(|c| c.is_ascii_hexdigit()));
    let cookie = h.login(&token).await;
    assert_ne!(cookie, format!("{}={}", auth::COOKIE, h.ws.session));
    let session = h.session_json(&cookie).await;
    assert_eq!(session["principal"]["label"], "Curator");
    assert_eq!(session["principal"]["owner"], false);
    assert_eq!(
        session["principal"]["permissions"],
        serde_json::json!(["view", "curate"])
    );
    let csrf = session["csrf"].as_str().unwrap().to_string();
    assert_ne!(csrf, h.ws.csrf);

    let post_id = h.post_only("scoped-curator").await;
    assert_eq!(
        h.send(h.get_as("/dashboard", &cookie)).await.status(),
        StatusCode::OK
    );
    let edit = h
        .send(h.post_as(
            &format!("/posts/{post_id}"),
            &cookie,
            &format!("csrf={csrf}&notes=reviewed"),
        ))
        .await;
    assert_eq!(edit.status(), StatusCode::OK);
    let stored = h
        .state
        .db
        .with(|conn| nujijushi::db::posts::get(conn, post_id))
        .unwrap();
    assert_eq!(stored.notes.as_deref(), Some("reviewed"));

    for (path, body) in [
        ("/import", format!("csrf={csrf}&targets=%2Ftmp%2Fscoped")),
        ("/settings", format!("csrf={csrf}")),
        ("/storage/drain", format!("csrf={csrf}")),
        ("/publish", format!("csrf={csrf}")),
        (
            "/channels",
            format!("csrf={csrf}&title=Blocked&tg_id=%40blocked"),
        ),
        ("/queue/action", format!("csrf={csrf}&id=1&action=pin")),
    ] {
        let denied = h.send(h.post_as(path, &cookie, &body)).await;
        assert_eq!(denied.status(), StatusCode::FORBIDDEN, "{path}");
        assert_eq!(denied.headers()[header::CACHE_CONTROL], "no-store");
        assert!(
            Harness::json(&denied)["error"]
                .as_str()
                .is_some_and(|message| !message.is_empty()),
            "{path}"
        );
    }
    assert!(h.jobs().await.is_empty());

    let users = h.send(h.get_as("/users", &cookie)).await;
    assert_eq!(users.status(), StatusCode::FORBIDDEN);
    assert!(Harness::json(&users)["error"].as_str().is_some());
    let access = h.send(h.get_as("/access", &cookie)).await;
    assert_eq!(access.status(), StatusCode::FORBIDDEN);

    let bad = h
        .send(h.post_as(
            &format!("/posts/{post_id}"),
            &cookie,
            "csrf=wrong&notes=bad",
        ))
        .await;
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);
    let stored = h
        .state
        .db
        .with(|conn| nujijushi::db::posts::get(conn, post_id))
        .unwrap();
    assert_eq!(stored.notes.as_deref(), Some("reviewed"));

    let (_, empty_token) = h.create_admin("No access", "").await;
    let empty_cookie = h.login(&empty_token).await;
    let empty_session = h.session_json(&empty_cookie).await;
    assert_eq!(
        empty_session["principal"]["permissions"],
        serde_json::json!([])
    );
    assert_eq!(
        h.send(h.get_as("/dashboard", &empty_cookie)).await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        h.send(h.get_as("/session", &empty_cookie)).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        h.state
            .db
            .with(|conn| principals::get(conn, principal_id))
            .unwrap()
            .unwrap()
            .label,
        "Curator"
    );
}

#[tokio::test]
async fn named_admin_permissions_gate_each_mutation_area() {
    let h = harness();
    let channel = h.add_channel().await;
    let (_, queue_id) = h.queue_a_post("queue-permission", &channel).await;
    let post_id = h.post_only("curate-permission").await;

    for permission in Permission::ALL {
        let name = permission.as_str();
        let (_, token) = h.create_admin(&format!("Only {name}"), name).await;
        let cookie = h.login(&token).await;
        let session = h.session_json(&cookie).await;
        assert_eq!(
            session["principal"]["permissions"],
            serde_json::json!([name])
        );
        assert_eq!(session["principal"]["owner"], false);
        let csrf = session["csrf"].as_str().unwrap().to_string();
        let (allowed, expected) = match name {
            "view" => (
                h.send(h.get_as("/dashboard", &cookie)).await,
                StatusCode::OK,
            ),
            "import" => (
                h.send(h.post_as(
                    "/import",
                    &cookie,
                    &format!("csrf={csrf}&targets=%2Ftmp%2Fpermission-import"),
                ))
                .await,
                StatusCode::ACCEPTED,
            ),
            "curate" => (
                h.send(h.post_as(
                    &format!("/posts/{post_id}"),
                    &cookie,
                    &format!("csrf={csrf}&notes=curated-by-{name}"),
                ))
                .await,
                StatusCode::OK,
            ),
            "queue" => (
                h.send(h.post_as(
                    "/queue/action",
                    &cookie,
                    &format!("csrf={csrf}&id={queue_id}&action=pin"),
                ))
                .await,
                StatusCode::OK,
            ),
            "publish" => (
                h.send(h.post_as("/publish", &cookie, &format!("csrf={csrf}")))
                    .await,
                StatusCode::OK,
            ),
            "channels" => (
                h.send(h.post_as(
                    &format!("/channels/{}/schedule", channel.id),
                    &cookie,
                    &format!("csrf={csrf}&action=pause"),
                ))
                .await,
                StatusCode::OK,
            ),
            "storage" => (
                h.send(h.post_as("/storage/drain", &cookie, &format!("csrf={csrf}")))
                    .await,
                StatusCode::ACCEPTED,
            ),
            "settings" => (
                h.send(h.post_as("/settings", &cookie, &format!("csrf={csrf}")))
                    .await,
                StatusCode::OK,
            ),
            other => panic!("unhandled permission {other}"),
        };
        assert_eq!(
            allowed.status(),
            expected,
            "{name} should allow its own area"
        );
        if name != "view" {
            let read = h.send(h.get_as("/dashboard", &cookie)).await;
            assert_eq!(read.status(), StatusCode::FORBIDDEN, "{name} without view");
        }
        let denied_path = if name == "settings" {
            "/import"
        } else {
            "/settings"
        };
        let denied = h
            .send(h.post_as(denied_path, &cookie, &format!("csrf={csrf}")))
            .await;
        assert_eq!(
            denied.status(),
            StatusCode::FORBIDDEN,
            "{name} should be denied {denied_path}"
        );
        assert!(Harness::json(&denied)["error"].as_str().is_some());
    }
}

#[tokio::test]
async fn csrf_is_bound_to_the_named_identity_and_session() {
    let h = harness();
    let (_, token_a) = h.create_admin("Admin A", "view,curate").await;
    let (_, token_b) = h.create_admin("Admin B", "view,curate").await;
    let cookie_a = h.login(&token_a).await;
    let cookie_b = h.login(&token_b).await;
    let csrf_a = h.session_json(&cookie_a).await["csrf"]
        .as_str()
        .unwrap()
        .to_string();
    let csrf_b = h.session_json(&cookie_b).await["csrf"]
        .as_str()
        .unwrap()
        .to_string();
    assert_ne!(csrf_a, csrf_b);
    assert_ne!(csrf_a, h.ws.csrf);
    let second_session = h.login(&token_a).await;
    let second_csrf = h.session_json(&second_session).await["csrf"]
        .as_str()
        .unwrap()
        .to_string();
    assert_ne!(
        csrf_a, second_csrf,
        "each named cookie session has its own CSRF value"
    );
    let post_id = h.post_only("csrf-bound").await;
    let action = format!("/posts/{post_id}");
    for (cookie, csrf) in [
        (&cookie_b, csrf_a.as_str()),
        (&second_session, csrf_a.as_str()),
        (&cookie_b, h.ws.csrf.as_str()),
        (&cookie_a, csrf_b.as_str()),
    ] {
        let denied = h
            .send(h.post_as(&action, cookie, &format!("csrf={csrf}&notes=wrong")))
            .await;
        assert_eq!(denied.status(), StatusCode::BAD_REQUEST);
    }
    let stored = h
        .state
        .db
        .with(|conn| nujijushi::db::posts::get(conn, post_id))
        .unwrap();
    assert_eq!(stored.notes, None);
    let allowed = h
        .send(h.post_as(&action, &cookie_b, &format!("csrf={csrf_b}&notes=right")))
        .await;
    assert_eq!(allowed.status(), StatusCode::OK);
    let stored = h
        .state
        .db
        .with(|conn| nujijushi::db::posts::get(conn, post_id))
        .unwrap();
    assert_eq!(stored.notes.as_deref(), Some("right"));
}

#[tokio::test]
async fn revoking_a_session_or_disabling_a_named_admin_invalidates_access_immediately() {
    let h = harness();
    let (principal_id, token) = h.create_admin("Sessioned", "view").await;
    let cookie_one = h.login(&token).await;
    let cookie_two = h.login(&token).await;
    let csrf_one = h.session_json(&cookie_one).await["csrf"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        h.send(h.get_as("/dashboard", &cookie_one)).await.status(),
        StatusCode::OK
    );
    let logout = h
        .send(h.post_as("/logout", &cookie_one, &format!("csrf={csrf_one}")))
        .await;
    assert_eq!(logout.status(), StatusCode::OK);
    let replayed = h.send(h.get_as("/dashboard", &cookie_one)).await;
    assert_eq!(replayed.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(replayed.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(
        h.send(h.get_as("/dashboard", &cookie_two)).await.status(),
        StatusCode::OK
    );
    h.state
        .db
        .with(|conn| principals::revoke_sessions(conn, principal_id))
        .unwrap();
    assert_eq!(
        h.send(h.get_as("/dashboard", &cookie_two)).await.status(),
        StatusCode::UNAUTHORIZED
    );

    let cookie_three = h.login(&token).await;
    assert_eq!(
        h.send(h.get_as("/dashboard", &cookie_three)).await.status(),
        StatusCode::OK
    );
    h.state
        .db
        .with(|conn| principals::disable(conn, principal_id))
        .unwrap();
    assert_eq!(
        h.send(h.get_as("/dashboard", &cookie_three)).await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        h.send(h.bearer("/api/v1/session", &token, None))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(h.login_attempt(&token).await.0, StatusCode::UNAUTHORIZED);

    h.state
        .db
        .with(|conn| principals::enable(conn, principal_id))
        .unwrap();
    assert_eq!(
        h.send(h.get_as("/dashboard", &cookie_three)).await.status(),
        StatusCode::UNAUTHORIZED,
        "a disabled account's old sessions do not return after enabling it"
    );
    assert_eq!(
        h.send(h.bearer("/api/v1/session", &token, None))
            .await
            .status(),
        StatusCode::OK
    );
    let cookie_four = h.login(&token).await;
    assert_eq!(
        h.send(h.get_as("/dashboard", &cookie_four)).await.status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn named_bearer_tokens_define_their_own_csrf_and_scopes() {
    let h = harness();
    let (_, token) = h.create_admin("Bearer admin", "view,curate").await;
    let post_id = h.post_only("bearer-curate").await;
    let session = h.send(h.bearer("/api/v1/session", &token, None)).await;
    assert_eq!(session.status(), StatusCode::OK);
    assert!(session.headers().get(header::SET_COOKIE).is_none());
    let body = Harness::json(&session).clone();
    assert_eq!(body["principal"]["label"], "Bearer admin");
    assert_eq!(body["principal"]["owner"], false);
    assert_eq!(
        body["principal"]["permissions"],
        serde_json::json!(["view", "curate"])
    );
    let csrf = body["csrf"].as_str().unwrap().to_string();
    assert_ne!(csrf, h.ws.csrf);
    let repeated = h.send(h.bearer("/api/v1/session", &token, None)).await;
    assert_eq!(Harness::json(&repeated)["csrf"], csrf);

    let allowed = h
        .send(h.bearer(
            &format!("/api/v1/posts/{post_id}"),
            &token,
            Some(&format!("csrf={csrf}&notes=bearer")),
        ))
        .await;
    assert_eq!(allowed.status(), StatusCode::OK);
    let stored = h
        .state
        .db
        .with(|conn| nujijushi::db::posts::get(conn, post_id))
        .unwrap();
    assert_eq!(stored.notes.as_deref(), Some("bearer"));
    let wrong = h
        .send(h.bearer(
            &format!("/api/v1/posts/{post_id}"),
            &token,
            Some("csrf=wrong&notes=bad"),
        ))
        .await;
    assert_eq!(wrong.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        h.send(h.bearer("/api/v1/session", "not-a-token", None))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );

    let (_, import_token) = h.create_admin("Only import bearer", "import").await;
    let import_session = h
        .send(h.bearer("/api/v1/session", &import_token, None))
        .await;
    assert_eq!(import_session.status(), StatusCode::OK);
    let import_csrf = Harness::json(&import_session)["csrf"]
        .as_str()
        .unwrap()
        .to_string();
    let denied = h
        .send(h.bearer("/api/v1/dashboard", &import_token, None))
        .await;
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    assert!(Harness::json(&denied)["error"].as_str().is_some());
    let imported = h
        .send(h.bearer(
            "/api/v1/import",
            &import_token,
            Some(&format!(
                "csrf={import_csrf}&targets=%2Ftmp%2Fbearer-import"
            )),
        ))
        .await;
    assert_eq!(imported.status(), StatusCode::ACCEPTED);
}

#[tokio::test]
async fn unauthenticated_api_requests_return_401_json() {
    let h = harness();
    for request in [
        Request::get(api_path("/session"))
            .body(Body::empty())
            .unwrap(),
        Request::get(api_path("/dashboard"))
            .body(Body::empty())
            .unwrap(),
        Request::post(api_path("/posts"))
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from("csrf=anything"))
            .unwrap(),
    ] {
        let response = h.send(request).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert!(Harness::json(&response)["error"].as_str().is_some());
    }
    let wrong = h
        .send(h.bearer("/api/v1/session", "wrong-token", None))
        .await;
    assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);
    assert!(Harness::json(&wrong)["error"].as_str().is_some());
}

#[tokio::test]
async fn limited_admin_pages_return_html_403_and_owner_management_is_owner_only() {
    let h = harness();
    let (_, view_token) = h.create_admin("Viewer", "view").await;
    let view_cookie = h.login(&view_token).await;
    let csrf = h.session_json(&view_cookie).await["csrf"]
        .as_str()
        .unwrap()
        .to_string();
    let denied_page = h
        .send(
            Request::get("/users")
                .header(header::COOKIE, &view_cookie)
                .header(header::ACCEPT, "text/html")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(denied_page.status(), StatusCode::FORBIDDEN);
    assert!(
        denied_page.headers()[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/html")
    );
    assert_eq!(denied_page.headers()[header::CACHE_CONTROL], "no-store");
    let html = body_text(denied_page).await;
    assert!(html.contains("403 Forbidden"), "{html}");
    assert!(html.contains("owner"), "{html}");

    let all_token = Permissions::ALL.to_string();
    let (_, all_token) = h.create_admin("All permissions", &all_token).await;
    let all_cookie = h.login(&all_token).await;
    let all_csrf = h.session_json(&all_cookie).await["csrf"]
        .as_str()
        .unwrap()
        .to_string();
    for response in [
        h.send(h.get_as("/users", &all_cookie)).await,
        h.send(h.post_as(
            "/users",
            &all_cookie,
            &format!("csrf={all_csrf}&tg_id=1&role=admin"),
        ))
        .await,
        h.send(h.get_as("/access", &all_cookie)).await,
        h.send(h.post_as("/access", &all_cookie, &format!("csrf={all_csrf}")))
            .await,
    ] {
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert!(Harness::json(&response)["error"].as_str().is_some());
    }
    let planned = h
        .send(h.post_as(
            "/posts/1/rating-suggestion",
            &view_cookie,
            &format!("csrf={csrf}"),
        ))
        .await;
    assert_eq!(planned.status(), StatusCode::FORBIDDEN);
    let page = h
        .send(
            Request::get("/posts")
                .header(header::COOKIE, &view_cookie)
                .header(header::ACCEPT, "text/html")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_ne!(page.status(), StatusCode::FORBIDDEN);
    let owner_users = h.send(h.get("/users")).await;
    assert_eq!(owner_users.status(), StatusCode::OK);
}

#[tokio::test]
async fn owner_access_api_creates_lists_and_revokes_named_admins() {
    let h = harness();
    let form = |pairs: &[(&str, &str)]| {
        let mut serializer = url::form_urlencoded::Serializer::new(String::new());
        serializer.append_pair("csrf", &h.ws.csrf);
        for (key, value) in pairs {
            serializer.append_pair(key, value);
        }
        serializer.finish()
    };
    let created = h
        .send(h.post(
            "/access",
            &form(&[
                ("action", "create"),
                ("label", "Editor"),
                ("permissions", "view,curate"),
            ]),
        ))
        .await;
    assert_eq!(created.status(), StatusCode::OK);
    assert_eq!(created.headers()[header::CACHE_CONTROL], "no-store");
    let created = Harness::json(&created).clone();
    let id = created["principal"]["id"].as_i64().unwrap();
    let token = created["token"].as_str().unwrap().to_string();
    assert_eq!(token.len(), 64);
    assert!(token.chars().all(|c| c.is_ascii_hexdigit()));
    assert_eq!(created["principal"]["label"], "Editor");
    assert_eq!(
        created["principal"]["permissions"],
        serde_json::json!(["view", "curate"])
    );
    assert_eq!(created["principal"]["disabled"], false);
    assert_eq!(created["principal"]["active_sessions"], 0);
    assert!(created["principal"]["last_used_at"].is_null());
    assert!(created["principal"]["created_at"].as_str().is_some());
    assert_eq!(created["location"], "/access");

    let listed = h.send(h.get("/access")).await;
    assert_eq!(listed.status(), StatusCode::OK);
    let page = Harness::json(&listed).clone();
    let rows = page["principals"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"], id);
    assert_eq!(rows[0]["label"], "Editor");
    assert!(rows[0].get("token").is_none());
    assert!(rows[0].get("token_hash").is_none());
    assert!(!page.to_string().contains(&token));
    assert_eq!(rows[0]["active_sessions"], 0);

    // Checkbox-style permission keys are accepted too, and bad input is rejected.
    let watcher = h
        .send(h.post(
            "/access",
            &form(&[
                ("action", "create"),
                ("label", "Watcher"),
                ("perm_view", "on"),
                ("perm_settings", "on"),
            ]),
        ))
        .await;
    assert_eq!(watcher.status(), StatusCode::OK);
    assert_eq!(
        Harness::json(&watcher)["principal"]["permissions"],
        serde_json::json!(["view", "settings"])
    );
    for body in [
        form(&[("action", "create"), ("label", " ")]),
        form(&[
            ("action", "create"),
            ("label", "Bad"),
            ("permissions", "view,unknown"),
        ]),
        format!(
            "csrf=wrong&{}",
            url::form_urlencoded::Serializer::new(String::new())
                .append_pair("action", "create")
                .append_pair("label", "Bad csrf")
                .append_pair("permissions", "view")
                .finish()
        ),
        form(&[("action", "mystery"), ("id", &id.to_string())]),
        form(&[("action", "disable")]),
    ] {
        let rejected = h.send(h.post("/access", &body)).await;
        assert_eq!(rejected.status(), StatusCode::BAD_REQUEST, "{body}");
    }
    let missing = h
        .send(h.post("/access", &form(&[("action", "disable"), ("id", "9999")])))
        .await;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    assert!(Harness::json(&missing)["error"].as_str().is_some());

    let owner_page = h.send(h.get("/access")).await;
    let owner_rows = Harness::json(&owner_page)["principals"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(owner_rows.len(), 2);
    assert!(owner_rows.iter().all(|row| row["label"] != "Owner"));

    let cookie_one = h.login(&token).await;
    let cookie_two = h.login(&token).await;
    let session = h.session_json(&cookie_one).await;
    assert_eq!(session["principal"]["label"], "Editor");
    assert_eq!(session["principal"]["owner"], false);
    assert_eq!(
        session["principal"]["permissions"],
        serde_json::json!(["view", "curate"])
    );
    let csrf = session["csrf"].as_str().unwrap();
    let denied_get = h.send(h.get_as("/access", &cookie_one)).await;
    assert_eq!(denied_get.status(), StatusCode::FORBIDDEN);
    let denied_post = h
        .send(h.post_as(
            "/access",
            &cookie_one,
            &format!("csrf={csrf}&action=disable&id={id}"),
        ))
        .await;
    assert_eq!(denied_post.status(), StatusCode::FORBIDDEN);
    let after_login = h.send(h.get("/access")).await;
    let editor = Harness::json(&after_login)["principals"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == id)
        .unwrap()
        .clone();
    assert_eq!(editor["active_sessions"], 2);
    assert!(editor["last_used_at"].as_str().is_some());

    let revoked = h
        .send(h.post(
            "/access",
            &form(&[("action", "revoke"), ("id", &id.to_string())]),
        ))
        .await;
    assert_eq!(revoked.status(), StatusCode::OK);
    assert!(Harness::message(&revoked).contains('2'));
    for cookie in [&cookie_one, &cookie_two] {
        assert_eq!(
            h.send(h.get_as("/dashboard", cookie)).await.status(),
            StatusCode::UNAUTHORIZED
        );
    }
    let cookie_three = h.login(&token).await;
    assert_eq!(
        h.send(h.get_as("/dashboard", &cookie_three)).await.status(),
        StatusCode::OK
    );

    let disabled = h
        .send(h.post(
            "/access",
            &form(&[("action", "disable"), ("id", &id.to_string())]),
        ))
        .await;
    assert_eq!(disabled.status(), StatusCode::OK);
    assert_eq!(
        h.send(h.get_as("/dashboard", &cookie_three)).await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(h.login_attempt(&token).await.0, StatusCode::UNAUTHORIZED);
    let list_disabled = h.send(h.get("/access")).await;
    let editor = Harness::json(&list_disabled)["principals"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == id)
        .unwrap()
        .clone();
    assert_eq!(editor["disabled"], true);
    assert_eq!(editor["active_sessions"], 0);

    let enabled = h
        .send(h.post(
            "/access",
            &form(&[("action", "enable"), ("id", &id.to_string())]),
        ))
        .await;
    assert_eq!(enabled.status(), StatusCode::OK);
    let cookie_four = h.login(&token).await;
    assert_eq!(
        h.send(h.get_as("/dashboard", &cookie_four)).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        h.send(h.get_as("/dashboard", &cookie_three)).await.status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn thumbnails_are_cached_privately_and_revalidate_the_webp() {
    let h = harness();
    let bytes = encode_image(artwork(), image::ImageFormat::Png);
    let blob = h.state.blobs.ingest_bytes(&bytes, "png").unwrap();
    let path = format!("/thumb/{}", blob.hash);
    let request = |condition: Option<&str>, authenticated| {
        let mut builder = Request::get(&path);
        if authenticated {
            builder = builder.header(header::COOKIE, format!("{}={}", auth::COOKIE, h.ws.session));
        }
        if let Some(condition) = condition {
            builder = builder.header(header::IF_NONE_MATCH, condition);
        }
        builder.body(Body::empty()).unwrap()
    };

    let missing = h.send(request(None, true)).await;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    assert_eq!(missing.headers()[header::CACHE_CONTROL], "no-store");
    let file = h
        .state
        .blobs
        .write_thumb(&blob.hash, &bytes, 64)
        .unwrap()
        .unwrap();
    let first = h.send(request(None, true)).await;
    assert_eq!(first.status(), StatusCode::OK);
    assert_eq!(first.headers()[header::CONTENT_TYPE], "image/webp");
    assert_eq!(
        first.headers()[header::CACHE_CONTROL],
        "private, max-age=86400"
    );
    assert_eq!(first.headers()[header::VARY], "Cookie");
    let tag = first.headers()[header::ETAG].to_str().unwrap().to_owned();

    let denied = h.send(request(Some(&tag), false)).await;
    assert_eq!(denied.status(), StatusCode::SEE_OTHER);
    assert_eq!(denied.headers()[header::CACHE_CONTROL], "no-store");
    assert!(!denied.headers().contains_key(header::ETAG));

    let weak_list = format!("\"other,tag\", W/{tag}");
    for condition in [&tag, &weak_list, "*"] {
        let cached = h.send(request(Some(condition), true)).await;
        assert_eq!(cached.status(), StatusCode::NOT_MODIFIED);
        assert_eq!(
            cached.headers()[header::CACHE_CONTROL],
            "private, max-age=86400"
        );
        assert_eq!(cached.headers()[header::VARY], "Cookie");
        assert_eq!(cached.headers()[header::ETAG], tag);
        assert!(body_text(cached).await.is_empty());
    }

    // Regenerating a rendition can change its bytes without changing the source hash.
    std::fs::remove_file(file).unwrap();
    h.state
        .blobs
        .write_thumb(&blob.hash, &bytes, 32)
        .unwrap()
        .unwrap();
    let regenerated = h.send(request(Some(&tag), true)).await;
    assert_eq!(regenerated.status(), StatusCode::OK);
    assert_ne!(regenerated.headers()[header::ETAG], tag);
}

// ---------------------------------------------------------------- mobile app

const TEST_BOT_TOKEN: &str = "1:test";

fn url_form(pairs: &[(&str, &str)]) -> String {
    let mut form = url::form_urlencoded::Serializer::new(String::new());
    for (key, value) in pairs {
        form.append_pair(key, value);
    }
    form.finish()
}

fn test_init_data(user_id: i64, auth_date: i64) -> String {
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
        TEST_BOT_TOKEN.as_bytes(),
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
    url_form(&[
        ("auth_date", &auth_date.to_string()),
        ("query_id", "AAHtest"),
        ("user", fields.get("user").unwrap()),
        ("hash", &hash),
    ])
}

#[tokio::test]
async fn mobile_app_signs_in_a_telegram_admin_without_cookies() {
    let h = harness();
    let now = chrono::Utc::now().timestamp();
    let init_data = test_init_data(1, now);
    let response = h
        .send(h.post("/app/session", &url_form(&[("init_data", &init_data)])))
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let session = Harness::json(&response).clone();
    let token = session["token"].as_str().unwrap();
    assert_eq!(session["csrf"].as_str(), Some(h.ws.csrf.as_str()));
    assert_eq!(session["user"]["id"].as_i64(), Some(1));
    assert_eq!(session["role"], "admin");
    let ticket = session["media_ticket"].as_str().unwrap();
    assert!(!ticket.is_empty());

    let authorized = h.send(h.bearer("/api/v1/session", token, None)).await;
    assert_eq!(authorized.status(), StatusCode::OK);
    let dashboard = h.send(h.bearer("/api/v1/dashboard", token, None)).await;
    assert_eq!(dashboard.status(), StatusCode::OK);

    // A bearer credential still has to include the CSRF field on writes.
    let write = url_form(&[("targets", "/tmp/example")]);
    let denied = h
        .send(h.bearer("/api/v1/import", token, Some(&write)))
        .await;
    assert_eq!(denied.status(), StatusCode::BAD_REQUEST);

    let bytes = encode_image(artwork(), image::ImageFormat::Png);
    let blob = h.state.blobs.ingest_bytes(&bytes, "png").unwrap();
    h.state
        .blobs
        .write_thumb(&blob.hash, &bytes, 64)
        .unwrap()
        .unwrap();
    let image = h
        .send(
            Request::get(format!("/thumb/{}?t={ticket}", blob.hash))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(image.status(), StatusCode::OK);
    let no_ticket = h
        .send(
            Request::get(format!("/thumb/{}", blob.hash))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(no_ticket.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn mobile_app_rejects_unknown_users_and_bad_init_data() {
    let h = harness();
    let now = chrono::Utc::now().timestamp();
    let unknown = test_init_data(77, now);
    let response = h
        .send(h.post("/app/session", &url_form(&[("init_data", &unknown)])))
        .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert!(Harness::message(&response).contains("77"));

    let tampered = test_init_data(1, now).replace("tester", "someone");
    let response = h
        .send(h.post("/app/session", &url_form(&[("init_data", &tampered)])))
        .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    let expired = test_init_data(1, now - 86_400 - 1);
    let response = h
        .send(h.post("/app/session", &url_form(&[("init_data", &expired)])))
        .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn mobile_app_guest_sees_only_own_submissions() {
    let h = harness();
    let now = chrono::Utc::now().timestamp();
    let guest = test_init_data(9, now);
    let response = h
        .send(h.post("/app/session", &url_form(&[("init_data", &guest)])))
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let session = Harness::json(&response).clone();
    assert_eq!(session["role"], "guest");
    assert_eq!(session["media_ticket"].as_str(), Some(""));
    let token = session["token"].as_str().unwrap();

    let dashboard = h.send(h.bearer("/api/v1/dashboard", token, None)).await;
    assert_eq!(dashboard.status(), StatusCode::UNAUTHORIZED);
    let posts = h.send(h.bearer("/api/v1/posts", token, None)).await;
    assert_eq!(posts.status(), StatusCode::UNAUTHORIZED);

    let mine = h.post_only("guest-a").await;
    let also_mine = h.post_only("guest-b").await;
    let other = h.post_only("guest-c").await;
    h.state
        .db
        .call(move |conn| {
            nujijushi::db::posts::set_submitted_by(conn, mine, 9)?;
            nujijushi::db::posts::set_state(conn, mine, PostState::Approved)?;
            nujijushi::db::posts::set_submitted_by(conn, also_mine, 9)?;
            nujijushi::db::posts::set_state(conn, also_mine, PostState::Rejected)?;
            nujijushi::db::posts::set_submitted_by(conn, other, 8)?;
            Ok(())
        })
        .await
        .unwrap();

    let response = h.send(h.bearer("/api/v1/app/me", token, None)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = Harness::json(&response).clone();
    assert_eq!(page["user"]["id"].as_i64(), Some(9));
    assert_eq!(page["reputation"]["enabled"], false);
    assert_eq!(page["submissions"]["total"], 2);
    assert_eq!(page["submissions"]["approved"], 1);
    assert_eq!(page["submissions"]["rejected"], 1);
    assert_eq!(page["posts"].as_array().unwrap().len(), 2);
    assert_eq!(page["posts"][0]["id"].as_i64(), Some(also_mine));
    assert_eq!(page["posts"][0]["state"].as_str(), Some("rejected"));
    assert_eq!(page["next_cursor"], serde_json::Value::Null);

    let first = h
        .send(h.bearer("/api/v1/app/me?limit=1", token, None))
        .await;
    let first = Harness::json(&first).clone();
    assert_eq!(first["posts"].as_array().unwrap().len(), 1);
    let cursor = first["next_cursor"].as_i64().expect("cursor");
    let second = h
        .send(h.bearer(
            &format!("/api/v1/app/me?limit=1&before={cursor}"),
            token,
            None,
        ))
        .await;
    let second = Harness::json(&second).clone();
    assert_eq!(second["posts"][0]["id"].as_i64(), Some(mine));
    assert_ne!(second["posts"][0]["id"], first["posts"][0]["id"]);
    assert!(page.get("participants").is_none());
    assert!(!page.to_string().contains("guest-c"));
}

#[tokio::test]
async fn job_lists_page_without_duplicating_or_skipping() {
    let h = harness();
    let ids: Vec<i64> = h
        .state
        .db
        .call(|conn| {
            let mut ids = Vec::new();
            for index in 0..25 {
                ids.push(job_db::create(conn, "import", &format!("/tmp/{index}"), 1)?);
            }
            Ok(ids)
        })
        .await
        .unwrap();
    let first = h.page("/jobs?limit=10").await;
    let first_jobs = first["jobs"].as_array().unwrap();
    assert_eq!(first_jobs.len(), 10);
    let cursor = first["next_cursor"].as_i64().expect("next cursor");
    assert_eq!(first_jobs.last().unwrap()["id"].as_i64(), Some(cursor));

    let second = h.page(&format!("/jobs?limit=10&before={cursor}")).await;
    let second_jobs = second["jobs"].as_array().unwrap();
    assert_eq!(second_jobs.len(), 10);
    let first_ids: Vec<i64> = first_jobs
        .iter()
        .filter_map(|job| job["id"].as_i64())
        .collect();
    let second_ids: Vec<i64> = second_jobs
        .iter()
        .filter_map(|job| job["id"].as_i64())
        .collect();
    assert!(second_ids.iter().all(|id| !first_ids.contains(id)));
    assert_eq!(second["next_cursor"].as_i64(), second_ids.last().copied());
    assert_eq!(first_jobs[0]["id"].as_i64(), ids.last().copied());
}

#[tokio::test]
async fn mobile_app_reports_a_missing_bot_token() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("config.toml"),
        format!("[web]\ntoken = \"{UI_TOKEN}\"\n"),
    )
    .unwrap();
    let cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
    let state = AppState::open(cfg, None).unwrap();
    let ws = WebState::new(state).unwrap();
    let response = routes::router(ws)
        .oneshot(
            Request::post("/api/v1/app/session")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from("init_data=unused"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn app_shell_is_public_and_telegram_can_frame_it() {
    for prefix in ["", "/archive"] {
        let h = harness_at(prefix);
        let response = h
            .send(
                Request::get(format!("{prefix}/app"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        assert!(
            matches!(
                response.status(),
                StatusCode::OK | StatusCode::SERVICE_UNAVAILABLE
            ),
            "{}",
            response.status()
        );
        let csp = response.headers()["content-security-policy"]
            .to_str()
            .unwrap();
        assert!(csp.contains("https://telegram.org"), "{csp}");
        assert!(
            csp.contains("frame-ancestors 'self' https://*.telegram.org"),
            "{csp}"
        );
        assert!(!response.headers().contains_key(header::X_FRAME_OPTIONS));

        let admin = h
            .send(
                Request::get(format!("{prefix}/"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(admin.headers()[header::X_FRAME_OPTIONS], "DENY");
        let csp = admin.headers()["content-security-policy"].to_str().unwrap();
        assert!(csp.contains("frame-ancestors 'none'"), "{csp}");
    }
}

#[tokio::test]
async fn users_page_shows_guest_quota_usage() {
    let h = harness();
    h.state
        .db
        .with(|conn| {
            nujijushi::db::users::touch(conn, 9, Some("guest"), Some("Guest"))?;
            nujijushi::db::usage::bump(conn, 9, "import", 20)?;
            Ok(())
        })
        .unwrap();
    let page = h.page("/users").await;
    let user = page["users"]
        .as_array()
        .unwrap()
        .iter()
        .find(|user| user["tg_id"] == 9)
        .unwrap();
    assert_eq!(user["import_used"], 1);
    assert_eq!(user["queue_used"], 0);
    assert_eq!(user["import_limit"], 20);
    assert_eq!(user["quota_exempt"], false);
}

#[tokio::test]
async fn settings_page_reports_system_status() {
    let h = harness();
    let page = h.page("/settings").await;
    assert_eq!(page["system"]["version"], nujijushi::VERSION);
    assert_eq!(page["system"]["bot_mode"], "polling");
    assert!(page["system"]["bot_token"].as_bool().unwrap());
    assert!(page["system"]["scheduler"]["stale"].as_bool().unwrap());
    assert!(!page["system"]["home"].as_str().unwrap().is_empty());
}

#[tokio::test]
async fn config_editor_redacts_secrets_validates_and_writes_the_file() {
    let h = harness();
    let response = h.send(h.get("/settings/config")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let editor = Harness::json(&response).clone();
    assert_eq!(editor["restart_required"], true);
    assert!(editor["restart_note"].as_str().unwrap().contains("Restart"));
    let serialized = editor.to_string();
    assert!(!serialized.contains(UI_TOKEN), "UI token leaked");
    assert!(!serialized.contains("1:test"), "bot token leaked");
    let field = |key: &str| {
        editor["sections"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|section| section["fields"].as_array().unwrap())
            .find(|field| field["key"] == key)
            .unwrap_or_else(|| panic!("missing field {key}"))
    };
    let token = field("telegram.bot_token");
    assert_eq!(token["kind"], "secret");
    assert_eq!(token["configured"], true);
    assert!(token["value"].is_null());
    assert_eq!(field("tag_suggestions.enabled")["value"], false);
    assert_eq!(field("rating_suggestions.port")["value"], 8791);
    assert_eq!(field("embeddings.port")["value"], 8792);
    assert!(
        field("tag_suggestions.enabled")["help"]
            .as_str()
            .unwrap()
            .len()
            > 20
    );

    let revision = editor["revision"].as_str().unwrap().to_string();
    let form = |revision: &str, pairs: &[(&str, &str)]| {
        let mut serializer = url::form_urlencoded::Serializer::new(String::new());
        serializer.append_pair("csrf", &h.ws.csrf);
        serializer.append_pair("revision", revision);
        for (key, value) in pairs {
            serializer.append_pair(key, value);
        }
        serializer.finish()
    };
    let saved = h
        .send(h.post(
            "/settings/config",
            &form(
                &revision,
                &[
                    ("tag_suggestions.enabled", "true"),
                    ("storage.local.enabled", "true"),
                    ("storage.local.path", "/mnt/art"),
                    ("telegram.bot_token", ""),
                    ("access.admins", "1, 2"),
                ],
            ),
        ))
        .await;
    assert_eq!(saved.status(), StatusCode::OK);
    assert!(Harness::message(&saved).contains("restart"));
    let written = std::fs::read_to_string(h._dir.path().join("config.toml")).unwrap();
    assert!(written.contains("[tag_suggestions]"));
    assert!(written.contains("enabled = true"));
    assert!(written.contains("[storage.local]"));
    assert!(written.contains("path = \"/mnt/art\""));
    assert!(written.contains("bot_token = \"1:test\""));
    assert!(written.contains("admins = [1, 2]"));

    let reloaded = h.send(h.get("/settings/config")).await;
    assert_eq!(reloaded.status(), StatusCode::OK);
    let reloaded = Harness::json(&reloaded).clone();
    assert_ne!(reloaded["revision"], revision);
    let changed = reloaded["sections"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|section| section["fields"].as_array().unwrap())
        .find(|field| field["key"] == "tag_suggestions.enabled")
        .unwrap();
    assert_eq!(changed["value"], true);
    let current_revision = reloaded["revision"].as_str().unwrap().to_string();

    let before_invalid = std::fs::read_to_string(h._dir.path().join("config.toml")).unwrap();
    let invalid = h
        .send(h.post(
            "/settings/config",
            &form(
                &current_revision,
                &[("tag_suggestions.tagger_port", "70000")],
            ),
        ))
        .await;
    assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
    assert!(Harness::message(&invalid).contains("Tagger port"));
    assert_eq!(
        std::fs::read_to_string(h._dir.path().join("config.toml")).unwrap(),
        before_invalid
    );

    let stale = h
        .send(h.post(
            "/settings/config",
            &form(&revision, &[("tag_suggestions.enabled", "false")]),
        ))
        .await;
    assert_eq!(stale.status(), StatusCode::BAD_REQUEST);
    assert!(Harness::message(&stale).contains("changed on disk"));
    assert_eq!(
        std::fs::read_to_string(h._dir.path().join("config.toml")).unwrap(),
        before_invalid
    );
}

#[tokio::test]
async fn config_editor_is_owner_only_and_requires_csrf() {
    let h = harness();
    let (_id, token) = h.create_admin("Config editor", "view,settings").await;
    let cookie = h.login(&token).await;
    let denied_get = h.send(h.get_as("/settings/config", &cookie)).await;
    assert_eq!(denied_get.status(), StatusCode::FORBIDDEN);
    let session = h.session_json(&cookie).await;
    let csrf = session["csrf"].as_str().unwrap();
    let denied_post = h
        .send(h.post_as(
            "/settings/config",
            &cookie,
            &format!("csrf={csrf}&revision=x&web.bind=127.0.0.1%3A9999"),
        ))
        .await;
    assert_eq!(denied_post.status(), StatusCode::FORBIDDEN);

    let editor = h.page("/settings/config").await;
    let revision = editor["revision"].as_str().unwrap();
    let no_csrf = h
        .send(h.post(
            "/settings/config",
            &format!("revision={revision}&web.bind=127.0.0.1%3A9999"),
        ))
        .await;
    assert_eq!(no_csrf.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        std::fs::read_to_string(h._dir.path().join("config.toml")).unwrap(),
        config()
    );
}

#[tokio::test]
async fn jobs_page_filters_by_kind_and_state_and_counts_newer_jobs() {
    let h = harness();
    let (import, watch) = h
        .state
        .db
        .with(|conn| {
            let import = job_db::create(conn, nujijushi::jobs::KIND_IMPORT, "https://x.test/a", 0)?;
            job_db::set_state(conn, import, "done", None)?;
            let watch = job_db::create(conn, nujijushi::jobs::KIND_WATCH_CHECK, "1", 0)?;
            job_db::set_state(conn, watch, "failed", None)?;
            Ok((import, watch))
        })
        .unwrap();

    let filtered = h.page("/jobs?kind=watch_check&state=failed").await;
    let jobs = filtered["jobs"].as_array().unwrap();
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0]["id"], watch);
    let kinds = filtered["kinds"].as_array().unwrap();
    assert_eq!(kinds.len(), 15);
    assert!(
        kinds
            .iter()
            .any(|kind| kind["kind"] == nujijushi::jobs::KIND_CLEAR_REJECTED_MEDIA)
    );
    assert!(
        kinds
            .iter()
            .any(|kind| kind["kind"] == nujijushi::jobs::KIND_RATING_SUGGESTIONS)
    );
    for kind in kinds {
        for field in ["kind", "label", "description", "target"] {
            assert!(!kind[field].as_str().unwrap().is_empty());
        }
    }
    assert!(
        filtered["states"]
            .as_array()
            .unwrap()
            .iter()
            .any(|state| state == "failed")
    );

    let probe = h
        .page(&format!("/jobs/new?after={import}&state=failed"))
        .await;
    assert_eq!(probe["count"], 1);
    let probe = h
        .page(&format!("/jobs/new?after={watch}&state=failed"))
        .await;
    assert_eq!(probe["count"], 0);
}

#[tokio::test]
async fn job_elapsed_time_excludes_queue_wait_and_stops_at_completion() {
    let h = harness();
    let start = chrono::Utc::now() - chrono::Duration::minutes(10);
    let create = start - chrono::Duration::hours(2);
    let finish = start + chrono::Duration::seconds(65);
    let update = finish + chrono::Duration::seconds(30);
    let (running, done, interrupted, pending) = h
        .state
        .db
        .with(|conn| {
            let running = job_db::create(conn, "import", "running", 0)?;
            let done = job_db::create(conn, "import", "done", 0)?;
            let interrupted = job_db::create(conn, "import", "interrupted", 0)?;
            job_db::claim_pending(conn, 3)?;
            job_db::set_state(conn, done, "done", None)?;
            job_db::interrupt_running(conn, interrupted)?;
            let pending = job_db::create(conn, "import", "pending", 0)?;
            conn.execute(
                "UPDATE jobs SET created_at = ?1, started_at = ?2, updated_at = ?3 WHERE id IN (?4, ?5)",
                nujijushi::params![create.to_rfc3339(), start.to_rfc3339(), update.to_rfc3339(), running, done],
            )?;
            conn.execute("UPDATE jobs SET finished_at = ?1 WHERE id = ?2", nujijushi::params![finish.to_rfc3339(), done])?;
            Ok((running, done, interrupted, pending))
        })
        .unwrap();

    let status = h.page(&format!("/jobs/{running}/status")).await;
    assert_eq!(status["started_at"], start.to_rfc3339());
    assert!(status["finished_at"].is_null());
    assert!(status["elapsed_secs"].as_i64().unwrap() >= 600);
    assert!(status["age_secs"].as_i64().unwrap() < status["elapsed_secs"].as_i64().unwrap());

    let status = h.page(&format!("/jobs/{done}/status")).await;
    assert_eq!(status["finished_at"], finish.to_rfc3339());
    assert_eq!(status["elapsed_secs"], 65);
    let page = h.page("/jobs?state=done").await;
    assert_eq!(page["jobs"][0]["elapsed_secs"], status["elapsed_secs"]);

    let status = h.page(&format!("/jobs/{pending}/status")).await;
    assert!(status["started_at"].is_null());
    assert!(status["elapsed_secs"].is_null());
    let status = h.page(&format!("/jobs/{interrupted}/status")).await;
    assert_eq!(status["state"], "failed");
    assert!(status["started_at"].is_string());
    assert!(status["finished_at"].is_null());
    assert!(status["elapsed_secs"].is_null());
}

#[tokio::test]
async fn import_can_queue_the_result_in_a_channel() {
    let h = harness();
    let channel = h.add_channel().await;
    let form = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("csrf", &h.ws.csrf)
        .append_pair("targets", "https://x.test/artist/status/1")
        .append_pair("channel", &channel.id.to_string())
        .append_pair("priority", "7")
        .append_pair("reuse_active", "true")
        .finish();
    let response = h.send(h.post("/import", &form)).await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let job_id = Harness::json(&response)["job_ids"][0].as_i64().unwrap();
    let job = h
        .state
        .db
        .with(|conn| job_db::get(conn, job_id))
        .unwrap()
        .unwrap();
    assert_eq!(job.kind, nujijushi::jobs::KIND_IMPORT_QUEUE);
    let payload: nujijushi::jobs::ImportQueuePayload =
        serde_json::from_str(job.payload.as_deref().unwrap()).unwrap();
    assert_eq!(payload.channel_id, channel.id);
    assert_eq!(payload.priority, 7);
    assert_eq!(payload.target, "https://x.test/artist/status/1");

    let page = h.page("/import").await;
    assert_eq!(page["create_saved_post"], true);
    assert!(
        page["channels"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == channel.id)
    );
    assert_eq!(page["jobs"][0]["kind"], nujijushi::jobs::KIND_IMPORT_QUEUE);
    assert!(
        page["jobs"][0]["payload"]
            .as_str()
            .unwrap()
            .contains("channel #")
    );
}

#[tokio::test]
async fn archive_only_imports_preserve_sources_without_making_queueable_posts() {
    let h = harness_with("", |cfg| cfg.create_saved_post = false);
    let channel = h.add_channel().await;
    let folder = h._dir.path().join("archive-only");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(
        folder.join("post.json"),
        r#"{"id":"archived","title":"Source title"}"#,
    )
    .unwrap();
    image::RgbImage::from_pixel(12, 12, image::Rgb([40, 80, 120]))
        .save(folder.join("piece.png"))
        .unwrap();
    let form = |channel: Option<i64>| {
        let mut form = url::form_urlencoded::Serializer::new(String::new());
        form.append_pair("csrf", &h.ws.csrf)
            .append_pair("targets", folder.to_str().unwrap());
        if let Some(id) = channel {
            form.append_pair("channel", &id.to_string());
        }
        form.finish()
    };

    assert_eq!(h.page("/import").await["create_saved_post"], false);
    let refused = h.send(h.post("/import", &form(Some(channel.id)))).await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    assert!(h.jobs().await.is_empty());

    for _ in 0..2 {
        let queued = h.send(h.post("/import", &form(None))).await;
        assert_eq!(queued.status(), StatusCode::ACCEPTED);
        let job_id = Harness::json(&queued)["job_ids"][0].as_i64().unwrap();
        h.run_worker_once().await;
        let status = h.page(&format!("/jobs/{job_id}/status")).await;
        assert_eq!(status["state"], "done");
        assert_eq!(status["total"], 1);
        assert!(status["elapsed_secs"].as_u64().is_some());
        assert!(status["post_id"].is_null());
        assert!(status["related"]["post_id"].is_null());
        let source_id = status["source_post_id"].as_i64().unwrap();
        let listing = h.page("/sources?limit=1").await;
        assert_eq!(listing["sources"][0]["id"], source_id);
        assert!(listing["next_cursor"].is_null());
        let source = h.page(&format!("/sources/{source_id}")).await;
        assert_eq!(source["title"], "Source title");
        assert_eq!(source["archive_only"], true);
        assert_eq!(source["independent_media"], true);
        assert_eq!(source["saved_post_ids"], serde_json::json!([]));
        assert!(source["media"][0]["hash"].is_string());
        assert_eq!(h.page("/posts").await["cards"], serde_json::json!([]));
    }

    let unauth = Request::builder()
        .uri("/api/v1/sources")
        .body(Body::empty())
        .unwrap();
    assert_eq!(h.send(unauth).await.status(), StatusCode::UNAUTHORIZED);
}

fn artist_archive_fixture(source: &str, post_id: &str, artist_id: &str) -> NormalizedPost {
    let mut post = NormalizedPost::new(source, post_id);
    post.title = Some(format!("Artwork {post_id}"));
    post.tags = vec!["original".into()];
    post.author = Some(PostAuthor {
        source_id: artist_id.into(),
        name: Some("Same Artist Name".into()),
        handle: None,
        url: Some("https://example.com/artist".into()),
    });
    post
}

#[tokio::test]
async fn artists_index_filters_by_platform_and_watched_sources() {
    use std::collections::HashMap;

    use nujijushi::db::{posts, watches};

    let h = harness();
    let ids: HashMap<&'static str, i64> = h
        .state
        .db
        .with(|conn| -> nujijushi::error::Result<_> {
            let mut make = |source: &str,
                            post_id: &str,
                            account: &str,
                            name: &str|
             -> nujijushi::error::Result<i64> {
                let mut post = artist_archive_fixture(source, post_id, account);
                post.author.as_mut().unwrap().name = Some(name.into());
                let (id, _) = posts::upsert(conn, &post, &[])?;
                Ok(posts::get(conn, id)?.author.unwrap().id)
            };
            Ok([
                (
                    "alice",
                    make("pixiv", "filter-a1", "filter-alice", "Alice")?,
                ),
                (
                    "alice_fanbox",
                    make("fanbox", "filter-a2", "filter-alice-fanbox", "Alice Fanbox")?,
                ),
                ("bob", make("twitter", "filter-b", "filter-bob", "Bob")?),
                (
                    "carol",
                    make("fanbox", "filter-c", "filter-carol", "Carol")?,
                ),
                ("dana", make("pixiv", "filter-d", "filter-dana", "Dana")?),
            ]
            .into_iter()
            .collect())
        })
        .unwrap();
    let link = url_form(&[
        ("csrf", &h.ws.csrf),
        ("action", "link"),
        ("account_id", &ids["alice_fanbox"].to_string()),
    ]);
    assert_eq!(
        h.send(h.post(&format!("/artists/{}/accounts", ids["alice"]), &link))
            .await
            .status(),
        StatusCode::OK
    );
    for (artist, url) in [
        (ids["alice"], "https://x.com/filter_alice/media"),
        (ids["carol"], "https://x.com/filter_carol/media"),
        (ids["dana"], "https://x.com/filter_dana_one/media"),
        (ids["dana"], "https://x.com/filter_dana_two/media"),
    ] {
        let add = url_form(&[("csrf", &h.ws.csrf), ("action", "add"), ("url", url)]);
        let response = h
            .send(h.post(&format!("/artists/{artist}/watches"), &add))
            .await;
        assert_eq!(response.status(), StatusCode::OK, "{url}");
    }
    // Carol's only watch is paused; Dana has one enabled and one paused watch.
    h.state
        .db
        .with(|conn| -> nujijushi::error::Result<()> {
            for (url, enabled) in [
                ("https://x.com/filter_carol/media", false),
                ("https://x.com/filter_dana_two/media", false),
            ] {
                let watch = watches::list(conn)?
                    .into_iter()
                    .find(|watch| watch.url == url)
                    .expect("fixture watch");
                watches::set_enabled(conn, watch.id, enabled)?;
            }
            Ok(())
        })
        .unwrap();

    let ids_of = |page: &serde_json::Value| -> Vec<i64> {
        let mut ids: Vec<i64> = page["artists"]
            .as_array()
            .unwrap()
            .iter()
            .map(|artist| artist["id"].as_i64().unwrap())
            .collect();
        ids.sort_unstable();
        ids
    };
    let all = h.page("/artists").await;
    assert_eq!(
        all["platforms"],
        serde_json::json!(["fanbox", "pixiv", "twitter"])
    );
    let mut expected_all = vec![ids["alice"], ids["bob"], ids["carol"], ids["dana"]];
    expected_all.sort_unstable();
    assert_eq!(ids_of(&all), expected_all);

    let mut expected = vec![ids["alice"], ids["dana"]];
    expected.sort_unstable();
    assert_eq!(ids_of(&h.page("/artists?platform=pixiv").await), expected);
    let mut expected = vec![ids["alice"], ids["carol"]];
    expected.sort_unstable();
    assert_eq!(ids_of(&h.page("/artists?platform=fanbox").await), expected);
    assert_eq!(
        ids_of(&h.page("/artists?platform=twitter").await),
        [ids["bob"]]
    );
    let unknown = h.page("/artists?platform=unknown-platform").await;
    assert!(ids_of(&unknown).is_empty());
    assert_eq!(
        unknown["platforms"],
        serde_json::json!(["fanbox", "pixiv", "twitter"])
    );

    let mut expected = vec![ids["alice"], ids["carol"], ids["dana"]];
    expected.sort_unstable();
    assert_eq!(ids_of(&h.page("/artists?watched=yes").await), expected);
    assert_eq!(ids_of(&h.page("/artists?watched=none").await), [ids["bob"]]);
    assert_eq!(
        ids_of(&h.page("/artists?watched=active").await),
        [ids["alice"]]
    );
    assert_eq!(
        ids_of(&h.page("/artists?watched=paused").await),
        [ids["carol"]]
    );
    assert_eq!(
        ids_of(&h.page("/artists?watched=mixed").await),
        [ids["dana"]]
    );

    let mut expected = vec![ids["alice"], ids["carol"]];
    expected.sort_unstable();
    assert_eq!(
        ids_of(&h.page("/artists?platform=fanbox&watched=yes").await),
        expected
    );
    assert_eq!(
        ids_of(&h.page("/artists?platform=fanbox&watched=active").await),
        [ids["alice"]]
    );
    assert_eq!(
        ids_of(&h.page("/artists?platform=fanbox&watched=paused").await),
        [ids["carol"]]
    );
    assert_eq!(
        ids_of(&h.page("/artists?q=ali&platform=fanbox").await),
        [ids["alice"]]
    );
    assert!(ids_of(&h.page("/artists?q=ali&platform=twitter").await).is_empty());
    assert_eq!(
        ids_of(&h.page("/artists?q=Carol&watched=paused").await),
        [ids["carol"]]
    );
    assert!(ids_of(&h.page("/artists?q=Carol&watched=active").await).is_empty());

    // Paging keeps the active filters and never repeats a group.
    let first = h.page("/artists?platform=fanbox&limit=1").await;
    assert_eq!(first["artists"].as_array().unwrap().len(), 1);
    let first_id = first["artists"][0]["id"].as_i64().unwrap();
    let cursor = first["next_cursor"].as_i64().unwrap();
    let second = h
        .page(&format!("/artists?platform=fanbox&limit=1&cursor={cursor}"))
        .await;
    assert_eq!(second["artists"].as_array().unwrap().len(), 1);
    assert_ne!(first_id, second["artists"][0]["id"].as_i64().unwrap());
    assert!(second["next_cursor"].is_null());
}

#[tokio::test]
async fn artists_index_search_romanizes_kana_and_cyrillic_with_prefixes() {
    use std::collections::HashMap;

    use nujijushi::db::posts;

    let h = harness();
    let ids: HashMap<&'static str, i64> = h
        .state
        .db
        .with(|conn| -> nujijushi::error::Result<_> {
            let mut make =
                |source_id: &str, account: &str, name: &str| -> nujijushi::error::Result<i64> {
                    let mut post = artist_archive_fixture("pixiv", source_id, account);
                    post.author.as_mut().unwrap().name = Some(name.into());
                    let (id, _) = posts::upsert(conn, &post, &[])?;
                    Ok(posts::get(conn, id)?.author.unwrap().id)
                };
            Ok([
                ("yuki", make("101", "101", "ゆき")?),
                ("yuuki", make("102", "102", "ゆうき")?),
                ("tokyo", make("103", "103", "とうきょう")?),
                ("yuri", make("104", "104", "Юрий")?),
                ("cafe", make("105", "105", "Café")?),
                ("yamada", make("106", "106", "山田")?),
            ]
            .into_iter()
            .collect())
        })
        .unwrap();
    macro_rules! found {
        ($query:expr) => {{
            let mut found: Vec<i64> = h.page(&format!("/artists?q={}", $query)).await["artists"]
                .as_array()
                .unwrap()
                .iter()
                .map(|artist| artist["id"].as_i64().unwrap())
                .collect();
            found.sort_unstable();
            found
        }};
    }
    let mut kana = vec![ids["yuki"], ids["yuuki"]];
    kana.sort_unstable();
    assert_eq!(found!("yuki"), kana);
    assert_eq!(found!("yuk"), kana, "prefixes match both spellings");
    assert_eq!(found!("YUKI"), kana, "case is ignored");
    assert_eq!(found!("yuuki"), kana, "long-vowel spellings match");
    assert_eq!(found!("tokyo"), [ids["tokyo"]]);
    assert_eq!(found!("touk"), [ids["tokyo"]]);
    assert_eq!(found!("yuri"), [ids["yuri"]]);
    assert_eq!(found!("yur"), [ids["yuri"]]);
    assert_eq!(found!("cafe"), [ids["cafe"]]);
    assert_eq!(found!("山田"), [ids["yamada"]]);
    assert!(found!("no-such-artist").is_empty());

    // A Cyrillic query finds the same artist as its romanized spelling.
    assert_eq!(found!("%D1%8E%D1%80%D0%B8"), [ids["yuri"]]);
    // A name with only kanji has no reliable reading without a dictionary;
    // it still matches its own characters and any Latin handle/profile name.
    assert!(found!("yamada").is_empty());
}

#[tokio::test]
async fn artist_archive_paginates_all_saved_posts_for_the_exact_author() {
    use nujijushi::db::{posts, queue};

    let h = harness();
    let channel = h.add_channel().await;
    let (sent, rejected, other_artist, other_source) = h
        .state
        .db
        .with(|conn| {
            let sent = posts::upsert(conn, &artist_archive_fixture("pixiv", "a", "same"), &[])?.0;
            let rejected =
                posts::upsert(conn, &artist_archive_fixture("pixiv", "b", "same"), &[])?.0;
            let other_artist =
                posts::upsert(conn, &artist_archive_fixture("pixiv", "c", "other"), &[])?.0;
            let other_source =
                posts::upsert(conn, &artist_archive_fixture("twitter", "d", "same"), &[])?.0;
            // Force a timestamp tie: the cursor must also compare the saved post ID.
            conn.execute(
                "UPDATE posts SET imported_at = '2026-03-01T00:00:00Z' WHERE id IN (?1, ?2)",
                [sent, rejected],
            )?;
            posts::set_state(conn, sent, PostState::Approved)?;
            posts::set_state(conn, rejected, PostState::Rejected)?;
            let queue_id = queue::enqueue_new(conn, sent, channel.id, 0)?.unwrap();
            queue::mark_sent(conn, queue_id, "1", chrono::Utc::now())?;
            Ok((sent, rejected, other_artist, other_source))
        })
        .unwrap();

    let detail = h.page(&format!("/posts/{sent}")).await;
    let artist_id = detail["post"]["artist_id"].as_i64().unwrap();
    for unrelated in [other_artist, other_source] {
        let detail = h.page(&format!("/posts/{unrelated}")).await;
        assert_ne!(detail["post"]["artist_id"], artist_id);
    }
    let path = format!("/artists/{artist_id}");
    let first = h.page(&format!("{path}?limit=1")).await;
    assert_eq!(first["view"], "saved");
    assert_eq!(
        first["artist"],
        serde_json::json!({
            "id": artist_id, "name": "Same Artist Name", "source": "pixiv",
            "source_id": "same", "url": "https://example.com/artist",
        })
    );
    assert_eq!(first["sources"], serde_json::json!([]));
    assert_eq!(first["saved"].as_array().unwrap().len(), 1);
    assert_eq!(first["saved"][0]["id"], rejected);
    assert_eq!(first["saved"][0]["state"], "rejected");
    assert_eq!(first["saved"][0]["tags"][0]["name"], "original");

    let next = first["next_cursor"].as_str().unwrap();
    let query = url_form(&[("limit", "1"), ("cursor", next)]);
    let second = h.page(&format!("{path}?{query}")).await;
    assert_eq!(second["saved"].as_array().unwrap().len(), 1);
    assert_eq!(second["saved"][0]["id"], sent);
    assert_eq!(second["saved"][0]["delivered"], 1);
    assert!(second["next_cursor"].is_null());
    let invalid = h.send(h.get(&format!("{path}?cursor=invalid"))).await;
    assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn artist_archive_saved_view_honours_its_filters() {
    use nujijushi::db::{posts, queue, tags as tag_db};

    let h = harness();
    let channel = h.add_channel().await;
    let (waiting, rejected, delivered) = h
        .state
        .db
        .with(|conn| {
            let waiting =
                posts::upsert(conn, &artist_archive_fixture("pixiv", "a", "same"), &[])?.0;
            let mut rejected_post = artist_archive_fixture("pixiv", "b", "same");
            rejected_post.title = Some("Rejected dog".into());
            let rejected = posts::upsert(conn, &rejected_post, &[])?.0;
            let mut delivered_post = artist_archive_fixture("pixiv", "c", "same");
            delivered_post.title = Some("Cat delivered".into());
            delivered_post.tags = vec!["original".into(), tag_db::AI_GENERATED.into()];
            let delivered = posts::upsert(conn, &delivered_post, &[])?.0;
            posts::set_state(conn, rejected, PostState::Rejected)?;
            posts::set_state(conn, delivered, PostState::Archived)?;
            let queue_id = queue::enqueue_new(conn, delivered, channel.id, 0)?.unwrap();
            queue::mark_sent(conn, queue_id, "1", chrono::Utc::now())?;
            Ok((waiting, rejected, delivered))
        })
        .unwrap();

    let detail = h.page(&format!("/posts/{waiting}")).await;
    let artist_id = detail["post"]["artist_id"].as_i64().unwrap();
    let path = format!("/artists/{artist_id}");
    let ids = |page: &serde_json::Value| {
        page["saved"]
            .as_array()
            .unwrap()
            .iter()
            .map(|card| card["id"].as_i64().unwrap())
            .collect::<Vec<_>>()
    };

    // the archive's default: every saved state, sent posts included
    assert_eq!(
        ids(&h.page(&path).await),
        vec![delivered, rejected, waiting]
    );

    let search = h.page(&format!("{path}?search=Cat")).await;
    assert_eq!(ids(&search), vec![delivered]);
    let state = h.page(&format!("{path}?state=rejected")).await;
    assert_eq!(ids(&state), vec![rejected]);
    let sent = h.page(&format!("{path}?sent=yes")).await;
    assert_eq!(ids(&sent), vec![delivered]);
    let not_queued = h.page(&format!("{path}?sent=not_queued")).await;
    assert_eq!(ids(&not_queued), vec![waiting]);
    let tag = h.page(&format!("{path}?tag=original")).await;
    assert_eq!(ids(&tag), vec![delivered, rejected, waiting]);
    let ai = h.page(&format!("{path}?ai=yes")).await;
    assert_eq!(ids(&ai), vec![delivered]);
    let other_source = h.page(&format!("{path}?source=twitter")).await;
    assert!(ids(&other_source).is_empty());
    // unknown values fall back to the historical feed instead of a 400
    let junk = h
        .page(&format!(
            "{path}?state=junk&nsfw=maybe&ai=maybe&sent=junk&tag="
        ))
        .await;
    assert_eq!(ids(&junk), vec![delivered, rejected, waiting]);
}

#[tokio::test]
async fn artist_archive_paginates_independent_and_linked_sources_without_name_matching() {
    use nujijushi::db::posts;

    let h = harness_with("", |cfg| cfg.create_saved_post = false);
    let linked = artist_archive_fixture("pixiv", "linked", "primary");
    let (saved_id, standalone_id) = h
        .state
        .db
        .with(|conn| {
            let saved_id = posts::upsert(conn, &linked, &[])?.0;
            let mut standalone = artist_archive_fixture("pixiv", "standalone", "primary");
            standalone.title = Some("<p>Artwork <em>standalone</em></p>".into());
            standalone.url = Some("javascript:alert(1)".into());
            let standalone_id =
                posts::store_import(conn, &standalone, &[], None, false, &h.state.cfg)?
                    .source_post_id
                    .unwrap();
            for (source, post_id, author) in [
                ("pixiv", "same-name", "other"),
                ("pixiv", "same-letters", "Primary"),
                ("twitter", "same-id", "primary"),
            ] {
                let post = artist_archive_fixture(source, post_id, author);
                posts::store_import(conn, &post, &[], None, false, &h.state.cfg)?;
            }
            Ok((saved_id, standalone_id))
        })
        .unwrap();
    let detail = h.page(&format!("/posts/{saved_id}")).await;
    let artist_id = detail["post"]["artist_id"].as_i64().unwrap();
    let linked_id = detail["source_post_ids"][0].as_i64().unwrap();
    let path = format!("/artists/{artist_id}?view=sources&limit=1");
    let first = h.page(&path).await;
    assert_eq!(first["view"], "sources");
    assert_eq!(first["saved"], serde_json::json!([]));
    assert_eq!(first["sources"].as_array().unwrap().len(), 1);
    let row = &first["sources"][0];
    assert_eq!(row["id"], standalone_id);
    assert_eq!(row["source_id"], "standalone");
    assert_eq!(row["title"], "Artwork standalone");
    assert_eq!(row["archive_only"], true);
    assert!(row["saved_post_id"].is_null());
    assert!(row["url"].is_null());

    let next = url_form(&[("cursor", first["next_cursor"].as_str().unwrap())]);
    let second = h.page(&format!("{path}&{next}")).await;
    assert_eq!(second["sources"].as_array().unwrap().len(), 1);
    assert_eq!(second["sources"][0]["id"], linked_id);
    assert_eq!(second["sources"][0]["archive_only"], false);
    assert_eq!(second["sources"][0]["saved_post_id"], saved_id);
    assert!(second["next_cursor"].is_null());
}

#[tokio::test]
async fn artist_archive_requires_admin_and_rejects_missing_or_anonymous_artists() {
    use nujijushi::db::posts;

    let h = harness();
    let identified = h.post_only("identified").await;
    let detail = h.page(&format!("/posts/{identified}")).await;
    let id = detail["post"]["artist_id"].as_i64().unwrap();
    let path = format!("/api/v1/artists/{id}");
    let unsigned = Request::get(&path).body(Body::empty()).unwrap();
    assert_eq!(h.send(unsigned).await.status(), StatusCode::UNAUTHORIZED);
    let guest = test_init_data(9, chrono::Utc::now().timestamp());
    let login = h
        .send(h.post("/app/session", &url_form(&[("init_data", &guest)])))
        .await;
    assert_eq!(login.status(), StatusCode::OK);
    let token = Harness::json(&login)["token"].as_str().unwrap();
    let denied = h.send(h.bearer(&path, token, None)).await;
    assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);

    let hidden = h
        .state
        .db
        .with(|conn| {
            let post = artist_archive_fixture("telegram_forward", "anonymous", "hidden:sender");
            let (post_id, _) = posts::upsert(conn, &post, &[])?;
            let artist_id = posts::get(conn, post_id)?.author.unwrap().id;
            Ok((post_id, artist_id))
        })
        .unwrap();
    let detail = h.page(&format!("/posts/{}", hidden.0)).await;
    assert_eq!(detail["post"]["artist_id"], serde_json::Value::Null);
    for missing in [hidden.1, i64::MAX] {
        let response = h.send(h.get(&format!("/artists/{missing}"))).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
}

fn artist_account_ids(page: &serde_json::Value) -> Vec<i64> {
    page["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|account| account["id"].as_i64().unwrap())
        .collect()
}

#[tokio::test]
async fn artist_archive_groups_accounts_across_platforms_and_unlinks_them() {
    use nujijushi::db::posts;

    let h = harness_with("", |cfg| cfg.create_saved_post = false);
    let (pixiv_saved, fanbox_saved, unrelated_saved, pixiv_source, fanbox_source) = h
        .state
        .db
        .with(|conn| {
            let pixiv = posts::upsert(
                conn,
                &artist_archive_fixture("pixiv", "pixiv-saved", "pixiv-story"),
                &[],
            )?
            .0;
            let fanbox = posts::upsert(
                conn,
                &artist_archive_fixture("fanbox", "fanbox-saved", "fanbox-story"),
                &[],
            )?
            .0;
            let unrelated = posts::upsert(
                conn,
                &artist_archive_fixture("fanbox", "other-saved", "unrelated"),
                &[],
            )?
            .0;
            // Same imported_at on both saved posts makes the cursor's ID tiebreaker necessary.
            conn.execute(
                "UPDATE posts SET imported_at = '2026-03-01T00:00:00Z' WHERE id IN (?1, ?2)",
                [pixiv, fanbox],
            )?;
            let mut storage = |source, author| {
                posts::store_import(
                    conn,
                    &artist_archive_fixture(source, "source-only", author),
                    &[],
                    None,
                    false,
                    &h.state.cfg,
                )
                .map(|stored| stored.source_post_id.unwrap())
            };
            let pixiv_source = storage("pixiv", "pixiv-story")?;
            let fanbox_source = storage("fanbox", "fanbox-story")?;
            Ok((pixiv, fanbox, unrelated, pixiv_source, fanbox_source))
        })
        .unwrap();

    let pixiv = h.page(&format!("/posts/{pixiv_saved}")).await["post"]["artist_id"]
        .as_i64()
        .unwrap();
    let fanbox = h.page(&format!("/posts/{fanbox_saved}")).await["post"]["artist_id"]
        .as_i64()
        .unwrap();
    let pixiv_path = format!("/artists/{pixiv}");
    let fanbox_path = format!("/artists/{fanbox}");
    let accounts = format!("{pixiv_path}/accounts");
    assert_eq!(artist_account_ids(&h.page(&pixiv_path).await), [pixiv]);
    let candidates = h.page(&format!("{accounts}?q=fanbox-story")).await;
    assert_eq!(artist_account_ids(&candidates), [fanbox]);
    assert_eq!(candidates["accounts"][0]["source"], "fanbox");

    let form = |action: &str, target: i64| {
        url_form(&[
            ("csrf", &h.ws.csrf),
            ("action", action),
            ("account_id", &target.to_string()),
            ("view", "sources"),
        ])
    };
    let linked = h.send(h.post(&accounts, &form("link", fanbox))).await;
    assert_eq!(linked.status(), StatusCode::OK);
    assert_eq!(
        Harness::json(&linked)["location"],
        format!("{pixiv_path}?view=sources")
    );
    assert!(artist_account_ids(&h.page(&format!("{accounts}?q=fanbox-story")).await).is_empty());

    for path in [&pixiv_path, &fanbox_path] {
        let page = h.page(&format!("{path}?limit=1")).await;
        assert_eq!(page["artist"]["id"], pixiv);
        assert_eq!(artist_account_ids(&page), [pixiv, fanbox]);
        assert_eq!(page["saved"][0]["id"], fanbox_saved);
        let cursor = url_form(&[("cursor", page["next_cursor"].as_str().unwrap())]);
        let next = h.page(&format!("{path}?limit=1&{cursor}")).await;
        assert_eq!(next["saved"].as_array().unwrap().len(), 1);
        assert_eq!(next["saved"][0]["id"], pixiv_saved);
        assert!(next["next_cursor"].is_null());
    }

    let source_page = h.page(&format!("{pixiv_path}?view=sources&limit=1")).await;
    let source = &source_page["sources"][0];
    assert_eq!(source["id"], fanbox_source);
    assert_eq!(source["source"], "fanbox");
    assert_eq!(source["archive_only"], true);
    let cursor = url_form(&[("cursor", source_page["next_cursor"].as_str().unwrap())]);
    let next = h.page(&format!("{pixiv_path}?view=sources&{cursor}")).await;
    assert_eq!(next["sources"][0]["id"], pixiv_source);
    assert_eq!(next["sources"][0]["source"], "pixiv");
    assert_eq!(next["sources"].as_array().unwrap().len(), 3);
    assert!(
        !next["sources"]
            .as_array()
            .unwrap()
            .iter()
            .any(|source| source["saved_post_id"] == unrelated_saved)
    );
    assert!(next["next_cursor"].is_null());

    // Detach the currently visited account; its page and original attribution survive.
    let unlinked = h.send(h.post(&accounts, &form("unlink", pixiv))).await;
    assert_eq!(unlinked.status(), StatusCode::OK);
    assert_eq!(
        Harness::json(&unlinked)["location"],
        format!("{pixiv_path}?view=sources")
    );
    for (path, account, own_post, own_source) in [
        (&pixiv_path, pixiv, pixiv_saved, pixiv_source),
        (&fanbox_path, fanbox, fanbox_saved, fanbox_source),
    ] {
        let saved = h.page(path).await;
        assert_eq!(artist_account_ids(&saved), [account]);
        assert_eq!(saved["saved"].as_array().unwrap().len(), 1);
        assert_eq!(saved["saved"][0]["id"], own_post);
        let sources = h.page(&format!("{path}?view=sources")).await;
        assert_eq!(sources["sources"].as_array().unwrap().len(), 2);
        assert_eq!(sources["sources"][0]["id"], own_source);
    }
    let fanbox_detail = h.page(&format!("/posts/{fanbox_saved}")).await;
    assert_eq!(fanbox_detail["post"]["artist_id"], fanbox);
    assert_eq!(fanbox_detail["post"]["source"], "fanbox");
}

#[tokio::test]
async fn artist_archive_account_management_rejects_unauthorized_and_invalid_changes() {
    use nujijushi::db::posts;

    let h = harness();
    let [first, candidate, second, already_grouped, hidden] = h
        .state
        .db
        .with(|conn| {
            let mut author_id = |source, post_id, author| {
                let post = artist_archive_fixture(source, post_id, author);
                let (id, _) = posts::upsert(conn, &post, &[])?;
                posts::get(conn, id).map(|post| post.author.unwrap().id)
            };
            Ok([
                author_id("pixiv", "one", "first")?,
                author_id("fanbox", "two", "candidate")?,
                author_id("twitter", "three", "second")?,
                author_id("fanbox", "four", "already-grouped")?,
                author_id("telegram", "anon", "hidden:sender")?,
            ])
        })
        .unwrap();
    let artist = format!("/artists/{first}");
    let accounts = format!("{artist}/accounts");
    let api = format!("/api/v1{accounts}");
    let form = |csrf: &str, action: &str, target: i64| {
        url_form(&[
            ("csrf", csrf),
            ("action", action),
            ("account_id", &target.to_string()),
        ])
    };
    let valid = form(&h.ws.csrf, "link", candidate);
    let guest = test_init_data(9, chrono::Utc::now().timestamp());
    let login = h
        .send(h.post("/app/session", &url_form(&[("init_data", &guest)])))
        .await;
    assert_eq!(login.status(), StatusCode::OK);
    let token = Harness::json(&login)["token"].as_str().unwrap();
    for request in [
        Request::get(format!("{api}?q=candidate"))
            .body(Body::empty())
            .unwrap(),
        Request::post(&api)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(valid.clone()))
            .unwrap(),
        h.bearer(&format!("{api}?q=candidate"), token, None),
        h.bearer(&api, token, Some(&valid)),
    ] {
        assert_eq!(h.send(request).await.status(), StatusCode::UNAUTHORIZED);
    }

    for (action, target, csrf, status) in [
        ("link", candidate, "stale-csrf", StatusCode::BAD_REQUEST),
        ("link", first, &h.ws.csrf, StatusCode::BAD_REQUEST),
        ("unlink", candidate, &h.ws.csrf, StatusCode::BAD_REQUEST),
        ("link", i64::MAX, &h.ws.csrf, StatusCode::NOT_FOUND),
        ("link", hidden, &h.ws.csrf, StatusCode::NOT_FOUND),
    ] {
        let response = h.send(h.post(&accounts, &form(csrf, action, target))).await;
        assert_eq!(response.status(), status, "{action} {target}");
        assert_eq!(artist_account_ids(&h.page(&artist).await), [first]);
    }

    let response = h.send(h.post(&accounts, &valid)).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(Harness::json(&response)["location"], artist);
    let other = format!("/artists/{second}");
    let response = h
        .send(h.post(
            &format!("{other}/accounts"),
            &form(&h.ws.csrf, "link", already_grouped),
        ))
        .await;
    assert_eq!(response.status(), StatusCode::OK);

    let rejected = h
        .send(h.post(&accounts, &form(&h.ws.csrf, "link", already_grouped)))
        .await;
    assert_eq!(rejected.status(), StatusCode::BAD_REQUEST);
    let rejected = h
        .send(h.post(&accounts, &form(&h.ws.csrf, "unlink", already_grouped)))
        .await;
    assert_eq!(rejected.status(), StatusCode::BAD_REQUEST);
    for (path, expected) in [
        (artist, [first, candidate]),
        (other, [second, already_grouped]),
    ] {
        assert_eq!(artist_account_ids(&h.page(&path).await), expected);
    }
}

fn hub_artist_fixture(source: &str, post_id: &str, account: &str, name: &str) -> NormalizedPost {
    let mut post = artist_archive_fixture(source, post_id, account);
    post.author.as_mut().unwrap().name = Some(name.into());
    post
}

#[tokio::test]
async fn artists_index_lists_counts_search_and_unassigned_watches() {
    use nujijushi::db::{posts, watches};

    let h = harness_with("", |cfg| cfg.create_saved_post = false);
    let (standalone, painter) = h
        .state
        .db
        .with(|conn| {
            // An artist that exists only in the source archive.
            let stored = posts::store_import(
                conn,
                &hub_artist_fixture("fanbox", "hub-only", "hub-standalone", "Hub Standalone"),
                &[],
                None,
                false,
                &h.state.cfg,
            )?;
            assert!(stored.post_id.is_none());
            let standalone: i64 = conn.query_row(
                "SELECT id FROM authors WHERE source = 'fanbox' AND source_id = 'hub-standalone'",
                [],
                |row| row.get(0),
            )?;

            posts::upsert(
                conn,
                &hub_artist_fixture("pixiv", "hub-a", "hub-painter", "Hub Painter"),
                &[],
            )?;
            posts::upsert(
                conn,
                &hub_artist_fixture("pixiv", "hub-b", "hub-painter", "Hub Painter"),
                &[],
            )?;
            let painter: i64 = conn.query_row(
                "SELECT id FROM authors WHERE source = 'pixiv' AND source_id = 'hub-painter'",
                [],
                |row| row.get(0),
            )?;
            watches::create_with_author(
                conn,
                "Painter feed",
                "https://x.com/hub_painter/media",
                10,
                Some(painter),
            )?;
            watches::create(conn, "Loose feed", "https://x.com/hub_loose/media", 10)?;
            Ok((standalone, painter))
        })
        .unwrap();

    let index = h.page("/artists").await;
    let row = |page: &serde_json::Value, id: i64| {
        page["artists"]
            .as_array()
            .unwrap()
            .iter()
            .find(|artist| artist["id"] == id)
            .cloned()
            .unwrap_or_else(|| panic!("artist {id} listed"))
    };
    let painter_row = row(&index, painter);
    assert_eq!(painter_row["name"], "Hub Painter");
    assert_eq!(painter_row["source"], "pixiv");
    assert_eq!(painter_row["source_id"], "hub-painter");
    assert_eq!(painter_row["saved"], 2);
    assert_eq!(painter_row["watches"], 1);
    assert_eq!(painter_row["watch_state"], "active");
    assert!(painter_row["source_records"].as_i64().unwrap() >= 2);

    let standalone_row = row(&index, standalone);
    assert_eq!(standalone_row["name"], "Hub Standalone");
    assert_eq!(standalone_row["saved"], 0);
    assert_eq!(standalone_row["watches"], 0);
    assert_eq!(standalone_row["watch_state"], "none");
    assert!(standalone_row["source_records"].as_i64().unwrap() >= 1);

    let loose = index["unassigned"].as_array().unwrap();
    assert_eq!(loose.len(), 1);
    assert_eq!(loose[0]["name"], "Loose feed");
    assert_eq!(loose[0]["source"], "twitter");
    assert!(loose[0]["author_id"].is_null());

    let narrow = h.page("/artists?q=standalone").await;
    assert_eq!(narrow["artists"].as_array().unwrap().len(), 1);
    assert_eq!(narrow["artists"][0]["id"], standalone);
    assert_eq!(narrow["unassigned"].as_array().unwrap().len(), 1);

    let first = h.page("/artists?limit=1").await;
    assert_eq!(first["artists"].as_array().unwrap().len(), 1);
    let cursor = first["next_cursor"].as_i64().unwrap();
    let second = h.page(&format!("/artists?limit=1&cursor={cursor}")).await;
    assert!(second["next_cursor"].is_null());
    let mut seen: Vec<i64> = first["artists"]
        .as_array()
        .unwrap()
        .iter()
        .chain(second["artists"].as_array().unwrap())
        .map(|artist| artist["id"].as_i64().unwrap())
        .collect();
    let mut expected = vec![standalone, painter];
    seen.sort_unstable();
    expected.sort_unstable();
    assert_eq!(seen, expected);
}

#[tokio::test]
async fn artist_profile_is_shared_across_linked_accounts_and_cleared_on_unlink() {
    use nujijushi::db::posts;

    let h = harness();
    let (pixiv, fanbox, pixiv_post) = h
        .state
        .db
        .with(|conn| {
            let mut fixture = |source: &str,
                               post_id: &str,
                               account: &str,
                               url: &str|
             -> nujijushi::error::Result<i64> {
                let mut post = artist_archive_fixture(source, post_id, account);
                post.author.as_mut().unwrap().name = Some("Original Name".into());
                post.author.as_mut().unwrap().url = Some(url.into());
                let (id, _) = posts::upsert(conn, &post, &[])?;
                Ok(id)
            };
            let pixiv_post = fixture("pixiv", "profile-a", "42", "https://www.pixiv.net/users/42")?;
            let fanbox_post = fixture(
                "fanbox",
                "profile-b",
                "profile-creator",
                "https://profile-creator.fanbox.cc",
            )?;
            let pixiv = posts::get(conn, pixiv_post)?.author.unwrap().id;
            let fanbox = posts::get(conn, fanbox_post)?.author.unwrap().id;
            Ok((pixiv, fanbox, pixiv_post))
        })
        .unwrap();
    let hub = format!("/artists/{pixiv}");
    let profile = format!("{hub}/profile");
    let link = url_form(&[
        ("csrf", &h.ws.csrf),
        ("action", "link"),
        ("account_id", &fanbox.to_string()),
    ]);
    assert_eq!(
        h.send(h.post(&format!("{hub}/accounts"), &link))
            .await
            .status(),
        StatusCode::OK
    );

    let page = h.page(&hub).await;
    assert_eq!(page["profile"]["name"], serde_json::Value::Null);
    assert_eq!(page["profile"]["description"], "");
    assert_eq!(page["profile"]["main_source"], "");
    assert_eq!(page["profile"]["gallery_enabled"], false);
    let suggestions = page["watch_suggestions"].as_array().unwrap();
    assert!(suggestions.iter().any(|suggestion| {
        suggestion["url"] == "https://www.pixiv.net/users/42/artworks"
            && suggestion["source"] == "pixiv"
            && suggestion["watch_id"].is_null()
    }));

    let save = url_form(&[
        ("csrf", &h.ws.csrf),
        ("name", "  Grouped Name  "),
        ("description", "Only admins see this"),
        ("main_source", &format!("account:{fanbox}")),
    ]);
    let saved = h.send(h.post(&profile, &save)).await;
    assert_eq!(saved.status(), StatusCode::OK);
    assert_eq!(Harness::message(&saved), "Artist profile saved");
    assert_eq!(Harness::json(&saved)["location"], hub);

    // Any linked account opens the same profile; the representative stays fixed.
    let alias = h.page(&format!("/artists/{fanbox}")).await;
    assert_eq!(alias["artist"]["id"], pixiv);
    assert_eq!(alias["artist"]["name"], "Grouped Name");
    assert_eq!(alias["profile"]["name"], "Grouped Name");
    assert_eq!(alias["profile"]["description"], "Only admins see this");
    assert_eq!(alias["profile"]["main_source"], format!("account:{fanbox}"));
    assert_eq!(
        alias["accounts"].as_array().unwrap().len(),
        2,
        "the alias page lists the whole group"
    );

    // Only accounts in this group and selectable URLs are accepted.
    for main in [
        "account:999999",
        "watch:999999",
        "gallery:1",
        "account:",
        "junk",
    ] {
        let bad = url_form(&[
            ("csrf", &h.ws.csrf),
            ("name", "Grouped Name"),
            ("description", "Only admins see this"),
            ("main_source", main),
        ]);
        assert_eq!(
            h.send(h.post(&profile, &bad)).await.status(),
            StatusCode::BAD_REQUEST,
            "{main}"
        );
    }
    let stale = url_form(&[("csrf", "stale"), ("name", "Grouped Name")]);
    assert_eq!(
        h.send(h.post(&profile, &stale)).await.status(),
        StatusCode::BAD_REQUEST
    );

    // The selected main source is the caption credit, independent of the
    // artwork's own source link.
    h.add_channel().await;
    let detail = h.page(&format!("/posts/{pixiv_post}")).await;
    let caption = detail["captions"][0]["caption"].as_str().unwrap();
    assert!(
        caption.contains("<a href=\"https://profile-creator.fanbox.cc/\">Grouped Name</a>"),
        "{caption}"
    );

    // Clearing the name restores the original account name.
    let clear = url_form(&[
        ("csrf", &h.ws.csrf),
        ("name", ""),
        ("description", ""),
        ("main_source", ""),
    ]);
    assert_eq!(
        h.send(h.post(&profile, &clear)).await.status(),
        StatusCode::OK
    );
    let page = h.page(&hub).await;
    assert_eq!(page["artist"]["name"], "Original Name");
    assert_eq!(page["profile"]["name"], serde_json::Value::Null);
    assert_eq!(page["profile"]["main_source"], "");
    let detail = h.page(&format!("/posts/{pixiv_post}")).await;
    let caption = detail["captions"][0]["caption"].as_str().unwrap();
    assert!(caption.contains("Original Name"), "{caption}");
    assert!(!caption.contains("profile-creator.fanbox.cc"), "{caption}");
}

#[tokio::test]
async fn artist_gallery_caption_link_names_its_channel_and_source_account() {
    let h = harness_with("", |cfg| {
        cfg.artist_gallery_url = Some("https://t.me/archive_bot".into());
    });
    let channel = h.add_channel().await;
    let post = h.post_only("gallery-link").await;
    let detail = h.page(&format!("/posts/{post}")).await;
    let caption = detail["captions"][0]["caption"].as_str().unwrap();
    let expected = format!(
        "<a href=\"https://t.me/archive_bot?startapp=artist_{}_{}\">Test Artist</a>",
        channel.id,
        detail["post"]["artist_id"].as_i64().unwrap()
    );
    assert!(caption.contains(&expected), "{caption}");

    // A selected main source wins over the channel gallery.
    let artist = detail["post"]["artist_id"].as_i64().unwrap();
    let save = url_form(&[
        ("csrf", &h.ws.csrf),
        ("name", ""),
        ("description", ""),
        ("main_source", &format!("account:{artist}")),
    ]);
    let refused = h
        .send(h.post(&format!("/artists/{artist}/profile"), &save))
        .await;
    // The test artist has no plain profile URL, so the chart refuses it.
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn artist_gallery_url_fills_the_bot_username_from_the_transport() {
    let h = harness_with("", |cfg| {
        cfg.artist_gallery_url = Some("https://t.me/{bot_username}/gallery".into());
    });
    let channel = h.add_channel().await;
    let post = h.post_only("gallery-resolved-link").await;
    let detail = h.page(&format!("/posts/{post}")).await;
    let caption = detail["captions"][0]["caption"].as_str().unwrap();
    let expected = format!(
        "<a href=\"https://t.me/mock_bot/gallery?startapp=artist_{}_{}\">Test Artist</a>",
        channel.id,
        detail["post"]["artist_id"].as_i64().unwrap()
    );
    assert!(
        caption.contains(&expected),
        "{caption} should link through the getMe identity"
    );
    // The resolved username is cached for later previews.
    let again = h.page(&format!("/posts/{post}")).await;
    assert_eq!(
        again["captions"][0]["caption"],
        detail["captions"][0]["caption"]
    );
}

#[tokio::test]
async fn artist_page_quick_watch_uses_supported_account_profiles() {
    use nujijushi::db::{posts, watches};

    let h = harness();
    let (pixiv, fanbox) = h
        .state
        .db
        .with(|conn| {
            let mut fixture = |source: &str,
                               post_id: &str,
                               account: &str,
                               url: &str|
             -> nujijushi::error::Result<i64> {
                let mut post = artist_archive_fixture(source, post_id, account);
                post.author.as_mut().unwrap().url = Some(url.into());
                let (id, _) = posts::upsert(conn, &post, &[])?;
                Ok(posts::get(conn, id)?.author.unwrap().id)
            };
            // Artist pages created by hand have no upstream account; imported
            // accounts supply the profile URL the quick watch derives from.
            let pixiv = fixture("pixiv", "quick-a", "77", "https://www.pixiv.net/users/77")?;
            let fanbox = fixture(
                "fanbox",
                "quick-b",
                "quick-creator",
                "https://quick-creator.fanbox.cc",
            )?;
            watches::create(
                conn,
                "Loose pixiv",
                "https://www.pixiv.net/users/77/artworks",
                10,
            )?;
            Ok((pixiv, fanbox))
        })
        .unwrap();
    let hub = format!("/artists/{pixiv}");
    let link = url_form(&[
        ("csrf", &h.ws.csrf),
        ("action", "link"),
        ("account_id", &fanbox.to_string()),
    ]);
    assert_eq!(
        h.send(h.post(&format!("{hub}/accounts"), &link))
            .await
            .status(),
        StatusCode::OK
    );
    let page = h.page(&hub).await;
    let suggestions = page["watch_suggestions"].as_array().unwrap();
    let pixiv_suggestion = suggestions
        .iter()
        .find(|suggestion| suggestion["url"] == "https://www.pixiv.net/users/77/artworks")
        .expect("pixiv suggestion");
    assert_eq!(pixiv_suggestion["source"], "pixiv");
    assert!(
        pixiv_suggestion["watch_id"].as_i64().unwrap() > 0,
        "the existing unattached feed is offered for attach"
    );
    let fanbox_suggestion = suggestions
        .iter()
        .find(|suggestion| suggestion["url"] == "https://quick-creator.fanbox.cc/posts")
        .expect("fanbox suggestion");
    assert_eq!(fanbox_suggestion["source"], "fanbox");
    assert!(fanbox_suggestion["watch_id"].is_null());

    let attach = url_form(&[
        ("csrf", &h.ws.csrf),
        ("action", "attach"),
        (
            "watch_id",
            &pixiv_suggestion["watch_id"].as_i64().unwrap().to_string(),
        ),
    ]);
    let attached = h.send(h.post(&format!("{hub}/watches"), &attach)).await;
    assert_eq!(attached.status(), StatusCode::OK);
    assert_eq!(Harness::message(&attached), "Watch attached to artist");

    let add = url_form(&[
        ("csrf", &h.ws.csrf),
        ("action", "add"),
        ("url", "https://quick-creator.fanbox.cc/posts"),
        ("name", "Quick creator"),
        ("initial_batch", "25"),
    ]);
    let added = h.send(h.post(&format!("{hub}/watches"), &add)).await;
    assert_eq!(added.status(), StatusCode::OK);
    assert_eq!(Harness::message(&added), "Watch added");
    let page = h.page(&hub).await;
    assert_eq!(page["watch_suggestions"], serde_json::json!([]));
    assert_eq!(page["watches"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn artist_merge_suggests_by_name_or_artwork_and_joins_whole_artists() {
    use std::collections::HashMap;

    use nujijushi::db::posts;

    let h = harness();
    let state = &h.state;
    let fixture: HashMap<&'static str, (i64, i64)> = h
        .state
        .db
        .with(|conn| -> nujijushi::error::Result<_> {
            let mut make = |source: &str,
                            source_id: &str,
                            account: &str,
                            name: &str,
                            bytes: &[u8]|
             -> nujijushi::error::Result<(i64, i64)> {
                let mut post = NormalizedPost::new(source, source_id);
                post.title = Some(format!("{name} artwork"));
                post.author = Some(PostAuthor {
                    source_id: account.into(),
                    name: Some(name.into()),
                    handle: None,
                    url: None,
                });
                let blob = state.blobs.ingest_bytes(bytes, "png")?;
                let media = vec![NewMedia {
                    blob_hash: blob.hash,
                    ext: blob.ext,
                    mime: None,
                    width: blob.width,
                    height: blob.height,
                    bytes: blob.bytes,
                    is_video: false,
                    poster_hash: None,
                    sensitive: false,
                    meta_json: None,
                }];
                let (post_id, _) = posts::upsert(conn, &post, &media)?;
                let author = posts::get(conn, post_id)?.author.expect("artist");
                Ok((post_id, author.id))
            };
            Ok([
                (
                    "pixiv",
                    make(
                        "pixiv",
                        "merge-a",
                        "pixiv-a",
                        "Twin Artist",
                        b"shared merge artwork",
                    )?,
                ),
                (
                    "twitter",
                    make(
                        "twitter",
                        "merge-b",
                        "twitter-b",
                        "Twin Artist",
                        b"twitter-only artwork",
                    )?,
                ),
                (
                    "fanbox",
                    make(
                        "fanbox",
                        "merge-c",
                        "fanbox-c",
                        "Other Name",
                        b"shared merge artwork",
                    )?,
                ),
                (
                    "local",
                    make(
                        "local",
                        "merge-d",
                        "local-d",
                        "Unrelated Artist",
                        b"unrelated artwork",
                    )?,
                ),
            ]
            .into_iter()
            .collect())
        })
        .unwrap();
    let (_, a) = fixture["pixiv"];
    let (_, b) = fixture["twitter"];
    let (_, c) = fixture["fanbox"];
    let (_, d) = fixture["local"];

    // The shared image was never fingerprinted; exact matches still find it.
    let candidates_page = h.page(&format!("/artists/{a}/merge")).await;
    assert_eq!(candidates_page["remaining_accounts"], 15);
    let candidates = candidates_page["candidates"].as_array().unwrap();
    assert_eq!(candidates.len(), 2, "{candidates:?}");
    let by_id = |id: i64| {
        candidates
            .iter()
            .find(|candidate| candidate["id"] == id)
            .unwrap_or_else(|| panic!("candidate {id} missing: {candidates:?}"))
    };
    let b_candidate = by_id(b);
    assert_eq!(b_candidate["same_name"], true);
    assert_eq!(b_candidate["matching_artwork"], 0);
    assert_eq!(b_candidate["accounts"], 1);
    assert_eq!(b_candidate["saved"], 1);
    assert_eq!(b_candidate["sources"], serde_json::json!(["twitter"]));
    let c_candidate = by_id(c);
    assert_eq!(c_candidate["same_name"], false);
    assert_eq!(c_candidate["matching_artwork"], 1);
    assert_eq!(c_candidate["saved"], 1);
    assert_eq!(c_candidate["sources"], serde_json::json!(["fanbox"]));
    assert_eq!(candidates[0]["id"], c, "artwork matches rank first");
    assert!(!candidates.iter().any(|candidate| candidate["id"] == d));
    assert!(!candidates.iter().any(|candidate| candidate["id"] == a));

    // Search finds artists outside the suggestions and never returns this one.
    let found = h.page(&format!("/artists/{a}/merge?q=Unrelated")).await;
    assert_eq!(found["candidates"].as_array().unwrap().len(), 1);
    assert_eq!(found["candidates"][0]["id"], d);
    let found = h.page(&format!("/artists/{a}/merge?q=twitter-b")).await;
    assert_eq!(found["candidates"].as_array().unwrap().len(), 1);
    assert_eq!(found["candidates"][0]["id"], b);
    let found = h.page(&format!("/artists/{a}/merge?q=Twin+Artist")).await;
    assert_eq!(found["candidates"].as_array().unwrap().len(), 1);
    assert_eq!(found["candidates"][0]["id"], b);

    // Curate the opened artist and give the other artist a watch it owns.
    let profile = url_form(&[
        ("csrf", &h.ws.csrf),
        ("name", "Curated Twin"),
        ("description", ""),
        ("main_source", ""),
    ]);
    assert_eq!(
        h.send(h.post(&format!("/artists/{a}/profile"), &profile))
            .await
            .status(),
        StatusCode::OK
    );
    let tags = url_form(&[
        ("csrf", &h.ws.csrf),
        ("action", "replace_artist_tags"),
        ("tags", "shared_tag"),
    ]);
    assert_eq!(
        h.send(h.post(&format!("/artists/{a}/tags"), &tags))
            .await
            .status(),
        StatusCode::OK
    );
    let c_profile = url_form(&[
        ("csrf", &h.ws.csrf),
        ("name", "Dormant Fanbox Name"),
        ("description", "Dormant note"),
        ("main_source", ""),
    ]);
    assert_eq!(
        h.send(h.post(&format!("/artists/{c}/profile"), &c_profile))
            .await
            .status(),
        StatusCode::OK
    );
    let add_watch = url_form(&[
        ("csrf", &h.ws.csrf),
        ("action", "add"),
        ("url", "https://x.com/merge_feed/media"),
    ]);
    assert_eq!(
        h.send(h.post(&format!("/artists/{c}/watches"), &add_watch))
            .await
            .status(),
        StatusCode::OK
    );

    let merge =
        |candidate: i64| url_form(&[("csrf", &h.ws.csrf), ("artist_id", &candidate.to_string())]);
    let merged = h
        .send(h.post(&format!("/artists/{a}/merge"), &merge(b)))
        .await;
    assert_eq!(merged.status(), StatusCode::OK);
    assert_eq!(
        Harness::message(&merged),
        "Merged 1 account into Curated Twin"
    );
    assert_eq!(Harness::json(&merged)["location"], format!("/artists/{a}"));
    let page = h.page(&format!("/artists/{a}")).await;
    assert_eq!(page["artist"]["id"], a);
    assert_eq!(page["artist"]["name"], "Curated Twin");
    assert_eq!(page["profile"]["name"], "Curated Twin");
    assert_eq!(page["artist_tags"], serde_json::json!(["shared_tag"]));
    assert_eq!(page["saved"].as_array().unwrap().len(), 2);
    let accounts = artist_account_ids(&page);
    assert_eq!(accounts.len(), 2);
    assert!(accounts.contains(&a) && accounts.contains(&b));
    // The old artist URL still opens the merged artist.
    let alias = h.page(&format!("/artists/{b}")).await;
    assert_eq!(alias["artist"]["id"], a);
    assert_eq!(alias["artist"]["name"], "Curated Twin");
    assert_eq!(artist_account_ids(&alias).len(), 2);

    let suggestions = h.page(&format!("/artists/{a}/merge")).await;
    assert_eq!(suggestions["remaining_accounts"], 14);
    let candidates = suggestions["candidates"].as_array().unwrap();
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0]["id"], c);

    // Merging the other artist also brings its watched feed under this page,
    // without disturbing the shared profile or tags.
    let merged = h
        .send(h.post(&format!("/artists/{b}/merge"), &merge(c)))
        .await;
    assert_eq!(merged.status(), StatusCode::OK);
    assert_eq!(
        Harness::message(&merged),
        "Merged 1 account into Curated Twin"
    );
    let page = h.page(&format!("/artists/{a}")).await;
    let accounts = artist_account_ids(&page);
    assert_eq!(accounts.len(), 3);
    assert!(accounts.contains(&a) && accounts.contains(&b) && accounts.contains(&c));
    assert_eq!(page["saved"].as_array().unwrap().len(), 3);
    assert_eq!(page["profile"]["name"], "Curated Twin");
    assert_eq!(page["artist_tags"], serde_json::json!(["shared_tag"]));
    assert_eq!(page["watches"].as_array().unwrap().len(), 1);
    assert_eq!(page["artist"]["id"], a);
    let alias = h.page(&format!("/artists/{c}")).await;
    assert_eq!(alias["artist"]["id"], a);
    assert_eq!(alias["artist"]["name"], "Curated Twin");
    assert_eq!(alias["profile"]["description"], "");

    // Repeating the merge, merging into itself, unknown targets, stale CSRF,
    // and unauthenticated callers are all refused without changing the group.
    for (target, status) in [(c, StatusCode::BAD_REQUEST), (a, StatusCode::BAD_REQUEST)] {
        let refused = h
            .send(h.post(&format!("/artists/{a}/merge"), &merge(target)))
            .await;
        assert_eq!(refused.status(), status);
    }
    let missing = h
        .send(h.post(&format!("/artists/{a}/merge"), &merge(999_999)))
        .await;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    let stale = url_form(&[("csrf", "stale"), ("artist_id", &c.to_string())]);
    assert_eq!(
        h.send(h.post(&format!("/artists/{a}/merge"), &stale))
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    let anonymous = Request::get(format!("/api/v1/artists/{a}/merge"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(h.send(anonymous).await.status(), StatusCode::UNAUTHORIZED);

    // Unlinking restores the moved account's own dormant profile.
    let unlink = url_form(&[
        ("csrf", &h.ws.csrf),
        ("action", "unlink"),
        ("account_id", &c.to_string()),
    ]);
    assert_eq!(
        h.send(h.post(&format!("/artists/{a}/accounts"), &unlink))
            .await
            .status(),
        StatusCode::OK
    );
    let restored = h.page(&format!("/artists/{c}")).await;
    assert_eq!(restored["artist"]["id"], c);
    assert_eq!(restored["artist"]["name"], "Dormant Fanbox Name");
    assert_eq!(restored["profile"]["description"], "Dormant note");
    assert_eq!(restored["saved"].as_array().unwrap().len(), 1);
    assert_eq!(restored["watches"].as_array().unwrap().len(), 1);
    assert_eq!(artist_account_ids(&restored), [c]);
    let remaining = h.page(&format!("/artists/{a}")).await;
    assert_eq!(artist_account_ids(&remaining), [a, b]);
}

#[tokio::test]
async fn artist_creation_makes_a_name_only_artist_ready_for_sources_and_tags() {
    use nujijushi::db::posts;

    let h = harness();
    let unsigned = Request::post("/api/v1/artists")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from("name=Paper+Bird"))
        .unwrap();
    assert_eq!(h.send(unsigned).await.status(), StatusCode::UNAUTHORIZED);

    let long_name = "x".repeat(101);
    for (csrf, name, status) in [
        ("stale-csrf", "Paper Bird", StatusCode::BAD_REQUEST),
        (&h.ws.csrf, "   ", StatusCode::BAD_REQUEST),
        (&h.ws.csrf, long_name.as_str(), StatusCode::BAD_REQUEST),
    ] {
        let form = url_form(&[("csrf", csrf), ("name", name)]);
        let response = h.send(h.post("/artists", &form)).await;
        assert_eq!(response.status(), status, "{name}");
    }

    let form = url_form(&[("csrf", &h.ws.csrf), ("name", "  Paper Bird  ")]);
    let created = h.send(h.post("/artists", &form)).await;
    assert_eq!(created.status(), StatusCode::OK);
    assert_eq!(Harness::message(&created), "Artist \"Paper Bird\" created");
    let location = Harness::json(&created)["location"]
        .as_str()
        .unwrap()
        .to_string();
    let id: i64 = location.rsplit('/').next().unwrap().parse().unwrap();
    assert_eq!(location, format!("/artists/{id}"));

    let page = h.page(&location).await;
    assert_eq!(page["artist"]["id"], id);
    assert_eq!(page["artist"]["name"], "Paper Bird");
    assert_eq!(page["artist"]["source"], "manual");
    assert!(
        page["artist"]["source_id"]
            .as_str()
            .unwrap()
            .starts_with("artist-")
    );
    assert!(page["artist"]["url"].is_null());
    assert_eq!(page["accounts"].as_array().unwrap().len(), 1);
    assert_eq!(page["accounts"][0]["id"], id);
    assert_eq!(page["can_edit_tags"], true);
    assert_eq!(page["artist_tags"], serde_json::json!([]));
    assert_eq!(page["saved"], serde_json::json!([]));
    assert_eq!(page["sources"], serde_json::json!([]));
    assert_eq!(page["watches"], serde_json::json!([]));

    let index = h.page("/artists?q=Paper+Bird").await;
    assert_eq!(index["artists"].as_array().unwrap().len(), 1);
    let row = &index["artists"][0];
    assert_eq!(row["id"], id);
    assert_eq!(row["name"], "Paper Bird");
    assert_eq!(row["source"], "manual");
    assert_eq!(row["saved"], 0);
    assert_eq!(row["watches"], 0);
    assert_eq!(row["watch_state"], "none");

    // A watched source can be added before any import; leaving the name empty
    // falls back to the feed URL the way the import box does.
    let feed = "https://x.com/paper_bird/media";
    let add = url_form(&[("csrf", &h.ws.csrf), ("action", "add"), ("url", feed)]);
    let added = h
        .send(h.post(&format!("/artists/{id}/watches"), &add))
        .await;
    assert_eq!(added.status(), StatusCode::OK);
    let page = h.page(&location).await;
    assert_eq!(page["watches"].as_array().unwrap().len(), 1);
    assert_eq!(page["watches"][0]["name"], feed);
    assert_eq!(page["watches"][0]["author_id"], id);

    // Tags can be set before the first account or import is linked.
    let tagged = url_form(&[
        ("csrf", &h.ws.csrf),
        ("action", "replace_artist_tags"),
        ("tags", "sketch, scenery"),
    ]);
    let saved = h
        .send(h.post(&format!("/artists/{id}/tags"), &tagged))
        .await;
    assert_eq!(saved.status(), StatusCode::OK);

    // Adding a watched source does not reattribute what it discovers: imported
    // posts keep their own source author until an operator links that account.
    let (imported_post, imported) = h
        .state
        .db
        .with(|conn| {
            let (post, _) = posts::upsert(
                conn,
                &artist_archive_fixture("twitter", "manual-link", "paper-bird"),
                &[],
            )?;
            Ok((post, posts::get(conn, post)?.author.unwrap().id))
        })
        .unwrap();
    let page = h.page(&location).await;
    assert_eq!(page["saved"], serde_json::json!([]));
    assert_eq!(artist_account_ids(&page), [id]);
    let separate = h.page("/artists?q=paper-bird").await;
    assert_eq!(separate["artists"].as_array().unwrap().len(), 1);
    assert_eq!(separate["artists"][0]["id"], imported);

    let link = url_form(&[
        ("csrf", &h.ws.csrf),
        ("action", "link"),
        ("account_id", &imported.to_string()),
    ]);
    let linked = h
        .send(h.post(&format!("/artists/{id}/accounts"), &link))
        .await;
    assert_eq!(linked.status(), StatusCode::OK);
    let page = h.page(&location).await;
    let mut accounts = artist_account_ids(&page);
    accounts.sort_unstable();
    let mut expected = vec![id, imported];
    expected.sort_unstable();
    assert_eq!(accounts, expected);
    assert_eq!(page["artist"]["source"], "manual");
    assert_eq!(page["artist"]["name"], "Paper Bird");
    assert_eq!(page["saved"][0]["id"], imported_post);
    let imported_page = h.page(&format!("/artists/{imported}")).await;
    assert_eq!(imported_page["can_edit_tags"], true);
    assert_eq!(
        imported_page["artist_tags"],
        serde_json::json!(["scenery", "sketch"])
    );
    assert_eq!(imported_page["artist"], page["artist"]);
    let detail = h.page(&format!("/posts/{imported_post}")).await;
    assert_eq!(detail["post"]["artist_tags"], imported_page["artist_tags"]);
    assert_eq!(detail["post"]["artist_id"], id);
}

#[tokio::test]
async fn artist_page_combines_watches_and_shares_artist_tags() {
    use nujijushi::db::{posts, watches};

    let h = harness();
    let (painter, sculptor, painter_saved, hidden) = h
        .state
        .db
        .with(|conn| {
            let (painter_saved, _) = posts::upsert(
                conn,
                &hub_artist_fixture("pixiv", "page-a", "page-painter", "Page Painter"),
                &[],
            )?;
            let (sculptor_saved, _) = posts::upsert(
                conn,
                &hub_artist_fixture("fanbox", "page-b", "page-sculptor", "Page Sculptor"),
                &[],
            )?;
            let painter = posts::get(conn, painter_saved)?.author.unwrap().id;
            let sculptor = posts::get(conn, sculptor_saved)?.author.unwrap().id;
            watches::create_with_author(
                conn,
                "Painter feed",
                "https://x.com/page_painter/media",
                10,
                Some(painter),
            )?;
            watches::create_with_author(
                conn,
                "Sculptor feed",
                "https://x.com/page_sculptor/media",
                10,
                Some(sculptor),
            )?;
            let (hidden_saved, _) = posts::upsert(
                conn,
                &hub_artist_fixture("telegram", "anon", "hidden:sender", "Hidden Sender"),
                &[],
            )?;
            let hidden = posts::get(conn, hidden_saved)?.author.unwrap().id;
            Ok((painter, sculptor, painter_saved, hidden))
        })
        .unwrap();
    let hub = format!("/artists/{painter}");
    // Link the accounts through the management API, exactly as the UI does.
    let link = url_form(&[
        ("csrf", &h.ws.csrf),
        ("action", "link"),
        ("account_id", &sculptor.to_string()),
    ]);
    let linked = h.send(h.post(&format!("{hub}/accounts"), &link)).await;
    assert_eq!(linked.status(), StatusCode::OK);

    let page = h.page(&hub).await;
    assert_eq!(page["can_edit_tags"], true);
    assert_eq!(page["artist_tags"], serde_json::json!([]));
    let names: Vec<&str> = page["watches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|watch| watch["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Painter feed", "Sculptor feed"]);
    assert_eq!(page["watches"][0]["author_id"], painter);
    assert_eq!(page["watches"][1]["author_id"], sculptor);

    let form = url_form(&[
        ("csrf", &h.ws.csrf),
        ("action", "replace_artist_tags"),
        ("tags", "landscape, shared_source"),
    ]);
    let saved = h.send(h.post(&format!("{hub}/tags"), &form)).await;
    assert_eq!(saved.status(), StatusCode::OK);
    assert_eq!(Harness::json(&saved)["location"], hub);
    assert_eq!(Harness::message(&saved), "artist tags saved");

    let page = h.page(&hub).await;
    assert_eq!(
        page["artist_tags"],
        serde_json::json!(["landscape", "shared_source"])
    );
    // Either account opens the same editable list and aggregate watch status.
    let sculptor_page = h.page(&format!("/artists/{sculptor}")).await;
    assert_eq!(sculptor_page["can_edit_tags"], true);
    assert_eq!(sculptor_page["artist_tags"], page["artist_tags"]);
    let paused = page["watches"][1]["id"].as_i64().unwrap();
    h.state
        .db
        .with(|conn| watches::set_enabled(conn, paused, false))
        .unwrap();
    for search in [
        "Page",
        "Sculptor",
        "page-sculptor",
        "page_sculptor",
        "fanbox",
    ] {
        let index = h.page(&format!("/artists?limit=1&q={search}")).await;
        assert!(index["next_cursor"].is_null());
        let row = &index["artists"][0];
        assert_eq!(row["id"], painter);
        assert_eq!(row["sources"], serde_json::json!(["pixiv", "fanbox"]));
        assert_eq!(row["watches"], 2);
        assert_eq!(row["watch_state"], "mixed");
        assert_eq!(row["saved"], 2);
        assert_eq!(row["source_records"], 2);
    }
    // The saved post inherits the artist tag with artist provenance.
    let detail = h.page(&format!("/posts/{painter_saved}")).await;
    let inherited = detail["post"]["tags"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tag| tag["name"] == "landscape")
        .cloned()
        .unwrap();
    assert_eq!(inherited["artist"], true);

    let clear = url_form(&[
        ("csrf", &h.ws.csrf),
        ("action", "replace_artist_tags"),
        ("tags", ""),
    ]);
    let cleared = h.send(h.post(&format!("{hub}/tags"), &clear)).await;
    assert_eq!(cleared.status(), StatusCode::OK);
    assert_eq!(h.page(&hub).await["artist_tags"], serde_json::json!([]));

    // The anonymous account cannot carry tags and is not an artist page.
    let refused = h.send(h.get(&format!("/artists/{hidden}"))).await;
    assert_eq!(refused.status(), StatusCode::NOT_FOUND);
    let tags = url_form(&[
        ("csrf", &h.ws.csrf),
        ("action", "replace_artist_tags"),
        ("tags", "landscape"),
    ]);
    let refused = h
        .send(h.post(&format!("/artists/{hidden}/tags"), &tags))
        .await;
    assert_eq!(refused.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn artist_watch_actions_add_attach_pause_and_detach_feeds() {
    use nujijushi::db::{posts, watches};

    let h = harness();
    let (painter, sculptor, outsider) = h
        .state
        .db
        .with(|conn| {
            let mut author_id = |source, post_id, account, name| {
                let (id, _) = posts::upsert(
                    conn,
                    &hub_artist_fixture(source, post_id, account, name),
                    &[],
                )?;
                posts::get(conn, id).map(|post| post.author.unwrap().id)
            };
            let painter = author_id("pixiv", "watch-a", "watch-painter", "Watch Painter")?;
            let sculptor = author_id("fanbox", "watch-b", "watch-sculptor", "Watch Sculptor")?;
            let outsider = author_id("twitter", "watch-c", "watch-outsider", "Watch Outsider")?;
            watches::create_with_author(
                conn,
                "Sculptor feed",
                "https://x.com/watch_sculptor/media",
                10,
                Some(sculptor),
            )?;
            watches::create_with_author(
                conn,
                "Outsider feed",
                "https://x.com/watch_outsider/media",
                10,
                Some(outsider),
            )?;
            watches::create(conn, "Loose feed", "https://x.com/watch_loose/media", 10)?;
            Ok((painter, sculptor, outsider))
        })
        .unwrap();
    let hub = format!("/artists/{painter}");
    let feeds = format!("{hub}/watches");
    // Group the painter and sculptor through the management API, as the UI does.
    let link = url_form(&[
        ("csrf", &h.ws.csrf),
        ("action", "link"),
        ("account_id", &sculptor.to_string()),
    ]);
    let linked = h.send(h.post(&format!("{hub}/accounts"), &link)).await;
    assert_eq!(linked.status(), StatusCode::OK);

    // add: the name defaults to the URL itself when the form leaves it empty
    let add = url_form(&[
        ("csrf", &h.ws.csrf),
        ("action", "add"),
        ("url", "https://x.com/watch_painter/media"),
    ]);
    let added = h.send(h.post(&feeds, &add)).await;
    assert_eq!(added.status(), StatusCode::OK);
    assert_eq!(Harness::message(&added), "Watch added");
    assert_eq!(Harness::json(&added)["location"], hub);
    let duplicate = h.send(h.post(&feeds, &add)).await;
    assert_eq!(duplicate.status(), StatusCode::OK);
    assert_eq!(Harness::message(&duplicate), "This feed is already watched");

    let loose = h
        .state
        .db
        .with(|conn| {
            let watch = watches::list(conn)?
                .into_iter()
                .find(|watch| watch.name == "Loose feed")
                .unwrap();
            let painter_feed = watches::list(conn)?
                .into_iter()
                .find(|watch| watch.url == "https://x.com/watch_painter/media")
                .unwrap();
            assert_eq!(painter_feed.author_id, Some(painter));
            assert_eq!(painter_feed.name, "https://x.com/watch_painter/media");
            Ok(watch.id)
        })
        .unwrap();

    let attach = url_form(&[
        ("csrf", &h.ws.csrf),
        ("action", "attach"),
        ("watch_id", &loose.to_string()),
    ]);
    let attached = h.send(h.post(&feeds, &attach)).await;
    assert_eq!(attached.status(), StatusCode::OK);
    assert_eq!(Harness::message(&attached), "Watch attached to artist");
    let again = h.send(h.post(&feeds, &attach)).await;
    assert_eq!(again.status(), StatusCode::OK);
    assert_eq!(
        Harness::message(&again),
        "Watch already attached to this artist"
    );
    assert!(
        !h.page("/artists").await["unassigned"]
            .as_array()
            .unwrap()
            .iter()
            .any(|watch| watch["id"] == loose)
    );

    // pause and resume cover the whole linked group, not just the opened account
    let pause = url_form(&[("csrf", &h.ws.csrf), ("action", "pause_all")]);
    let paused = h.send(h.post(&feeds, &pause)).await;
    assert_eq!(paused.status(), StatusCode::OK);
    assert_eq!(Harness::message(&paused), "3 watches paused");
    h.state
        .db
        .with(|conn| {
            for (url, enabled) in [
                ("https://x.com/watch_painter/media", false),
                ("https://x.com/watch_loose/media", false),
                ("https://x.com/watch_sculptor/media", false),
                ("https://x.com/watch_outsider/media", true),
            ] {
                let stored: bool = conn.query_row(
                    "SELECT enabled FROM watched_sources WHERE url = ?1",
                    [url],
                    |row| row.get::<_, i64>(0).map(|flag| flag != 0),
                )?;
                assert_eq!(stored, enabled, "{url}");
            }
            Ok::<_, nujijushi::error::Error>(())
        })
        .unwrap();
    let resume = url_form(&[
        ("csrf", &h.ws.csrf),
        ("action", "resume_all"),
        ("view", "sources"),
    ]);
    let resumed = h.send(h.post(&feeds, &resume)).await;
    assert_eq!(resumed.status(), StatusCode::OK);
    assert_eq!(Harness::message(&resumed), "3 watches resumed");
    assert_eq!(
        Harness::json(&resumed)["location"],
        format!("{hub}?view=sources")
    );

    // detach returns the feed to the unassigned list; another artist cannot
    let detach = url_form(&[
        ("csrf", &h.ws.csrf),
        ("action", "detach"),
        ("watch_id", &loose.to_string()),
    ]);
    let detached = h.send(h.post(&feeds, &detach)).await;
    assert_eq!(detached.status(), StatusCode::OK);
    assert_eq!(Harness::message(&detached), "Watch detached from artist");
    assert!(
        h.page("/artists").await["unassigned"]
            .as_array()
            .unwrap()
            .iter()
            .any(|watch| watch["id"] == loose)
    );
    let refused = h
        .send(h.post(&format!("/artists/{outsider}/watches"), &detach))
        .await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);

    let outsider_feed = h
        .state
        .db
        .with(|conn| {
            watches::list(conn)?
                .into_iter()
                .find(|watch| watch.name == "Outsider feed")
                .map(|watch| watch.id)
                .ok_or_else(|| nujijushi::error::Error::other("missing fixture"))
        })
        .unwrap();
    let steal = url_form(&[
        ("csrf", &h.ws.csrf),
        ("action", "attach"),
        ("watch_id", &outsider_feed.to_string()),
    ]);
    let stolen = h.send(h.post(&feeds, &steal)).await;
    assert_eq!(stolen.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        Harness::message(&stolen),
        "This watch already belongs to another artist"
    );
    // A missing watch id never reaches the database as a change.
    let missing = url_form(&[("csrf", &h.ws.csrf), ("action", "detach")]);
    let refused = h.send(h.post(&feeds, &missing)).await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn artist_hub_endpoints_reject_unauthorized_requests() {
    use nujijushi::db::posts;

    let h = harness();
    let artist = h
        .state
        .db
        .with(|conn| {
            let (saved, _) = posts::upsert(
                conn,
                &hub_artist_fixture("pixiv", "auth-a", "auth-artist", "Auth Artist"),
                &[],
            )?;
            Ok(posts::get(conn, saved)?.author.unwrap().id)
        })
        .unwrap();
    let guest = test_init_data(9, chrono::Utc::now().timestamp());
    let login = h
        .send(h.post("/app/session", &url_form(&[("init_data", &guest)])))
        .await;
    assert_eq!(login.status(), StatusCode::OK);
    let token = Harness::json(&login)["token"].as_str().unwrap();

    let feeds = format!("/api/v1/artists/{artist}/watches");
    let tags = format!("/api/v1/artists/{artist}/tags");
    let merge = format!("/api/v1/artists/{artist}/merge");
    let merge_form = url_form(&[("artist_id", &artist.to_string())]);
    let add = url_form(&[
        ("action", "add"),
        ("url", "https://x.com/auth_artist/media"),
    ]);
    let replace = url_form(&[("action", "replace_artist_tags"), ("tags", "landscape")]);
    for request in [
        Request::get("/api/v1/artists").body(Body::empty()).unwrap(),
        h.bearer("/api/v1/artists", token, None),
        Request::get(&merge).body(Body::empty()).unwrap(),
        h.bearer(&merge, token, Some(&merge_form)),
        Request::post(&tags)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(replace.clone()))
            .unwrap(),
        h.bearer(&feeds, token, Some(&add)),
        h.bearer(&tags, token, Some(&replace)),
    ] {
        assert_eq!(h.send(request).await.status(), StatusCode::UNAUTHORIZED);
    }

    let stale = url_form(&[
        ("csrf", "stale"),
        ("action", "add"),
        ("url", "https://x.com/auth_artist/media"),
    ]);
    let refused = h
        .send(h.post(&format!("/artists/{artist}/watches"), &stale))
        .await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    let stale = url_form(&[
        ("csrf", "stale"),
        ("action", "replace_artist_tags"),
        ("tags", "landscape"),
    ]);
    let refused = h
        .send(h.post(&format!("/artists/{artist}/tags"), &stale))
        .await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    assert!(
        h.state
            .db
            .with(|conn| { nujijushi::db::watches::list(conn).map(|watches| watches.is_empty()) })
            .unwrap()
    );
}

#[tokio::test]
async fn watch_creation_accepts_and_validates_an_artist_account() {
    use nujijushi::db::{posts, watches};

    let h = harness();
    let (artist, hidden) = h
        .state
        .db
        .with(|conn| {
            let (saved, _) = posts::upsert(
                conn,
                &hub_artist_fixture("pixiv", "watched-a", "watched-painter", "Watched Painter"),
                &[],
            )?;
            let artist = posts::get(conn, saved)?.author.unwrap().id;
            let (hidden_saved, _) = posts::upsert(
                conn,
                &hub_artist_fixture("telegram", "anon", "hidden:sender", "Hidden Sender"),
                &[],
            )?;
            let hidden = posts::get(conn, hidden_saved)?.author.unwrap().id;
            Ok((artist, hidden))
        })
        .unwrap();

    let form = url_form(&[
        ("csrf", &h.ws.csrf),
        ("name", "Assigned feed"),
        ("url", "https://x.com/watched_painter/media"),
        ("author_id", &artist.to_string()),
    ]);
    let created = h.send(h.post("/watches", &form)).await;
    assert_eq!(created.status(), StatusCode::OK);
    let stored = h
        .state
        .db
        .with(|conn| {
            watches::list(conn)?
                .into_iter()
                .find(|watch| watch.name == "Assigned feed")
                .ok_or_else(|| nujijushi::error::Error::other("missing watch"))
        })
        .unwrap();
    assert_eq!(stored.author_id, Some(artist));

    let index = h.page("/artists").await;
    assert!(index["unassigned"].as_array().unwrap().is_empty());
    let listed = index["artists"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == artist)
        .cloned()
        .unwrap();
    assert_eq!(listed["watches"], 1);
    assert_eq!(listed["watch_state"], "active");

    for author_id in [hidden.to_string(), i64::MAX.to_string()] {
        let form = url_form(&[
            ("csrf", &h.ws.csrf),
            ("name", "Refused feed"),
            ("url", "https://x.com/refused_feed/media"),
            ("author_id", &author_id),
        ]);
        let refused = h.send(h.post("/watches", &form)).await;
        assert_eq!(refused.status(), StatusCode::NOT_FOUND, "{author_id}");
    }
    assert_eq!(
        h.state
            .db
            .with(|conn| watches::list(conn).map(|watches| watches.len()))
            .unwrap(),
        1
    );
}

#[tokio::test]
async fn an_import_and_queue_job_queues_the_new_post() {
    let h = harness();
    let channel = h.add_channel().await;
    let folder = h._dir.path().join("import-queue-source");
    std::fs::create_dir(&folder).unwrap();
    image::RgbImage::from_pixel(12, 12, image::Rgb([40, 80, 120]))
        .save(folder.join("piece.png"))
        .unwrap();
    let target = folder.to_str().unwrap();

    let form = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("csrf", &h.ws.csrf)
        .append_pair("targets", target)
        .append_pair("channel", &channel.id.to_string())
        .append_pair("priority", "9")
        .finish();
    let response = h.send(h.post("/import", &form)).await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let job_id = Harness::json(&response)["job_ids"][0].as_i64().unwrap();
    let job = h
        .state
        .db
        .with(|conn| job_db::get(conn, job_id))
        .unwrap()
        .unwrap();
    let report = nujijushi::jobs::run_job(&h.state, &job).await.unwrap();
    assert!(report.message().contains("queued into"));

    let queue = h
        .state
        .db
        .with(|conn| nujijushi::db::queue::list(conn, channel.id, &[QueueState::Queued], 10))
        .unwrap();
    assert_eq!(queue.len(), 1);
    assert_eq!(queue[0].priority, 9);

    let status = h.page(&format!("/jobs/{job_id}/status")).await;
    assert_eq!(status["post_id"], queue[0].post_id);
    assert_eq!(status["related"]["post_id"], queue[0].post_id);
    assert_eq!(status["related"]["channel"]["id"], channel.id);
    assert!(status["elapsed_secs"].as_u64().is_some());
    let source_id = status["source_post_id"].as_i64().unwrap();
    let saved = h.page(&format!("/posts/{}", queue[0].post_id)).await;
    assert_eq!(saved["source_post_ids"], serde_json::json!([source_id]));
    let source = h.page(&format!("/sources/{source_id}")).await;
    assert_eq!(source["archive_only"], false);
    assert_eq!(
        source["saved_post_ids"],
        serde_json::json!([queue[0].post_id])
    );
    assert_eq!(source["media"][0]["hash"], saved["media"][0]["hash"]);
}

#[tokio::test]
async fn retrying_an_import_and_queue_job_keeps_its_channel() {
    let h = harness();
    let channel = h.add_channel().await;
    let failed = nujijushi::jobs::create_import_queue_job(
        &h.state,
        "https://x.test/queued",
        channel.id,
        11,
        false,
    )
    .await
    .unwrap()
    .unwrap();
    h.state
        .db
        .with(|conn| job_db::set_state(conn, failed, "failed", Some("boom")))
        .unwrap();
    let response = h
        .send(h.post("/jobs/retry", &format!("csrf={}&id={failed}", h.ws.csrf)))
        .await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let jobs = h.jobs().await;
    let retried = jobs.iter().find(|job| job.id != failed).unwrap();
    assert_eq!(retried.kind, nujijushi::jobs::KIND_IMPORT_QUEUE);
    let payload: nujijushi::jobs::ImportQueuePayload =
        serde_json::from_str(retried.payload.as_deref().unwrap()).unwrap();
    assert_eq!(payload.channel_id, channel.id);
    assert_eq!(payload.priority, 11);
    assert_eq!(payload.target, "https://x.test/queued");
}

#[tokio::test]
async fn the_post_page_marks_media_whose_local_copy_was_reclaimed() {
    let h = harness();
    let files: Vec<(&[u8], &str)> = vec![
        (b"tiny-image-bytes-0", "png"),
        (b"tiny-image-bytes-1", "png"),
    ];
    let id = archive_test_images(&h.state, "local", "reclaimed", &files);
    let page = h.page(&format!("/api/v1/posts/{id}")).await;
    assert_eq!(page["media"].as_array().unwrap().len(), 2);
    assert!(
        page["media"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["remote_only"] == false),
        "fresh media is local"
    );

    // a retention pass removed the first blob's local copy
    let hash = h
        .state
        .db
        .with(|conn| {
            let value: String = conn.query_row(
                "SELECT blob_hash FROM media WHERE post_id = ?1 AND ordinal = 0",
                [id],
                |row| row.get(0),
            )?;
            Ok(value)
        })
        .unwrap();
    std::fs::remove_file(h.state.blobs.path_for(&hash, "png")).unwrap();

    let page = h.page(&format!("/api/v1/posts/{id}")).await;
    let media = page["media"].as_array().unwrap();
    assert_eq!(media[0]["remote_only"], true);
    assert_eq!(media[0]["can_open_full_size"], false);
    assert_eq!(media[1]["remote_only"], false);
    assert_eq!(media[1]["can_open_full_size"], true);

    // putting the file back clears the mark
    h.state
        .blobs
        .ingest_bytes(b"tiny-image-bytes-0", "png")
        .unwrap();
    let page = h.page(&format!("/api/v1/posts/{id}")).await;
    assert!(
        page["media"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["remote_only"] == false)
    );
}

#[derive(Clone, Default)]
struct FakeS3 {
    objects: Arc<std::sync::Mutex<std::collections::HashMap<String, Vec<u8>>>>,
    gets: Arc<std::sync::Mutex<Vec<String>>>,
}

async fn fake_s3_handler(
    axum::extract::State(state): axum::extract::State<FakeS3>,
    method: axum::http::Method,
    uri: axum::http::Uri,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> axum::response::Response {
    use axum::response::IntoResponse;

    let signed = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("AWS4-HMAC-SHA256 "));
    if !signed {
        return (StatusCode::FORBIDDEN, "unsigned request").into_response();
    }
    let key = uri.path().to_string();
    match method.as_str() {
        "PUT" => {
            state.objects.lock().unwrap().insert(key, body.to_vec());
            StatusCode::OK.into_response()
        }
        "GET" => {
            let bytes = state.objects.lock().unwrap().get(&key).cloned();
            match bytes {
                Some(bytes) => {
                    state.gets.lock().unwrap().push(key);
                    (StatusCode::OK, bytes).into_response()
                }
                None => StatusCode::NOT_FOUND.into_response(),
            }
        }
        "DELETE" => {
            state.objects.lock().unwrap().remove(&key);
            StatusCode::NO_CONTENT.into_response()
        }
        _ => StatusCode::METHOD_NOT_ALLOWED.into_response(),
    }
}

/// A real loopback S3 stand-in: every request must carry a SigV4 header, and
/// GETs are recorded so a test can prove which exact object key was read.
async fn fake_s3() -> (String, FakeS3) {
    let state = FakeS3::default();
    let app: axum::Router = axum::Router::new()
        .fallback(fake_s3_handler)
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{addr}"), state)
}

#[tokio::test]
async fn s3_only_originals_open_by_exact_ledger_key_without_rehydration() {
    let (endpoint, s3) = fake_s3().await;
    let mut h = harness();
    Arc::make_mut(&mut h.state.cfg).storage.s3 = Some(nujijushi::config::S3SinkConfig {
        endpoint: Some(endpoint),
        region: "us-east-1".into(),
        bucket: "art".into(),
        access_key: "fixture-key".into(),
        secret_key: "fixture-secret".into(),
        path_style: true,
    });
    h.ws = WebState::new(h.state.clone()).unwrap();

    let hidden = encode_image(
        image::RgbImage::from_pixel(19, 23, image::Rgb([18, 52, 86])),
        image::ImageFormat::Png,
    );
    let shown = encode_image(
        image::RgbImage::from_pixel(11, 13, image::Rgb([1, 2, 3])),
        image::ImageFormat::Png,
    );
    let id = archive_test_images(
        &h.state,
        "s3",
        "s3-only",
        &[(&hidden, "png"), (&shown, "png")],
    );
    let (hidden_hash, shown_hash): (String, String) = h
        .state
        .db
        .with(|conn| {
            let mut stmt =
                conn.prepare("SELECT blob_hash FROM media WHERE post_id = ?1 ORDER BY ordinal")?;
            let rows = stmt.query_map([id], |row| row.get::<_, String>(0))?;
            let rows = rows.collect::<nujijushi::error::Result<Vec<_>>>()?;
            Ok((rows[0].clone(), rows[1].clone()))
        })
        .unwrap();
    // Hiding the first item makes the archive role `originals/` for it.
    h.state
        .db
        .with(|conn| {
            conn.execute(
                "INSERT INTO media_hidden_sources (post_id, blob_hash, occurrence)
                 VALUES (?1, ?2, 0)",
                nujijushi::params![id, hidden_hash],
            )?;
            Ok(())
        })
        .unwrap();

    assert_eq!(
        nujijushi::storage::enqueue(&h.state, &[id]).await.unwrap(),
        1
    );
    assert_eq!(nujijushi::storage::drain(&h.state, 10).await.unwrap(), 1);
    let rows = h
        .state
        .db
        .call(move |conn| nujijushi::db::mirrors::files(conn, id, "s3"))
        .await
        .unwrap();
    let hidden_row = rows
        .iter()
        .find(|row| row.role == "originals" && row.blob_hash == hidden_hash)
        .unwrap_or_else(|| panic!("no originals ledger row: {rows:?}"));
    let hidden_key = format!("/art/{}", hidden_row.object_key);
    assert!(
        rows.iter()
            .any(|row| row.role == "published" && row.blob_hash == shown_hash),
        "the visible item is archived under published/: {rows:?}"
    );

    // Reclaim both local copies exactly as retention would: only the ledger
    // remains as proof of where the bytes are.
    for (hash, ext) in [(&hidden_hash, "png"), (&shown_hash, "png")] {
        std::fs::remove_file(h.state.blobs.path_for(hash, ext)).unwrap();
    }
    let page = h.page(&format!("/api/v1/posts/{id}")).await;
    let media = page["media"].as_array().unwrap();
    assert_eq!(media[0]["hidden"], true);
    assert_eq!(media[0]["remote_only"], true);
    assert_eq!(media[0]["can_open_full_size"], true);
    assert_eq!(media[1]["remote_only"], true);
    assert_eq!(media[1]["can_open_full_size"], true);
    assert!(
        s3.gets.lock().unwrap().is_empty(),
        "opening the detail page must not read a storage sink"
    );

    let cookie = format!("{}={}", auth::COOKIE, h.ws.session);
    let get_media = |hash: &str| {
        h.send(
            Request::get(format!("/media/{hash}"))
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
    };
    // A cookie authenticates the existing route.
    let response = get_media(&hidden_hash).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "image/png");
    assert_eq!(
        response.headers()[header::CACHE_CONTROL],
        "private, no-store"
    );
    assert_eq!(body_bytes(response).await, hidden);
    assert_eq!(*s3.gets.lock().unwrap(), vec![hidden_key.clone()]);
    s3.gets.lock().unwrap().clear();

    // The Telegram-admin media ticket also authorizes the image URL.
    let now = chrono::Utc::now().timestamp();
    let init_data = test_init_data(1, now);
    let session = h
        .send(h.post("/app/session", &url_form(&[("init_data", &init_data)])))
        .await;
    assert_eq!(session.status(), StatusCode::OK);
    let ticket = Harness::json(&session)["media_ticket"]
        .as_str()
        .unwrap()
        .to_string();
    let response = h
        .send(
            Request::get(format!("/media/{shown_hash}?t={ticket}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body_bytes(response).await, shown);
    let shown_key = format!(
        "/art/{}",
        rows.iter()
            .find(|row| row.role == "published" && row.blob_hash == shown_hash)
            .unwrap()
            .object_key
    );
    assert_eq!(*s3.gets.lock().unwrap(), vec![shown_key]);
    s3.gets.lock().unwrap().clear();

    // Viewing never puts the rehydrated file back into the local blob store.
    assert!(!h.state.blobs.path_for(&hidden_hash, "png").is_file());
    assert!(!h.state.blobs.path_for(&shown_hash, "png").is_file());

    // Without a session the same URL is not readable at all.
    let response = h
        .send(
            Request::get(format!("/media/{hidden_hash}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert!(s3.gets.lock().unwrap().is_empty());

    // Corrupt bytes are refused, not served or cached.
    s3.objects
        .lock()
        .unwrap()
        .insert(hidden_key.clone(), b"not-the-archived-bytes".to_vec());
    let response = get_media(&hidden_hash).await;
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(
        body_text(response).await,
        "The archived file could not be read"
    );
    assert!(!h.state.blobs.path_for(&hidden_hash, "png").is_file());

    // A missing object behind a real ledger row is an upstream failure (502),
    // not a "this content was never archived" 404.
    s3.objects.lock().unwrap().remove(&hidden_key);
    let response = get_media(&hidden_hash).await;
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
}

#[tokio::test]
async fn a_missing_local_file_without_a_ledger_copy_stays_a_404() {
    let mut h = harness();
    // A restorable sink is configured but never recorded these bytes: the
    // ledger, not the configuration, decides whether a remote copy exists.
    Arc::make_mut(&mut h.state.cfg).storage.local = Some(nujijushi::config::LocalSinkConfig {
        path: h._dir.path().join("unused-mirror"),
    });
    h.ws = WebState::new(h.state.clone()).unwrap();

    let bytes = encode_image(
        image::RgbImage::from_pixel(8, 10, image::Rgb([90, 20, 140])),
        image::ImageFormat::Png,
    );
    let id = archive_test_images(&h.state, "local", "unmirrored", &[(&bytes, "png")]);
    let hash: String = h
        .state
        .db
        .with(|conn| {
            let hash: String = conn.query_row(
                "SELECT blob_hash FROM media WHERE post_id = ?1 AND ordinal = 0",
                [id],
                |row| row.get(0),
            )?;
            Ok(hash)
        })
        .unwrap();
    std::fs::remove_file(h.state.blobs.path_for(&hash, "png")).unwrap();

    let page = h.page(&format!("/api/v1/posts/{id}")).await;
    assert_eq!(page["media"][0]["remote_only"], true);
    assert_eq!(page["media"][0]["can_open_full_size"], false);
    let response = h
        .send(
            Request::get(format!("/media/{hash}"))
                .header(header::COOKIE, format!("{}={}", auth::COOKIE, h.ws.session))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");

    let unknown = h
        .send(
            Request::get("/media/00000000000000000000000000000000")
                .header(header::COOKIE, format!("{}={}", auth::COOKIE, h.ws.session))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(unknown.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn storage_settings_reports_local_capacity_and_app_usage() {
    let h = harness();
    let ingested = h.state.blobs.ingest_bytes(&[9u8; 1024], "png").unwrap();

    let response = h.send(h.get("/api/v1/settings/storage")).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let text = body_text(response).await;
    let body: serde_json::Value = serde_json::from_str(&text).unwrap();

    let filesystem = &body["filesystem"];
    assert_eq!(filesystem["scope"], "archive_home");
    match filesystem["state"].as_str() {
        // A platform without a statvfs wrapper reports the section as
        // unavailable instead of inventing numbers; the app figure below is
        // still measured independently.
        Some("unavailable") => {
            assert!(filesystem.get("total_bytes").is_none(), "got {body}");
        }
        Some("available") => {
            let total = filesystem["total_bytes"].as_u64().expect("total");
            let used = filesystem["used_bytes"].as_u64().expect("used");
            let available = filesystem["available_bytes"].as_u64().expect("available");
            assert!(total > 0 && used <= total && available <= total);
            let percent = filesystem["used_percent"].as_f64().expect("percent");
            assert!((0.0..=100.0).contains(&percent), "{percent}");
        }
        other => panic!("unexpected filesystem state {other:?}: {body}"),
    }

    let app = &body["app"];
    assert_eq!(app["state"], "available");
    assert_eq!(app["scope"], "app_managed");
    let blobs = app["blobs_bytes"].as_u64().expect("blobs");
    let thumbs = app["thumbs_bytes"].as_u64().expect("thumbs");
    let database = app["database_bytes"].as_u64().expect("database");
    let staging = app["staging_bytes"].as_u64().expect("staging");
    assert!(
        blobs >= ingested.bytes as u64,
        "the ingested blob is counted"
    );
    assert!(database > 0, "the migrated database is counted");
    assert_eq!(
        app["total_bytes"].as_u64().unwrap(),
        blobs + thumbs + database + staging
    );

    // This endpoint reports capacities, not filesystem paths.
    let home = h.state.cfg.home.display().to_string();
    assert!(!text.contains(&home), "no absolute path in {text}");
}

#[tokio::test]
async fn storage_settings_requires_an_admin_session() {
    let h = harness();
    let response = routes::router(h.ws.clone())
        .oneshot(
            Request::get("/api/v1/settings/storage")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    let wrong = h
        .send(h.bearer("/api/v1/settings/storage", "wrong-token", None))
        .await;
    assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);

    // Both admin credentials reach the read-only endpoint.
    let bearer = h
        .send(h.bearer("/api/v1/settings/storage", UI_TOKEN, None))
        .await;
    assert_eq!(bearer.status(), StatusCode::OK);
    let cookie = h.send(h.get("/api/v1/settings/storage")).await;
    assert_eq!(cookie.status(), StatusCode::OK);
}

#[tokio::test]
async fn artist_description_links_stay_inactive_until_activated() {
    use nujijushi::db::{posts, watches};

    let h = harness();
    let bio = "Pixiv https://www.pixiv.net/users/777 and FANBOX https://bio.fanbox.cc and shop https://example.com/store";
    let (post, artist) = h
        .state
        .db
        .with(|conn| -> nujijushi::error::Result<_> {
            let mut post = NormalizedPost::new("local", "bio-post");
            post.title = Some("Bio artwork".into());
            post.author = Some(PostAuthor {
                source_id: "bio-artist".into(),
                name: Some("Bio Artist".into()),
                handle: None,
                url: None,
            });
            post.author_description = Some(bio.into());
            let (id, _) = posts::upsert(conn, &post, &[])?;
            let artist = posts::get(conn, id)?.author.expect("artist").id;
            Ok((post, artist))
        })
        .unwrap();

    let page = h.page(&format!("/artists/{artist}")).await;
    assert_eq!(page["source_description"], bio);
    let suggestions = page["source_suggestions"].as_array().unwrap();
    assert_eq!(suggestions.len(), 2, "{suggestions:?}");
    assert_eq!(
        suggestions
            .iter()
            .map(|item| item["url"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "https://www.pixiv.net/users/777/artworks",
            "https://bio.fanbox.cc/posts",
        ]
    );
    assert!(suggestions.iter().all(|item| item["origin"] == "source"));
    assert_eq!(page["watches"], serde_json::json!([]));
    assert_eq!(page["dismissed_source_suggestions"], serde_json::json!([]));
    assert!(
        h.jobs().await.is_empty(),
        "a suggestion never queues a check"
    );
    let pixiv_id = suggestions[0]["id"].as_i64().unwrap();
    let fanbox_id = suggestions[1]["id"].as_i64().unwrap();
    let endpoint = format!("/artists/{artist}/source-suggestions");

    // Every write is authenticated and CSRF-protected.
    let anonymous = Request::post(format!("/api/v1{endpoint}"))
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(format!(
            "action=dismiss&suggestion_id={pixiv_id}"
        )))
        .unwrap();
    assert_eq!(h.send(anonymous).await.status(), StatusCode::UNAUTHORIZED);
    let stale = url_form(&[
        ("csrf", "wrong"),
        ("action", "dismiss"),
        ("suggestion_id", &pixiv_id.to_string()),
    ]);
    assert_eq!(
        h.send(h.post(&endpoint, &stale)).await.status(),
        StatusCode::BAD_REQUEST
    );

    let dismiss = |id: i64| {
        url_form(&[
            ("csrf", &h.ws.csrf),
            ("action", "dismiss"),
            ("suggestion_id", &id.to_string()),
        ])
    };
    let dismissed = h.send(h.post(&endpoint, &dismiss(pixiv_id))).await;
    assert_eq!(dismissed.status(), StatusCode::OK);
    assert_eq!(Harness::message(&dismissed), "Source dismissed");
    assert_eq!(
        Harness::json(&dismissed)["location"],
        format!("/artists/{artist}")
    );
    let page = h.page(&format!("/artists/{artist}")).await;
    assert_eq!(page["source_suggestions"].as_array().unwrap().len(), 1);
    assert_eq!(
        page["dismissed_source_suggestions"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(page["watches"], serde_json::json!([]));
    assert!(h.jobs().await.is_empty());

    // Re-importing the same bio neither revives a dismissal nor activates it.
    h.state
        .db
        .with(|conn| posts::upsert(conn, &post, &[]).map(|_| ()))
        .unwrap();
    assert_eq!(
        h.page(&format!("/artists/{artist}")).await["dismissed_source_suggestions"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let restore = url_form(&[
        ("csrf", &h.ws.csrf),
        ("action", "restore"),
        ("suggestion_id", &pixiv_id.to_string()),
    ]);
    let restored = h.send(h.post(&endpoint, &restore)).await;
    assert_eq!(restored.status(), StatusCode::OK);
    assert_eq!(Harness::message(&restored), "Source suggestion restored");
    assert_eq!(
        h.page(&format!("/artists/{artist}")).await["source_suggestions"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    let activate = |id: i64| {
        url_form(&[
            ("csrf", &h.ws.csrf),
            ("action", "activate"),
            ("suggestion_id", &id.to_string()),
        ])
    };
    let activated = h.send(h.post(&endpoint, &activate(pixiv_id))).await;
    assert_eq!(activated.status(), StatusCode::OK);
    assert_eq!(Harness::message(&activated), "Source activated");
    let page = h.page(&format!("/artists/{artist}")).await;
    assert_eq!(page["source_suggestions"].as_array().unwrap().len(), 1);
    let feeds = page["watches"].as_array().unwrap();
    assert_eq!(feeds.len(), 1);
    assert_eq!(feeds[0]["url"], "https://www.pixiv.net/users/777/artworks");
    assert_eq!(feeds[0]["enabled"], true);
    assert_eq!(feeds[0]["author_id"], artist);
    assert_eq!(feeds[0]["last_run_at"], serde_json::Value::Null);
    assert!(
        h.jobs().await.is_empty(),
        "activation creates an enabled watch without queuing an immediate job"
    );
    // A dismissed link cannot be activated until it is restored.
    assert!(
        h.send(h.post(&endpoint, &dismiss(fanbox_id)))
            .await
            .status()
            .is_success()
    );
    let refused = h.send(h.post(&endpoint, &activate(fanbox_id))).await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    assert!(Harness::message(&refused).contains("Restore"));
    assert_eq!(
        h.state
            .db
            .with(|conn| watches::list(conn).map(|rows| rows.len()))
            .unwrap(),
        1
    );

    // Links typed into the private profile description are suggested too,
    // without overwriting the imported source bio.
    let profile = url_form(&[
        ("csrf", &h.ws.csrf),
        ("name", "Bio Artist"),
        (
            "description",
            "Support: https://www.patreon.com/c/bio_support\nShop: https://example.com/shop",
        ),
        ("main_source", ""),
    ]);
    let saved = h
        .send(h.post(&format!("/artists/{artist}/profile"), &profile))
        .await;
    assert_eq!(saved.status(), StatusCode::OK);
    let page = h.page(&format!("/artists/{artist}")).await;
    assert_eq!(page["source_description"], bio);
    assert_eq!(
        page["profile"]["description"],
        "Support: https://www.patreon.com/c/bio_support\nShop: https://example.com/shop"
    );
    let profile_link = page["source_suggestions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["origin"] == "profile")
        .expect("profile suggestion");
    assert_eq!(
        profile_link["url"],
        "https://www.patreon.com/c/bio_support/posts"
    );
    assert_eq!(
        h.state
            .db
            .with(|conn| watches::list(conn).map(|rows| rows.len()))
            .unwrap(),
        1,
        "saving the profile does not activate its links"
    );
}

#[tokio::test]
async fn artist_merge_review_suggests_globally_and_merges_only_selected_artists() {
    use std::collections::HashMap;

    use nujijushi::db::posts;

    let h = harness();
    let fixture: HashMap<&'static str, i64> = h
        .state
        .db
        .with(|conn| -> nujijushi::error::Result<_> {
            let mut make = |source: &str,
                            post_id: &str,
                            account: &str,
                            name: &str,
                            blob: &str|
             -> nujijushi::error::Result<i64> {
                let mut post = NormalizedPost::new(source, post_id);
                post.author = Some(PostAuthor {
                    source_id: account.into(),
                    name: Some(name.into()),
                    handle: None,
                    url: None,
                });
                let media = NewMedia {
                    blob_hash: blob.into(),
                    ext: "png".into(),
                    mime: None,
                    width: Some(16),
                    height: Some(16),
                    bytes: 100,
                    is_video: false,
                    poster_hash: None,
                    sensitive: false,
                    meta_json: None,
                };
                let (post_id, _) = posts::upsert(conn, &post, &[media])?;
                Ok(posts::get(conn, post_id)?.author.expect("artist").id)
            };
            Ok([
                (
                    "a",
                    make(
                        "pixiv",
                        "review-a",
                        "review-a",
                        "Twin Artist",
                        "review-shared",
                    )?,
                ),
                (
                    "b",
                    make(
                        "twitter",
                        "review-b",
                        "review-b",
                        "Twin Artist",
                        "review-b-only",
                    )?,
                ),
                (
                    "c",
                    make(
                        "fanbox",
                        "review-c",
                        "review-c",
                        "Different Name",
                        "review-shared",
                    )?,
                ),
                (
                    "e",
                    make(
                        "local",
                        "review-e",
                        "review-e",
                        "Twin Artist",
                        "review-e-only",
                    )?,
                ),
                (
                    "d",
                    make(
                        "local",
                        "review-d",
                        "review-d",
                        "Unrelated",
                        "review-d-only",
                    )?,
                ),
            ]
            .into_iter()
            .collect())
        })
        .unwrap();
    let (a, b, c, d, e) = (
        fixture["a"],
        fixture["b"],
        fixture["c"],
        fixture["d"],
        fixture["e"],
    );
    let profile = url_form(&[
        ("csrf", &h.ws.csrf),
        ("name", "Curated Twin"),
        ("description", ""),
        ("main_source", ""),
    ]);
    assert_eq!(
        h.send(h.post(&format!("/artists/{a}/profile"), &profile))
            .await
            .status(),
        StatusCode::OK
    );
    let tags = url_form(&[
        ("csrf", &h.ws.csrf),
        ("action", "replace_artist_tags"),
        ("tags", "shared_tag"),
    ]);
    assert_eq!(
        h.send(h.post(&format!("/artists/{a}/tags"), &tags))
            .await
            .status(),
        StatusCode::OK
    );

    let review = h.page("/artist-merges").await;
    assert_eq!(review["dismissed"], serde_json::json!([]));
    let groups = review["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 1, "only the similar cluster is proposed");
    let group = &groups[0];
    assert_eq!(group["keeper"]["id"], a);
    assert_eq!(group["keeper"]["name"], "Curated Twin");
    assert_eq!(group["accounts"], 4);
    assert_eq!(group["hidden_by_limit"], false);
    let candidates = group["candidates"].as_array().unwrap();
    assert_eq!(candidates.len(), 3);
    assert_eq!(candidates[0]["id"], c, "matching artwork ranks first");
    assert_eq!(candidates[0]["matching_artwork"], 1);
    assert_eq!(candidates[0]["same_name"], false);
    let candidate_ids: Vec<i64> = candidates
        .iter()
        .map(|row| row["id"].as_i64().unwrap())
        .collect();
    assert!(candidate_ids.contains(&b) && candidate_ids.contains(&e));
    assert!(!candidate_ids.contains(&d));
    // Review is read-only.
    assert_eq!(
        artist_account_ids(&h.page(&format!("/artists/{b}")).await).len(),
        1
    );
    assert_eq!(
        artist_account_ids(&h.page(&format!("/artists/{c}")).await).len(),
        1
    );

    // Marking a pair as not similar persists it in both the global review and
    // the single-artist suggestion panel; restore brings it back.
    let pair = |artist: i64, other: i64| {
        url_form(&[
            ("csrf", &h.ws.csrf),
            ("artist_id", &artist.to_string()),
            ("other_artist_id", &other.to_string()),
        ])
    };
    let dismissed = h.send(h.post("/artist-merges/dismiss", &pair(a, c))).await;
    assert_eq!(dismissed.status(), StatusCode::OK);
    assert_eq!(
        Harness::message(&dismissed),
        "Marked artists as not similar"
    );
    assert_eq!(Harness::json(&dismissed)["location"], "/artists");
    let review = h.page("/artist-merges").await;
    let candidates = review["groups"][0]["candidates"].as_array().unwrap();
    assert_eq!(candidates.len(), 2);
    assert!(candidates.iter().all(|row| row["id"] != c));
    assert_eq!(review["dismissed"].as_array().unwrap().len(), 1);
    assert_eq!(review["dismissed"][0]["artist_id"], a);
    assert_eq!(review["dismissed"][0]["other_id"], c);
    let single = h.page(&format!("/artists/{a}/merge")).await;
    let single_ids: Vec<i64> = single["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_i64().unwrap())
        .collect();
    assert_eq!(single_ids.len(), 2);
    assert!(!single_ids.contains(&c));
    assert!(!single_ids.contains(&d));
    let restored = h.send(h.post("/artist-merges/restore", &pair(a, c))).await;
    assert_eq!(restored.status(), StatusCode::OK);
    assert_eq!(Harness::message(&restored), "Suggestion restored");
    assert_eq!(
        h.page("/artist-merges").await["groups"][0]["candidates"]
            .as_array()
            .unwrap()
            .len(),
        3
    );

    // Writes reject stale CSRF, bad selections and unauthenticated callers.
    let stale = url_form(&[
        ("csrf", "stale"),
        ("artist_id", &a.to_string()),
        ("artist_ids", &format!("{b},{c}")),
    ]);
    assert_eq!(
        h.send(h.post("/artist-merges/merge", &stale))
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    let empty = url_form(&[("csrf", &h.ws.csrf), ("artist_id", &a.to_string())]);
    assert_eq!(
        h.send(h.post("/artist-merges/merge", &empty))
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    let anonymous = Request::get("/api/v1/artist-merges")
        .body(Body::empty())
        .unwrap();
    assert_eq!(h.send(anonymous).await.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        h.send(h.post(
            "/artist-merges/dismiss",
            &url_form(&[
                ("csrf", "stale"),
                ("artist_id", &a.to_string()),
                ("other_artist_id", &c.to_string())
            ])
        ))
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );

    // Selecting B and C keeps E separate; the keeper keeps its curated
    // profile and tags, and B's old URL now resolves to the keeper.
    let merge = url_form(&[
        ("csrf", &h.ws.csrf),
        ("artist_id", &a.to_string()),
        ("artist_ids", &format!("{b},{c}")),
    ]);
    let merged = h.send(h.post("/artist-merges/merge", &merge)).await;
    assert_eq!(merged.status(), StatusCode::OK);
    assert_eq!(
        Harness::message(&merged),
        "Merged 2 accounts into Curated Twin"
    );
    assert_eq!(Harness::json(&merged)["location"], "/artists");
    let page = h.page(&format!("/artists/{a}")).await;
    assert_eq!(page["artist"]["name"], "Curated Twin");
    assert_eq!(page["artist_tags"], serde_json::json!(["shared_tag"]));
    let mut accounts = artist_account_ids(&page);
    accounts.sort_unstable();
    assert_eq!(accounts, [a, b, c]);
    let alias = h.page(&format!("/artists/{b}")).await;
    assert_eq!(alias["artist"]["id"], a);
    assert_eq!(alias["artist"]["name"], "Curated Twin");
    assert_eq!(
        artist_account_ids(&h.page(&format!("/artists/{e}")).await),
        [e]
    );
    assert_eq!(
        artist_account_ids(&h.page(&format!("/artists/{d}")).await),
        [d]
    );

    let review = h.page("/artist-merges").await;
    let groups = review["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0]["keeper"]["id"], a);
    assert_eq!(groups[0]["candidates"][0]["id"], e);
    assert_eq!(groups[0]["candidates"][0]["same_name"], true);

    // A stale repeat of the same merge is refused without changing the group.
    let repeated = h.send(h.post("/artist-merges/merge", &merge)).await;
    assert_eq!(repeated.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        artist_account_ids(&h.page(&format!("/artists/{a}")).await).len(),
        3
    );
}

#[derive(Default)]
struct EmbeddingWebSidecar {
    model: std::sync::Mutex<String>,
    dimensions: std::sync::Mutex<usize>,
    text_vectors: std::sync::Mutex<std::collections::HashMap<String, Vec<f32>>>,
    requests: std::sync::atomic::AtomicUsize,
}

async fn embedding_web_health(
    axum::extract::State(state): axum::extract::State<Arc<EmbeddingWebSidecar>>,
) -> axum::Json<serde_json::Value> {
    axum::Json(serde_json::json!({
        "status": "ok",
        "model": state.model.lock().unwrap().clone(),
        "dimensions": *state.dimensions.lock().unwrap(),
    }))
}

async fn embedding_web_text(
    axum::extract::State(state): axum::extract::State<Arc<EmbeddingWebSidecar>>,
    axum::Json(body): axum::Json<serde_json::Value>,
) -> axum::Json<serde_json::Value> {
    use std::sync::atomic::Ordering;
    state.requests.fetch_add(1, Ordering::Relaxed);
    let text = body
        .get("text")
        .and_then(|value| value.as_str())
        .unwrap_or_default()
        .to_string();
    let dimensions = *state.dimensions.lock().unwrap();
    let vector = state
        .text_vectors
        .lock()
        .unwrap()
        .get(&text)
        .cloned()
        .unwrap_or_else(|| {
            let mut vector = vec![0.0; dimensions];
            if let Some(first) = vector.first_mut() {
                *first = 1.0;
            }
            vector
        });
    axum::Json(serde_json::json!({
        "model": state.model.lock().unwrap().clone(),
        "dimensions": dimensions,
        "vector": vector,
    }))
}

async fn start_embedding_web_sidecar(
    model: &str,
    dimensions: usize,
    vectors: &[(&str, &[f32])],
) -> (u16, Arc<EmbeddingWebSidecar>, tokio::task::JoinHandle<()>) {
    let text_vectors = vectors
        .iter()
        .map(|(text, vector)| ((*text).to_string(), vector.to_vec()))
        .collect();
    let state = Arc::new(EmbeddingWebSidecar {
        model: std::sync::Mutex::new(model.to_string()),
        dimensions: std::sync::Mutex::new(dimensions),
        text_vectors: std::sync::Mutex::new(text_vectors),
        requests: std::sync::atomic::AtomicUsize::new(0),
    });
    let router = axum::Router::new()
        .route("/api/health", axum::routing::get(embedding_web_health))
        .route("/api/embed/text", axum::routing::post(embedding_web_text))
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (port, state, task)
}

fn embedding_web_harness(port: u16) -> Harness {
    let mut h = harness();
    let cfg = Arc::make_mut(&mut h.state.cfg);
    cfg.embeddings.enabled = true;
    cfg.embeddings.port = std::num::NonZeroU16::new(port).unwrap();
    h.ws = WebState::new(h.state.clone()).unwrap();
    h
}

async fn seed_embedding(
    h: &Harness,
    post_id: i64,
    model: &str,
    dimensions: usize,
    vector: &[f32],
) -> String {
    let post = h
        .state
        .db
        .call(move |conn| nujijushi::db::posts::get(conn, post_id))
        .await
        .unwrap();
    let blob_hash = post.media[0].blob_hash.clone();
    let hash = blob_hash.clone();
    let model = model.to_string();
    let vector = vector.to_vec();
    h.state
        .db
        .call(move |conn| {
            nujijushi::db::embeddings::store(conn, &hash, &model, dimensions, &vector)
        })
        .await
        .unwrap();
    blob_hash
}

fn card_ids(value: &serde_json::Value) -> Vec<i64> {
    value["cards"]
        .as_array()
        .unwrap()
        .iter()
        .map(|card| card["id"].as_i64().unwrap())
        .collect()
}

#[tokio::test]
async fn embedding_search_and_similar_rank_seeded_posts_against_local_sidecar() {
    use std::sync::atomic::Ordering;

    let (port, sidecar, server) = start_embedding_web_sidecar(
        "mock-model",
        3,
        &[("warm", &[0.8, 0.6, 0.0]), ("red", &[1.0, 0.0, 0.0])],
    )
    .await;
    let h = embedding_web_harness(port);
    let a = h.post_only("embed-a").await;
    let b = h.post_only("embed-b").await;
    let c = h.post_only("embed-c").await;
    let d = h.post_only("embed-d").await;
    seed_embedding(&h, a, "mock-model", 3, &[1.0, 0.0, 0.0]).await;
    seed_embedding(&h, b, "mock-model", 3, &[0.8, 0.6, 0.0]).await;
    seed_embedding(&h, c, "mock-model", 3, &[0.0, 0.0, 1.0]).await;

    assert_eq!(h.page("/posts").await["embeddings_enabled"], true);
    assert_eq!(
        h.page(&format!("/posts/{a}")).await["embeddings_enabled"],
        true
    );

    let response = h.send(h.get("/embeddings/search?q=warm&limit=2")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let search = Harness::json(&response).clone();
    assert_eq!(search["model"], "mock-model");
    assert_eq!(search["dimensions"], 3);
    assert_eq!(card_ids(&search), vec![b, a]);
    assert_eq!(search["cards"][0]["title"], "Artwork embed-b");
    assert!(search["cards"][0].get("queue_badges").is_some());
    assert!(search["cards"][0].get("approval").is_some());
    assert!(search["cards"][0].get("tags").is_some());
    assert_eq!(sidecar.requests.load(Ordering::Relaxed), 1);

    let response = h.send(h.get("/embeddings/search?q=red&limit=1")).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(card_ids(Harness::json(&response)), vec![a]);

    let calls = sidecar.requests.load(Ordering::Relaxed);
    for path in [
        "/embeddings/search?q=%20%20",
        "/embeddings/search?limit=2",
        "/embeddings/search?q=warm&limit=0",
        "/embeddings/search?q=warm&limit=nope",
    ] {
        let response = h.send(h.get(path)).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{path}");
        assert!(Harness::json(&response)["error"].as_str().is_some());
    }
    assert_eq!(
        sidecar.requests.load(Ordering::Relaxed),
        calls,
        "invalid queries must not call the sidecar"
    );

    let response = h.send(h.get(&format!("/posts/{a}/similar?limit=2"))).await;
    assert_eq!(response.status(), StatusCode::OK);
    let similar = Harness::json(&response).clone();
    assert_eq!(similar["indexed"], true);
    assert_eq!(card_ids(&similar), vec![b, c]);
    let response = h.send(h.get(&format!("/posts/{b}/similar?limit=1"))).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(card_ids(Harness::json(&response)), vec![a]);

    let unindexed = h.send(h.get(&format!("/posts/{d}/similar"))).await;
    assert_eq!(unindexed.status(), StatusCode::OK);
    assert_eq!(Harness::json(&unindexed)["indexed"], false);
    assert!(
        Harness::json(&unindexed)["cards"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let missing = h.send(h.get("/posts/999999/similar")).await;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    assert!(Harness::json(&missing)["error"].as_str().is_some());

    *sidecar.model.lock().unwrap() = "new-model".into();
    let response = h.send(h.get("/embeddings/search?q=warm")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let changed = Harness::json(&response).clone();
    assert_eq!(changed["model"], "new-model");
    assert!(changed["cards"].as_array().unwrap().is_empty());
    let response = h.send(h.get(&format!("/posts/{a}/similar"))).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(Harness::json(&response)["indexed"], false);
    server.abort();
}

#[tokio::test]
async fn embedding_endpoints_report_disabled_unreachable_and_check_view_permission() {
    use std::sync::atomic::Ordering;

    let h = harness();
    let post_id = h.post_only("embed-disabled").await;
    assert_eq!(h.page("/posts").await["embeddings_enabled"], false);
    let disabled = h.send(h.get("/embeddings/search?q=warm")).await;
    assert_eq!(disabled.status(), StatusCode::BAD_REQUEST);
    assert!(Harness::message(&disabled).contains("disabled"));
    let disabled = h.send(h.get(&format!("/posts/{post_id}/similar"))).await;
    assert_eq!(disabled.status(), StatusCode::BAD_REQUEST);
    assert!(Harness::message(&disabled).contains("disabled"));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let closed_port = listener.local_addr().unwrap().port();
    drop(listener);
    let mut unreachable = harness();
    let cfg = Arc::make_mut(&mut unreachable.state.cfg);
    cfg.embeddings.enabled = true;
    cfg.embeddings.port = std::num::NonZeroU16::new(closed_port).unwrap();
    unreachable.ws = WebState::new(unreachable.state.clone()).unwrap();
    let post_id = unreachable.post_only("embed-unreachable").await;
    for path in [
        "/embeddings/search?q=warm".to_string(),
        format!("/posts/{post_id}/similar"),
    ] {
        let response = unreachable.send(unreachable.get(&path)).await;
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE, "{path}");
        assert!(
            Harness::message(&response).contains("Cannot reach"),
            "{}",
            Harness::message(&response)
        );
    }

    let (port, sidecar, server) =
        start_embedding_web_sidecar("mock-model", 2, &[("warm", &[1.0, 0.0])]).await;
    let h = embedding_web_harness(port);
    let post_id = h.post_only("embed-perm").await;
    seed_embedding(&h, post_id, "mock-model", 2, &[1.0, 0.0]).await;
    let (_, viewer_token) = h.create_admin("Embedding viewer", "view").await;
    let viewer = h.login(&viewer_token).await;
    assert_eq!(
        h.send(h.get_as("/embeddings/search?q=warm", &viewer))
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        h.send(h.get_as(&format!("/posts/{post_id}/similar"), &viewer))
            .await
            .status(),
        StatusCode::OK
    );
    let calls = sidecar.requests.load(Ordering::Relaxed);
    let (_, import_token) = h.create_admin("Embedding importer", "import").await;
    let importer = h.login(&import_token).await;
    for path in [
        "/embeddings/search?q=warm".to_string(),
        format!("/posts/{post_id}/similar"),
    ] {
        let response = h.send(h.get_as(&path, &importer)).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{path}");
        assert!(Harness::json(&response)["error"].as_str().is_some());
    }
    assert_eq!(
        sidecar.requests.load(Ordering::Relaxed),
        calls,
        "denied requests must not call the sidecar"
    );
    let anonymous = Request::get(api_path("/embeddings/search?q=warm"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(h.send(anonymous).await.status(), StatusCode::UNAUTHORIZED);
    server.abort();
}

// ------------------------------------------------- learned approval model

use nujijushi::db::review_decisions::ReviewDecision;

struct CatalogSeed {
    source: String,
    source_id: String,
    author: Option<String>,
    title: Option<String>,
    description: Option<String>,
    tags: Vec<String>,
    rating: Rating,
    imported_at: Option<chrono::DateTime<chrono::Utc>>,
    decision: Option<(ReviewDecision, chrono::DateTime<chrono::Utc>)>,
}

impl CatalogSeed {
    fn new(source: &str, source_id: impl Into<String>) -> Self {
        Self {
            source: source.to_string(),
            source_id: source_id.into(),
            author: None,
            title: None,
            description: None,
            tags: Vec::new(),
            rating: Rating::Sfw,
            imported_at: None,
            decision: None,
        }
    }

    fn author(mut self, author: &str) -> Self {
        self.author = Some(author.to_string());
        self
    }

    fn title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    fn description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    fn tags(mut self, tags: &[&str]) -> Self {
        self.tags = tags.iter().map(|tag| (*tag).to_string()).collect();
        self
    }

    fn rating(mut self, rating: Rating) -> Self {
        self.rating = rating;
        self
    }

    fn imported_at(mut self, imported_at: chrono::DateTime<chrono::Utc>) -> Self {
        self.imported_at = Some(imported_at);
        self
    }

    fn decision(
        mut self,
        decision: ReviewDecision,
        decided_at: chrono::DateTime<chrono::Utc>,
    ) -> Self {
        self.decision = Some((decision, decided_at));
        self
    }
}

async fn seed_catalog(h: &Harness, seeds: Vec<CatalogSeed>) -> Vec<i64> {
    h.state
        .db
        .call(move |conn| -> nujijushi::error::Result<Vec<i64>> {
            let mut ids = Vec::with_capacity(seeds.len());
            for seed in seeds {
                let mut post = NormalizedPost::new(seed.source, seed.source_id);
                post.title = seed.title;
                post.description = seed.description;
                post.tags = seed.tags;
                post.rating = seed.rating;
                if let Some(author) = seed.author {
                    post.author = Some(PostAuthor {
                        source_id: author.clone(),
                        name: Some(format!("Artist {author}")),
                        handle: Some(author),
                        url: None,
                    });
                }
                let (id, _) = nujijushi::db::posts::upsert(conn, &post, &[])?;
                if let Some(imported_at) = seed.imported_at {
                    conn.execute(
                        "UPDATE posts SET imported_at = ?1, updated_at = ?1 WHERE id = ?2",
                        nujijushi::params![imported_at.to_rfc3339(), id],
                    )?;
                }
                if let Some((decision, decided_at)) = seed.decision {
                    nujijushi::db::review_decisions::record_decision(
                        conn,
                        id,
                        decision,
                        Some("fixture"),
                        nujijushi::db::review_decisions::ORIGIN_MANUAL,
                    )?;
                    nujijushi::db::posts::set_state(conn, id, decision.post_state())?;
                    conn.execute(
                        "UPDATE post_review_decisions SET created_at = ?1 WHERE post_id = ?2",
                        nujijushi::params![decided_at.to_rfc3339(), id],
                    )?;
                }
                ids.push(id);
            }
            Ok(ids)
        })
        .await
        .unwrap()
}

async fn seed_heuristic_history(h: &Harness, approved: usize, rejected: usize) -> Vec<i64> {
    let base = chrono::Utc::now() - chrono::Duration::days(2);
    let mut seeds = Vec::new();
    for index in 0..approved {
        seeds.push(
            CatalogSeed::new("pixiv", format!("history-approved-{index}"))
                .author("popular")
                .imported_at(base + chrono::Duration::seconds(index as i64))
                .decision(
                    ReviewDecision::Approved,
                    base + chrono::Duration::seconds(index as i64),
                ),
        );
    }
    for index in 0..rejected {
        seeds.push(
            CatalogSeed::new("pixiv", format!("history-rejected-{index}"))
                .author("unpopular")
                .imported_at(base + chrono::Duration::seconds((approved + index) as i64))
                .decision(
                    ReviewDecision::Rejected,
                    base + chrono::Duration::seconds((approved + index) as i64),
                ),
        );
    }
    seed_catalog(h, seeds).await
}

fn alternating_seeds(prefix: &str, count: usize) -> Vec<CatalogSeed> {
    let base = chrono::Utc::now() - chrono::Duration::days(2);
    (0..count)
        .map(|index| {
            let approved = index % 2 == 0;
            let at = base + chrono::Duration::seconds(index as i64);
            let mut seed = CatalogSeed::new("pixiv", format!("{prefix}-{index}"))
                .imported_at(at)
                .decision(
                    if approved {
                        ReviewDecision::Approved
                    } else {
                        ReviewDecision::Rejected
                    },
                    at,
                );
            if approved {
                seed = seed.title(format!("Approved artwork {index}"));
            }
            seed
        })
        .collect()
}

fn drifting_seeds(prefix: &str, count: usize) -> Vec<CatalogSeed> {
    let base = chrono::Utc::now() - chrono::Duration::days(2);
    (0..count)
        .map(|index| {
            let approved = (index * 37 + 11) % 101 < 50;
            let has_title = if index < 80 { approved } else { !approved };
            let at = base + chrono::Duration::seconds(index as i64);
            let mut seed = CatalogSeed::new("pixiv", format!("{prefix}-{index}"))
                .imported_at(at)
                .decision(
                    if approved {
                        ReviewDecision::Approved
                    } else {
                        ReviewDecision::Rejected
                    },
                    at,
                );
            if has_title {
                seed = seed.title(format!("Signal title {index}"));
            }
            seed
        })
        .collect()
}

fn class_seeds(prefix: &str, approved: usize, rejected: usize) -> Vec<CatalogSeed> {
    let base = chrono::Utc::now() - chrono::Duration::days(2);
    let mut seeds = Vec::new();
    for index in 0..approved {
        seeds.push(
            CatalogSeed::new("pixiv", format!("{prefix}-approved-{index}"))
                .imported_at(base + chrono::Duration::seconds(index as i64))
                .decision(
                    ReviewDecision::Approved,
                    base + chrono::Duration::seconds(index as i64),
                ),
        );
    }
    for index in 0..rejected {
        seeds.push(
            CatalogSeed::new("pixiv", format!("{prefix}-rejected-{index}"))
                .imported_at(base + chrono::Duration::seconds((approved + index) as i64))
                .decision(
                    ReviewDecision::Rejected,
                    base + chrono::Duration::seconds((approved + index) as i64),
                ),
        );
    }
    seeds
}

async fn post_states(h: &Harness) -> Vec<(i64, String)> {
    h.state
        .db
        .call(|conn| {
            let mut stmt = conn.prepare("SELECT id, state FROM posts ORDER BY id")?;
            let rows = stmt.query_map([], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })?;
            rows.collect::<nujijushi::error::Result<Vec<_>>>()
        })
        .await
        .unwrap()
}

async fn approval_model_rows(h: &Harness) -> i64 {
    h.state
        .db
        .call(|conn| {
            let count: i64 =
                conn.query_row("SELECT COUNT(*) FROM approval_models", [], |row| row.get(0))?;
            Ok(count)
        })
        .await
        .unwrap()
}

fn url_with_cursor(path: &str, params: &[(&str, &str)], cursor: &str) -> String {
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    for (key, value) in params {
        query.append_pair(key, value);
    }
    query.append_pair("cursor", cursor);
    format!("{path}?{}", query.finish())
}

async fn recommended_ids(h: &Harness, filters: &str) -> Vec<i64> {
    let path = if filters.is_empty() {
        "/posts?sort=recommended".to_string()
    } else {
        format!("/posts?sort=recommended&{filters}")
    };
    let page = h.page(&path).await;
    assert_eq!(page["filters"]["state"], "new", "{path}");
    let cards = page["cards"].as_array().unwrap();
    assert_eq!(
        page["total"].as_u64().unwrap() as usize,
        cards.len(),
        "{path}"
    );
    for card in cards {
        assert_eq!(card["state"], "new", "{path}");
    }
    ids(&page["cards"])
}

#[tokio::test]
async fn approval_model_status_and_retrain_are_owner_only_and_csrf_checked() {
    let h = harness();
    let status = h.page("/approval/model").await;
    assert_eq!(status["active_source"], "heuristic");
    assert!(status["active_model"].is_null());
    assert!(status["latest_attempt"].is_null());
    assert_eq!(status["current_labeled_approved"], 0);
    assert_eq!(status["current_labeled_rejected"], 0);
    assert_eq!(status["minimum_labeled_posts"], 60);
    assert_eq!(status["minimum_class_posts"], 10);
    assert_eq!(status["validation_fraction_percent"], 20);
    assert_eq!(status["training_ready"], false);
    assert_eq!(status["ready_reason"], "not_enough_labeled_posts");

    // Named admins with every permission still cannot read or retrain the model.
    let all = Permission::ALL
        .iter()
        .map(|permission| permission.as_str())
        .collect::<Vec<_>>()
        .join(",");
    let (_, token) = h.create_admin("Everything", &all).await;
    let cookie = h.login(&token).await;
    let denied = h.send(h.get_as("/approval/model", &cookie)).await;
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        Harness::message(&denied),
        "Only the owner can use this action"
    );
    let csrf = h.session_json(&cookie).await["csrf"]
        .as_str()
        .unwrap()
        .to_string();
    let denied_post = h
        .send(h.post_as("/approval/retrain", &cookie, &format!("csrf={csrf}")))
        .await;
    assert_eq!(denied_post.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        Harness::message(&denied_post),
        "Only the owner can use this action"
    );

    // Anonymous requests are rejected by authentication.
    let anonymous = Request::get(api_path("/approval/model"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(h.send(anonymous).await.status(), StatusCode::UNAUTHORIZED);
    let anonymous = Request::post(api_path("/approval/retrain"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(h.send(anonymous).await.status(), StatusCode::UNAUTHORIZED);

    // Missing and wrong CSRF tokens are rejected before touching the model.
    for body in ["", "csrf=wrong"] {
        let response = h.send(h.post("/approval/retrain", body)).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            Harness::message(&response),
            "invalid form token (stale page?)"
        );
    }
    assert!(h.page("/approval/model").await["latest_attempt"].is_null());
    assert_eq!(approval_model_rows(&h).await, 0);

    // Owner retrain with no history is synchronous and clearly explains why.
    let response = h
        .send(h.post("/approval/retrain", &format!("csrf={}", h.ws.csrf)))
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = Harness::json(&response).clone();
    assert_eq!(body["location"], "/settings");
    assert_eq!(body["job_ids"], serde_json::json!([]));
    assert_eq!(body["changed"], false);
    assert_eq!(body["status"], "insufficient_history");
    assert_eq!(body["model"]["active_source"], "heuristic");
    assert!(body["model"]["active_model"].is_null());
    assert_eq!(body["model"]["training_ready"], false);
    assert_eq!(body["model"]["ready_reason"], "not_enough_labeled_posts");
    assert_eq!(
        body["model"]["latest_attempt"]["status"],
        "insufficient_history"
    );
    assert_eq!(
        body["model"]["latest_attempt"]["decision"],
        "insufficient_history"
    );
    assert_eq!(
        body["model"]["latest_attempt"]["fallback_reason"],
        "not_enough_labeled_posts"
    );
    let message = body["message"].as_str().unwrap();
    assert!(message.contains("Not enough labeled posts"), "{message}");
    assert!(
        message.contains("currently 0 labeled: 0 approved, 0 rejected"),
        "{message}"
    );
    assert!(h.jobs().await.is_empty(), "retrain must not queue jobs");

    let status = h.page("/approval/model").await;
    assert_eq!(status["active_source"], "heuristic");
    assert_eq!(status["latest_attempt"]["status"], "insufficient_history");
    assert_eq!(approval_model_rows(&h).await, 1);
}

#[tokio::test]
async fn retrain_reports_zero_class_and_class_balance() {
    let h = harness();
    seed_catalog(&h, class_seeds("zero-class", 60, 0)).await;
    let response = h
        .send(h.post("/approval/retrain", &format!("csrf={}", h.ws.csrf)))
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = Harness::json(&response).clone();
    assert_eq!(body["changed"], false);
    assert_eq!(body["status"], "insufficient_history");
    assert_eq!(body["model"]["active_source"], "heuristic");
    assert!(body["model"]["active_model"].is_null());
    assert_eq!(body["model"]["current_labeled_approved"], 60);
    assert_eq!(body["model"]["current_labeled_rejected"], 0);
    assert_eq!(body["model"]["training_ready"], false);
    assert_eq!(
        body["model"]["ready_reason"],
        "not_enough_rejected_examples"
    );
    assert_eq!(
        body["model"]["latest_attempt"]["fallback_reason"],
        "not_enough_rejected_examples"
    );
    let message = body["message"].as_str().unwrap();
    assert!(
        message.contains("Not enough rejected examples"),
        "{message}"
    );
    assert!(
        message.contains("currently 60 approved, 0 rejected"),
        "{message}"
    );

    let h = harness();
    seed_catalog(&h, class_seeds("class-balance", 55, 5)).await;
    let response = h
        .send(h.post("/approval/retrain", &format!("csrf={}", h.ws.csrf)))
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = Harness::json(&response).clone();
    assert_eq!(body["changed"], false);
    assert_eq!(body["status"], "insufficient_history");
    assert_eq!(body["model"]["active_source"], "heuristic");
    assert_eq!(body["model"]["current_labeled_approved"], 55);
    assert_eq!(body["model"]["current_labeled_rejected"], 5);
    assert_eq!(body["model"]["training_ready"], false);
    assert_eq!(
        body["model"]["ready_reason"],
        "not_enough_rejected_examples"
    );
    let message = body["message"].as_str().unwrap();
    assert!(
        message.contains("Not enough rejected examples"),
        "{message}"
    );
    assert!(
        message.contains("currently 55 approved, 5 rejected"),
        "{message}"
    );
}

#[tokio::test]
async fn retrain_promotes_learned_model_exposes_estimates_and_reports_unchanged() {
    let h = harness();
    seed_catalog(&h, alternating_seeds("promoted", 100)).await;
    let states_before_retrain = post_states(&h).await;

    let initial = h.page("/approval/model").await;
    assert_eq!(initial["active_source"], "heuristic");
    assert_eq!(initial["current_labeled_approved"], 50);
    assert_eq!(initial["current_labeled_rejected"], 50);
    assert_eq!(initial["training_ready"], true);
    assert!(initial["ready_reason"].is_null());

    let response = h
        .send(h.post("/approval/retrain", &format!("csrf={}", h.ws.csrf)))
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = Harness::json(&response).clone();
    assert_eq!(body["changed"], true);
    assert_eq!(body["status"], "promoted");
    assert_eq!(body["location"], "/settings");
    assert_eq!(body["job_ids"], serde_json::json!([]));
    let message = body["message"].as_str().unwrap();
    assert!(
        message.starts_with("Promoted approval model lr-v1-"),
        "{message}"
    );
    let model = &body["model"];
    assert_eq!(model["active_source"], "learned");
    assert_eq!(model["training_ready"], true);
    let active = &model["active_model"];
    let version = active["version"].as_str().unwrap().to_string();
    assert!(version.starts_with("lr-v1-"), "{version}");
    assert!(active["trained_at"].as_str().is_some());
    assert_eq!(
        active["training_approved"].as_u64().unwrap()
            + active["training_rejected"].as_u64().unwrap(),
        80
    );
    assert_eq!(
        active["validation_approved"].as_u64().unwrap()
            + active["validation_rejected"].as_u64().unwrap(),
        20
    );
    let model_loss = active["model_metrics"]["log_loss"].as_f64().unwrap();
    let heuristic_loss = active["heuristic_metrics"]["log_loss"].as_f64().unwrap();
    assert!(
        model_loss < heuristic_loss,
        "{model_loss} vs {heuristic_loss}"
    );
    assert!(
        active["model_metrics"]["auc"].as_f64().unwrap()
            >= active["heuristic_metrics"]["auc"].as_f64().unwrap()
    );
    assert!(active["model_metrics"]["brier"].as_f64().is_some());
    let attempt = &model["latest_attempt"];
    assert_eq!(attempt["status"], "promoted");
    assert_eq!(attempt["decision"], "promoted");
    assert!(attempt["fallback_reason"].is_null());
    assert_eq!(attempt["version"], version);
    assert_eq!(attempt["labeled_approved"], 50);
    assert_eq!(attempt["labeled_rejected"], 50);
    assert_eq!(post_states(&h).await, states_before_retrain);
    assert!(h.jobs().await.is_empty());
    assert_eq!(approval_model_rows(&h).await, 1);

    // Identical labels make the second retrain a no-op instead of a new attempt.
    let response = h
        .send(h.post("/approval/retrain", &format!("csrf={}", h.ws.csrf)))
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let again = Harness::json(&response).clone();
    assert_eq!(again["changed"], false);
    assert_eq!(again["status"], "unchanged");
    assert!(
        again["message"]
            .as_str()
            .unwrap()
            .starts_with("Approval model unchanged")
    );
    assert_eq!(again["model"]["active_source"], "learned");
    assert_eq!(again["model"]["active_model"]["version"], version);
    assert_eq!(again["model"]["latest_attempt"]["status"], "promoted");
    assert_eq!(approval_model_rows(&h).await, 1);

    // Learned estimates carry the model version on cards and detail.
    let base = chrono::Utc::now() - chrono::Duration::days(1);
    let unreviewed = seed_catalog(
        &h,
        vec![
            CatalogSeed::new("pixiv", "learned-titled")
                .author("artist-a")
                .title("Titled new artwork")
                .imported_at(base),
            CatalogSeed::new("pixiv", "learned-untitled")
                .author("artist-a")
                .imported_at(base + chrono::Duration::seconds(1)),
        ],
    )
    .await;
    let titled = unreviewed[0];
    let untitled = unreviewed[1];
    let states_before_views = post_states(&h).await;

    let detail = h.page(&format!("/posts/{titled}")).await;
    let approval = detail["approval"].clone();
    assert_eq!(approval["source"], "learned");
    assert_eq!(approval["model_version"], version.as_str());
    assert_eq!(approval["sample_size"], 100);
    let high = approval["score"].as_u64().unwrap();
    let untitled_detail = h.page(&format!("/posts/{untitled}")).await;
    let low = untitled_detail["approval"]["score"].as_u64().unwrap();
    assert!(high > low, "{high} <= {low}");
    assert_eq!(untitled_detail["approval"]["source"], "learned");
    assert_eq!(
        untitled_detail["approval"]["model_version"],
        version.as_str()
    );

    let page = h.page("/posts?state=all&per_page=96").await;
    let card = row(&page["cards"], titled);
    assert_eq!(card["approval"], approval);
    assert_eq!(card["approval"]["source"], "learned");
    assert_eq!(card["approval"]["model_version"], version.as_str());
    // Default order stays newest-first; Recommended puts the higher likelihood first.
    assert_eq!(
        ids(&page["cards"])
            .iter()
            .take(2)
            .copied()
            .collect::<Vec<_>>(),
        vec![untitled, titled]
    );
    let recommended = h.page("/posts?sort=recommended").await;
    assert_eq!(ids(&recommended["cards"]), vec![titled, untitled]);
    assert_eq!(row(&recommended["cards"], titled)["approval"], approval);
    assert_eq!(post_states(&h).await, states_before_views);
}

#[tokio::test]
async fn retrain_rejects_drifting_candidate_and_keeps_heuristic_fallback() {
    let h = harness();
    seed_catalog(&h, drifting_seeds("drift", 100)).await;
    let states_before = post_states(&h).await;

    let response = h
        .send(h.post("/approval/retrain", &format!("csrf={}", h.ws.csrf)))
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = Harness::json(&response).clone();
    assert_eq!(body["changed"], false);
    assert_eq!(body["status"], "rejected");
    assert_eq!(body["location"], "/settings");
    assert_eq!(body["job_ids"], serde_json::json!([]));
    let message = body["message"].as_str().unwrap();
    assert!(
        message.contains("Candidate approval model rejected"),
        "{message}"
    );
    assert!(message.contains("using heuristic fallback"), "{message}");
    let model = &body["model"];
    assert_eq!(model["active_source"], "heuristic");
    assert!(model["active_model"].is_null());
    assert_eq!(model["training_ready"], true);
    assert!(model["ready_reason"].is_null());
    let attempt = &model["latest_attempt"];
    assert_eq!(attempt["status"], "fallback");
    assert_eq!(attempt["decision"], "rejected");
    let reason = attempt["fallback_reason"].as_str().unwrap();
    assert!(reason.starts_with("worse_"), "{reason}");
    assert_eq!(
        attempt["labeled_approved"].as_u64().unwrap()
            + attempt["labeled_rejected"].as_u64().unwrap(),
        100
    );
    assert!(
        attempt["model_metrics"]["log_loss"].as_f64().unwrap()
            >= attempt["heuristic_metrics"]["log_loss"].as_f64().unwrap()
    );
    assert_eq!(post_states(&h).await, states_before);
    assert!(h.jobs().await.is_empty());
    assert_eq!(approval_model_rows(&h).await, 1);

    // A rejected candidate never displaces heuristic scoring.
    let posts = seed_catalog(
        &h,
        vec![CatalogSeed::new("pixiv", "after-reject").title("Titled")],
    )
    .await;
    let detail = h.page(&format!("/posts/{}", posts[0])).await;
    assert_eq!(detail["approval"]["source"], "heuristic");
    assert!(detail["approval"]["model_version"].is_null());
    assert_eq!(detail["approval"]["sample_size"], 100);
}

#[tokio::test]
async fn recommended_ranks_unreviewed_posts_by_likelihood_and_tie_breakers() {
    let h = harness();
    seed_heuristic_history(&h, 5, 5).await;
    let base = chrono::Utc::now() - chrono::Duration::days(1);
    let seeds = vec![
        CatalogSeed::new("pixiv", "pop-old")
            .author("popular")
            .imported_at(base - chrono::Duration::minutes(10)),
        CatalogSeed::new("pixiv", "pop-new")
            .author("popular")
            .imported_at(base - chrono::Duration::minutes(5)),
        CatalogSeed::new("pixiv", "unpop-newest")
            .author("unpopular")
            .imported_at(base),
        CatalogSeed::new("pixiv", "tie-a")
            .author("popular")
            .imported_at(base - chrono::Duration::minutes(1)),
        CatalogSeed::new("pixiv", "tie-b")
            .author("popular")
            .imported_at(base - chrono::Duration::minutes(1)),
        CatalogSeed::new("pixiv", "already-approved")
            .author("popular")
            .imported_at(base - chrono::Duration::minutes(20))
            .decision(ReviewDecision::Approved, base - chrono::Duration::hours(1)),
    ];
    let seeded = seed_catalog(&h, seeds).await;
    let pop_old = seeded[0];
    let pop_new = seeded[1];
    let unpop_newest = seeded[2];
    let tie_a = seeded[3];
    let tie_b = seeded[4];
    let approved = seeded[5];
    let states_before = post_states(&h).await;

    let expected = vec![tie_b, tie_a, pop_new, pop_old, unpop_newest];
    let page = h.page("/posts?sort=recommended").await;
    assert_eq!(page["filters"]["state"], "new");
    assert_eq!(page["total"], 5);
    assert_eq!(ids(&page["cards"]), expected);
    for query in ["state=all", "state=approved", "state=rejected", "state="] {
        let forced = h.page(&format!("/posts?sort=recommended&{query}")).await;
        assert_eq!(forced["filters"]["state"], "new", "{query}");
        assert_eq!(ids(&forced["cards"]), expected, "{query}");
        assert!(!ids(&forced["cards"]).contains(&approved), "{query}");
    }

    let cards = page["cards"].as_array().unwrap();
    let pop_card = cards.iter().find(|card| card["id"] == pop_new).unwrap();
    let unpop_card = cards
        .iter()
        .find(|card| card["id"] == unpop_newest)
        .unwrap();
    assert_eq!(pop_card["approval"]["source"], "heuristic");
    assert!(pop_card["approval"]["model_version"].is_null());
    // Ten seeded history verdicts plus the approved fixture's verdict.
    assert_eq!(pop_card["approval"]["sample_size"], 11);
    assert!(
        pop_card["approval"]["score"].as_u64().unwrap()
            > unpop_card["approval"]["score"].as_u64().unwrap()
    );
    for id in [tie_a, tie_b, pop_old] {
        let card = cards.iter().find(|card| card["id"] == id).unwrap();
        assert_eq!(card["approval"]["score"], pop_card["approval"]["score"]);
    }

    // The default order is still newest-first and includes approved posts.
    let default = h.page("/posts").await;
    assert_eq!(ids(&default["cards"])[0], unpop_newest);
    assert!(ids(&default["cards"]).contains(&approved));
    assert_ne!(ids(&default["cards"]), expected);
    assert_eq!(post_states(&h).await, states_before);
}

#[tokio::test]
async fn recommended_cursor_pagination_is_deterministic_and_checks_permissions() {
    let h = harness();
    seed_heuristic_history(&h, 5, 5).await;
    let base = chrono::Utc::now() - chrono::Duration::days(1);
    let mut seeds = Vec::new();
    for index in 0..26 {
        seeds.push(
            CatalogSeed::new("pixiv", format!("rank-popular-{index}"))
                .author("popular")
                .imported_at(base - chrono::Duration::minutes(index)),
        );
    }
    for index in 0..4 {
        seeds.push(
            CatalogSeed::new("twitter", format!("rank-unpopular-{index}"))
                .author("unpopular")
                .imported_at(base - chrono::Duration::minutes(index)),
        );
    }
    let seeded = seed_catalog(&h, seeds).await;
    let popular: Vec<i64> = seeded[..26].to_vec();
    let unpopular: Vec<i64> = seeded[26..].to_vec();
    let mut expected = popular.clone();
    expected.extend(unpopular.iter().copied());
    let states_before = post_states(&h).await;

    let first = h.page("/posts?sort=recommended&per_page=24").await;
    assert_eq!(first["total"], 30);
    assert_eq!(first["page_number"], 1);
    assert_eq!(first["page_count"], 2);
    assert_eq!(ids(&first["cards"]), expected[..24].to_vec());
    let cursor = first["next_cursor"]
        .as_str()
        .expect("recommended next cursor")
        .to_string();
    assert!(cursor.contains('|'), "{cursor}");

    let second = h
        .page(&url_with_cursor(
            "/posts/cards",
            &[("sort", "recommended")],
            &cursor,
        ))
        .await;
    assert_eq!(ids(&second["cards"]), expected[24..].to_vec());
    assert!(second["next_cursor"].is_null());

    let page_two = h.page("/posts?sort=recommended&per_page=24&page=2").await;
    assert_eq!(ids(&page_two["cards"]), expected[24..].to_vec());
    assert!(page_two["next_cursor"].is_null());
    assert!(page_two["next_page"].is_null());
    assert!(!page_two["previous_page"].is_null());

    let all = h.page("/posts?sort=recommended&per_page=96").await;
    assert_eq!(ids(&all["cards"]), expected);

    // Filters survive the ranked cursor: only the 26 pixiv posts match.
    let filtered_first = h
        .page("/posts?sort=recommended&source=pixiv&per_page=24")
        .await;
    assert_eq!(filtered_first["total"], 26);
    assert_eq!(ids(&filtered_first["cards"]), popular[..24].to_vec());
    let filtered_cursor = filtered_first["next_cursor"].as_str().unwrap().to_string();
    let filtered_more = h
        .page(&url_with_cursor(
            "/posts/cards",
            &[("sort", "recommended"), ("source", "pixiv")],
            &filtered_cursor,
        ))
        .await;
    assert_eq!(ids(&filtered_more["cards"]), popular[24..].to_vec());
    assert!(filtered_more["next_cursor"].is_null());

    // Default ordering is unchanged and differs from the ranked order.
    let default = h.page("/posts?state=new&per_page=96").await;
    assert_eq!(default["cards"].as_array().unwrap().len(), 30);
    assert_eq!(ids(&default["cards"])[0], unpopular[0]);
    assert_ne!(ids(&default["cards"]), expected);
    let empty_sort = h.page("/posts?sort=&state=new&per_page=96").await;
    assert_eq!(ids(&empty_sort["cards"]), ids(&default["cards"]));

    for path in ["/posts?sort=oldest", "/posts/cards?sort=oldest&cursor=x"] {
        let response = h.send(h.get(path)).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{path}");
        assert_eq!(
            Harness::message(&response),
            "Unknown posts sort. Use sort=recommended or leave it empty.",
            "{path}"
        );
    }
    for cursor in [
        "not-a-cursor",
        "2026-01-01T00:00:00Z|1",
        "zzzzzzzzzzzzzzzz|2026-01-01T00:00:00Z|1",
    ] {
        let path = url_with_cursor("/posts/cards", &[("sort", "recommended")], cursor);
        let response = h.send(h.get(&path)).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{path}");
        assert_eq!(
            Harness::message(&response),
            "Invalid posts cursor. Reload Posts and try again.",
            "{path}"
        );
    }

    // Viewers may read both Recommended surfaces; accounts without view cannot.
    let (_, viewer_token) = h.create_admin("Post viewer", "view").await;
    let viewer = h.login(&viewer_token).await;
    assert_eq!(
        h.send(h.get_as("/posts?sort=recommended", &viewer))
            .await
            .status(),
        StatusCode::OK
    );
    let viewer_more = h
        .send(h.get_as(
            &url_with_cursor("/posts/cards", &[("sort", "recommended")], &cursor),
            &viewer,
        ))
        .await;
    assert_eq!(viewer_more.status(), StatusCode::OK);
    assert_eq!(
        ids(&Harness::json(&viewer_more)["cards"]),
        expected[24..].to_vec()
    );

    let (_, none_token) = h.create_admin("No permissions", "").await;
    let none = h.login(&none_token).await;
    for path in [
        "/posts?sort=recommended".to_string(),
        url_with_cursor("/posts/cards", &[("sort", "recommended")], &cursor),
    ] {
        let response = h.send(h.get_as(&path, &none)).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{path}");
    }
    let anonymous = Request::get(api_path("/posts?sort=recommended"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(h.send(anonymous).await.status(), StatusCode::UNAUTHORIZED);

    assert_eq!(
        post_states(&h).await,
        states_before,
        "ranking and cursor paging never change post states"
    );
}

#[tokio::test]
async fn recommended_preserves_filters_and_never_changes_post_state() {
    let h = harness();
    let channel = h.add_channel().await;
    seed_heuristic_history(&h, 5, 5).await;
    let base = chrono::Utc::now() - chrono::Duration::days(1);
    let seeds = vec![
        CatalogSeed::new("pixiv", "filter-pixiv-sky")
            .author("popular")
            .tags(&["sky"])
            .title("Alpha card")
            .description("needle in description")
            .imported_at(base),
        CatalogSeed::new("twitter", "filter-twitter")
            .author("popular")
            .title("Twitter card")
            .imported_at(base - chrono::Duration::minutes(1)),
        CatalogSeed::new("pixiv", "filter-explicit")
            .author("popular")
            .rating(Rating::Explicit)
            .title("Explicit card")
            .imported_at(base - chrono::Duration::minutes(2)),
        CatalogSeed::new("pixiv", "filter-ai")
            .author("popular")
            .tags(&["ai_generated"])
            .title("AI card")
            .imported_at(base - chrono::Duration::minutes(3)),
        CatalogSeed::new("pixiv", "filter-sent")
            .author("popular")
            .title("Sent card")
            .imported_at(base - chrono::Duration::minutes(4)),
        CatalogSeed::new("pixiv", "filter-approved")
            .author("popular")
            .title("Approved card")
            .decision(ReviewDecision::Approved, base - chrono::Duration::hours(2)),
        CatalogSeed::new("pixiv", "filter-rejected")
            .author("popular")
            .title("Rejected card")
            .decision(ReviewDecision::Rejected, base - chrono::Duration::hours(1)),
    ];
    let seeded = seed_catalog(&h, seeds).await;
    let pixiv_sky = seeded[0];
    let twitter = seeded[1];
    let explicit = seeded[2];
    let ai = seeded[3];
    let sent = seeded[4];
    let approved = seeded[5];
    let rejected = seeded[6];
    let channel_id = channel.id;
    let queue_id = h
        .state
        .db
        .call(move |conn| {
            Ok::<_, nujijushi::error::Error>(
                nujijushi::db::queue::enqueue_new(conn, sent, channel_id, 0)?
                    .expect("enqueued sent fixture"),
            )
        })
        .await
        .unwrap();
    h.state
        .db
        .call(move |conn| {
            nujijushi::db::queue::mark_sent(conn, queue_id, "7", chrono::Utc::now())?;
            Ok::<_, nujijushi::error::Error>(())
        })
        .await
        .unwrap();
    let states_before = post_states(&h).await;

    let baseline = recommended_ids(&h, "").await;
    assert_eq!(baseline.len(), 4);
    for id in [pixiv_sky, twitter, explicit, ai] {
        assert!(baseline.contains(&id));
    }
    for excluded in [sent, approved, rejected] {
        assert!(!baseline.contains(&excluded));
    }
    assert_eq!(recommended_ids(&h, "source=twitter").await, vec![twitter]);
    assert_eq!(recommended_ids(&h, "tag=sky").await, vec![pixiv_sky]);
    assert_eq!(recommended_ids(&h, "nsfw=yes").await, vec![explicit]);
    let sfw = recommended_ids(&h, "nsfw=no").await;
    assert!(!sfw.contains(&explicit));
    assert!(sfw.contains(&pixiv_sky) && sfw.contains(&twitter) && sfw.contains(&ai));
    assert_eq!(recommended_ids(&h, "ai=yes").await, vec![ai]);
    let not_ai = recommended_ids(&h, "ai=no").await;
    assert!(!not_ai.contains(&ai));
    assert!(not_ai.contains(&pixiv_sky) && not_ai.contains(&twitter) && not_ai.contains(&explicit));
    assert_eq!(recommended_ids(&h, "search=needle").await, vec![pixiv_sky]);
    let with_sent = recommended_ids(&h, "sent=all").await;
    assert_eq!(with_sent.len(), 5);
    assert!(with_sent.contains(&sent));
    assert_eq!(recommended_ids(&h, "sent=yes").await, vec![sent]);
    let not_sent = recommended_ids(&h, "sent=not_queued").await;
    assert!(!not_sent.contains(&sent));
    assert_eq!(not_sent.len(), 4);
    for filters in ["state=approved", "state=rejected", "state=all"] {
        let forced = recommended_ids(&h, filters).await;
        assert_eq!(forced.len(), 4, "{filters}");
        assert!(
            !forced.contains(&approved) && !forced.contains(&rejected),
            "{filters}"
        );
    }
    assert_eq!(
        recommended_ids(&h, "source=pixiv&tag=sky&nsfw=no&search=needle").await,
        vec![pixiv_sky]
    );

    let page = h.page("/posts?sort=recommended").await;
    for card in page["cards"].as_array().unwrap() {
        assert_eq!(card["state"], "new");
        assert_eq!(card["approval"]["source"], "heuristic");
        assert!(card["approval"]["model_version"].is_null());
    }
    let default_all = h.page("/posts?state=all").await;
    assert!(ids(&default_all["cards"]).contains(&approved));

    assert_eq!(
        post_states(&h).await,
        states_before,
        "Recommended filters and scoring never change post states"
    );
    let queue_state: String = h
        .state
        .db
        .call(move |conn| {
            let state: String =
                conn.query_row("SELECT state FROM queue WHERE id = ?1", [queue_id], |row| {
                    row.get(0)
                })?;
            Ok(state)
        })
        .await
        .unwrap();
    assert_eq!(queue_state, "sent");
}
