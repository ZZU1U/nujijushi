use std::io::{Cursor, Write};
use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use chrono::DateTime;
use serde_json::{Value, json};
use tempfile::TempDir;

use super::*;
use crate::config::{Config, PawchiveBackend};
use crate::model::{PostState, Rating};

#[derive(Default)]
struct Fixture {
    profile: Value,
    posts: Vec<Value>,
    fail_media: bool,
    wide_media: bool,
    redirect_media: Option<&'static str>,
    requests: Vec<Uri>,
    user_agents: Vec<String>,
    file_requests: Vec<tokio::time::Instant>,
}

impl Fixture {
    fn from_api() -> Self {
        let value: Value =
            serde_json::from_str(include_str!("../../../tests/fixtures/pawchive_api.json"))
                .unwrap();
        Self {
            profile: value["profile"].clone(),
            posts: value["posts"].as_array().unwrap().clone(),
            ..Self::default()
        }
    }
}

struct TestServer {
    fixture: Arc<Mutex<Fixture>>,
    origin: url::Url,
    task: tokio::task::JoinHandle<()>,
}

impl TestServer {
    async fn start(fixture: Fixture) -> Self {
        let fixture = Arc::new(Mutex::new(fixture));
        let router = Router::new().fallback(respond).with_state(fixture.clone());
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", socket.local_addr().unwrap())
            .parse()
            .unwrap();
        Self {
            origin,
            fixture,
            task: tokio::spawn(async move { axum::serve(socket, router).await.unwrap() }),
        }
    }

    fn app(&self, home: &TempDir) -> AppState {
        let mut cfg = Config::load_from_home(home.path().to_path_buf()).unwrap();
        cfg.pawchive_backend = PawchiveBackend::Native;
        cfg.pawchive_test_origin = Some(self.origin.clone());
        cfg.gallery_dl = home.path().join("fake-gallery-dl").display().to_string();
        AppState::open(cfg, None).unwrap()
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn respond(
    State(fixture): State<Arc<Mutex<Fixture>>>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let mut fixture = fixture.lock().unwrap();
    fixture.requests.push(uri.clone());
    fixture.user_agents.push(
        headers
            .get(header::USER_AGENT)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_string(),
    );
    if !uri.path().starts_with("/api/") {
        fixture.file_requests.push(tokio::time::Instant::now());
    }
    let path: Vec<_> = uri.path().trim_start_matches('/').split('/').collect();
    match path.as_slice() {
        ["api", "v1", _service, "user", _creator] => {
            let page: Vec<_> = fixture
                .posts
                .iter()
                .skip(offset(&uri))
                .take(50)
                .cloned()
                .collect();
            Json(page).into_response()
        }
        ["api", "v1", _service, "user", _creator, "profile"] => {
            Json(fixture.profile.clone()).into_response()
        }
        ["api", "v1", _service, "user", _creator, "post", id] => fixture
            .posts
            .iter()
            .find(|post| post["id"].as_str() == Some(*id))
            .map(|post| Json(post.clone()).into_response())
            .unwrap_or_else(|| StatusCode::NOT_FOUND.into_response()),
        ["data", "missing", ..] => StatusCode::NOT_FOUND.into_response(),
        ["data", ..] if fixture.redirect_media.is_some() => (
            StatusCode::FOUND,
            [(header::LOCATION, fixture.redirect_media.unwrap())],
        )
            .into_response(),
        ["data", ..] | ["f", ..] | ["thumbnail", "data", ..] => {
            if fixture.fail_media {
                StatusCode::BAD_GATEWAY.into_response()
            } else if uri.path().ends_with(".zip") {
                ([(header::CONTENT_TYPE, "application/zip")], zip_archive()).into_response()
            } else {
                let seed = uri
                    .path()
                    .bytes()
                    .fold(0u32, |total, byte| total.wrapping_add(u32::from(byte)));
                let extra_width = if fixture.wide_media { 200 } else { 0 };
                (
                    [(header::CONTENT_TYPE, "image/png")],
                    png(seed % 20 + extra_width),
                )
                    .into_response()
            }
        }
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

fn offset(uri: &Uri) -> usize {
    uri.query()
        .and_then(|query| {
            url::form_urlencoded::parse(query.as_bytes())
                .find(|(key, _)| key.as_ref() == "o")
                .and_then(|(_, value)| value.parse().ok())
        })
        .unwrap_or(0)
}

fn zip_archive() -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in [
        ("one.png", png(1)),
        ("nested/two.png", png(2)),
        ("notes.psd", b"psd".to_vec()),
    ] {
        writer
            .start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(&bytes).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

fn png(extra_width: u32) -> Vec<u8> {
    let mut bytes = Cursor::new(Vec::new());
    image::RgbImage::from_pixel(8 + extra_width, 8, image::Rgb([10, 20, 30]))
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

async fn run_watch(state: &AppState) -> Result<JobReport> {
    let job = claim_watch(state).await;
    crate::jobs::run_job(state, &job).await
}

async fn claim_watch(state: &AppState) -> jobs::Job {
    let (id, created) = crate::jobs::create_watch_check_job(state, 1).await.unwrap();
    assert!(created);
    state
        .db
        .with(|conn| {
            jobs::set_state(conn, id, "running", None)?;
            Ok(jobs::get(conn, id)?.unwrap())
        })
        .unwrap()
}

fn create_watch(state: &AppState, initial: u16) {
    state
        .db
        .with(|conn| {
            watches::create(
                conn,
                "Pulsar",
                "https://pawchive.pw/patreon/user/2339026",
                initial,
            )
        })
        .unwrap();
}

fn stored_post(state: &AppState, id: &str) -> crate::model::Post {
    state
        .db
        .with(|conn| {
            let post_id = posts::find_by_source_id(conn, "pawchive", id)?.unwrap();
            posts::get(conn, post_id)
        })
        .unwrap()
}

#[tokio::test]
async fn pawchive_first_check_queues_three_thousand_eligible_works_across_pages() {
    let mut fixture = Fixture::from_api();
    let media = fixture.posts[1].clone();
    let audio = fixture.posts[2].clone();
    fixture.posts = (1..=3_200)
        .rev()
        .map(|id| {
            let mut item = if id > 3_100 {
                audio.clone()
            } else {
                media.clone()
            };
            item["id"] = json!(id.to_string());
            item["published"] =
                json!((DateTime::from_timestamp(1_750_000_000 + id, 0).unwrap()).to_rfc3339());
            item
        })
        .collect();
    let server = TestServer::start(fixture).await;
    let home = tempfile::tempdir().unwrap();
    let state = server.app(&home);
    create_watch(&state, 3_000);
    let job = claim_watch(&state).await;
    // Queue the complete first scan without downloading thousands of fixtures.
    let result =
        check_with_space(&state, 1, job.id, || Err(Error::LowStorage("test volume"))).await;
    assert!(result.unwrap_err().to_string().contains("3000 pending"));
    state
        .db
        .with(|conn| {
            let pending = watches::pending(conn, 1, 3_001, false)?;
            assert_eq!(pending.len(), 3_000);
            assert_eq!(pending.first().unwrap().0, "patreon_101");
            assert_eq!(pending.last().unwrap().0, "patreon_3100");
            Ok(())
        })
        .unwrap();
    let fixture = server.fixture.lock().unwrap();
    assert_eq!(fixture.requests.iter().map(offset).max(), Some(3_050));
    assert!(fixture.file_requests.is_empty());
}

#[tokio::test]
async fn pawchive_watch_stops_on_low_space_and_resumes_without_losing_posts() {
    use std::cell::Cell;

    let server = TestServer::start(Fixture::from_api()).await;
    let home = tempfile::tempdir().unwrap();
    let state = server.app(&home);
    create_watch(&state, 200);
    let job = claim_watch(&state).await;
    let checks = Cell::new(0);
    let result = check_with_space(&state, 1, job.id, || {
        checks.set(checks.get() + 1);
        if checks.get() > 1 {
            Err(Error::LowStorage("test volume"))
        } else {
            Ok(())
        }
    })
    .await;
    let message = result.as_ref().unwrap_err().to_string();
    assert!(message.contains("1 added"), "{message}");
    assert!(message.contains("1 pending"), "{message}");
    assert!(message.contains("Free space"), "{message}");
    finish(&state, job.id, &result).await.unwrap();
    assert_eq!(server.fixture.lock().unwrap().file_requests.len(), 1);
    let older = stored_post(&state, "patreon_176649415");
    let resumed = run_watch(&state).await.unwrap().message();
    assert!(resumed.contains("1 added"), "{resumed}");
    assert!(resumed.contains("0 pending"), "{resumed}");
    assert_eq!(stored_post(&state, "patreon_176649415").id, older.id);
    assert_eq!(stored_post(&state, "patreon_176707628").media.len(), 2);
    assert_eq!(server.fixture.lock().unwrap().file_requests.len(), 3);
}

#[tokio::test]
async fn native_pawchive_imports_media_creator_and_canonical_url() {
    let server = TestServer::start(Fixture::from_api()).await;
    let home = tempfile::tempdir().unwrap();
    let state = server.app(&home);

    let outcome = crate::jobs::import_target(
        &state,
        "https://pawchive.pw/patreon/user/2339026/post/176707628",
        None,
    )
    .await
    .unwrap();
    assert_eq!(outcome.created, 1);
    assert_eq!(outcome.files, 2);
    assert!(server.fixture.lock().unwrap().user_agents.iter().all(|ua| {
        ua == nujijushi_sources::pawchive::DOWNLOAD_USER_AGENT
            && ua.contains("https://github.com/ZZU1U/nujijushi")
            && !ua.contains("Mozilla")
    }));
    let post = stored_post(&state, "patreon_176707628");
    assert_eq!(post.source, "pawchive");
    assert_eq!(
        post.url.as_deref(),
        Some("https://pawchive.pw/patreon/user/2339026/post/176707628")
    );
    assert_eq!(post.title.as_deref(), Some("Pulsar in the Sheets"));
    assert_eq!(post.description.as_deref(), Some("First & second"));
    assert_eq!(post.rating, Rating::Explicit);
    assert_eq!(
        post.tags,
        vec![
            "cum".to_string(),
            "pulsar".to_string(),
            "sketch".to_string()
        ]
    );
    assert_eq!(
        post.posted_at.unwrap().to_rfc3339(),
        "2025-09-02T12:00:00+00:00"
    );
    assert_eq!(post.media.len(), 2);
    assert_eq!(post.media[0].ext, "png");
    assert_eq!(post.media[1].ext, "jpg");
    let author = post.author.unwrap();
    assert_eq!(author.source_id, "patreon_2339026");
    assert_eq!(author.name.as_deref(), Some("Pulsar"));
    assert_eq!(author.handle.as_deref(), Some("pulsarbird"));
    assert_eq!(
        author.url.as_deref(),
        Some("https://pawchive.pw/patreon/user/2339026")
    );
    assert!(
        server
            .fixture
            .lock()
            .unwrap()
            .requests
            .iter()
            .any(|uri| uri.path() == "/api/v1/patreon/user/2339026/post/176707628")
    );
}

#[tokio::test]
async fn native_pawchive_paces_files_across_concurrent_imports_and_redirects() {
    let mut fixture = Fixture::from_api();
    fixture.redirect_media = Some("https://n1.pawchive.pw/f/redirected.png");
    let server = TestServer::start(fixture).await;
    let home = tempfile::tempdir().unwrap();
    let state = server.app(&home);
    let target = "https://pawchive.pw/patreon/user/2339026/post/176707628";
    let (first, second) = tokio::join!(
        source::fetch_with(&state.cfg, target),
        source::fetch_with(&state.cfg, target)
    );
    let first = first.unwrap();
    let second = second.unwrap();
    source::cleanup_staging(&state.cfg, &first);
    source::cleanup_staging(&state.cfg, &second);
    let fixture = server.fixture.lock().unwrap();
    assert_eq!(fixture.file_requests.len(), 6);
    for pair in fixture.file_requests.windows(2) {
        assert!(
            pair[1].duration_since(pair[0]) >= std::time::Duration::from_secs(1),
            "file requests must be paced even across jobs and redirects"
        );
    }
}

#[tokio::test]
async fn native_pawchive_refuses_redirects_outside_its_file_servers() {
    let mut fixture = Fixture::from_api();
    fixture.redirect_media = Some("https://example.com/file.png");
    let server = TestServer::start(fixture).await;
    let home = tempfile::tempdir().unwrap();
    let state = server.app(&home);
    let error = source::fetch_with(
        &state.cfg,
        "https://pawchive.pw/patreon/user/2339026/post/176707628",
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("redirect refused"), "{error}");
    assert_eq!(server.fixture.lock().unwrap().file_requests.len(), 1);
}

#[tokio::test]
async fn auto_fit_applies_to_new_watched_posts() {
    let mut fixture = Fixture::from_api();
    fixture.wide_media = true;
    let server = TestServer::start(fixture).await;
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        home.path().join("config.toml"),
        "[import]\nauto_fit_telegram = true\n",
    )
    .unwrap();
    let state = server.app(&home);
    create_watch(&state, 1);

    run_watch(&state).await.unwrap();
    let post = stored_post(&state, "patreon_176707628");
    assert_eq!(post.state, PostState::New);
    let photo = &post.media[0];
    assert_eq!(photo.ext, "jpg");
    assert_eq!(photo.height, photo.width.map(|width| width.div_ceil(20)));
}

#[tokio::test]
async fn native_pawchive_watch_imports_initial_batch_then_only_new_posts() {
    let server = TestServer::start(Fixture::from_api()).await;
    let home = tempfile::tempdir().unwrap();
    let state = server.app(&home);
    create_watch(&state, 2);

    let report = run_watch(&state).await.unwrap();
    assert!(report.message().contains("2 added"), "{}", report.message());
    assert_eq!(
        state
            .db
            .with(|conn| watches::pending_count(conn, 1))
            .unwrap(),
        0
    );
    let checkpoint = state
        .db
        .with(|conn| Ok(watches::get(conn, 1)?.checkpoint))
        .unwrap();
    assert_eq!(
        checkpoint.unwrap().to_rfc3339(),
        "2025-09-02T12:00:00+00:00"
    );
    assert_eq!(
        stored_post(&state, "patreon_176707628").state,
        PostState::New
    );
    assert_eq!(
        stored_post(&state, "patreon_176649415").state,
        PostState::New
    );

    let new_post = json!({
        "id": "176800000",
        "service": "patreon",
        "user": "2339026",
        "title": "A new post",
        "content": "",
        "published": "2025-09-03T12:00:00",
        "added": "2025-09-03T12:05:00",
        "edited": null,
        "tags": null,
        "has_full": true,
        "file": {
            "name": "new.png",
            "path": "/99/88/new.png",
            "server": "https://n1.pawchive.pw"
        },
        "attachments": []
    });
    server.fixture.lock().unwrap().posts.insert(0, new_post);

    let report = run_watch(&state).await.unwrap();
    assert!(report.message().contains("1 added"), "{}", report.message());
    assert_eq!(
        state
            .db
            .with(|conn| watches::pending_count(conn, 1))
            .unwrap(),
        0
    );
    let checkpoint = state
        .db
        .with(|conn| Ok(watches::get(conn, 1)?.checkpoint))
        .unwrap();
    assert_eq!(
        checkpoint.unwrap().to_rfc3339(),
        "2025-09-03T12:00:00+00:00"
    );
    assert_eq!(
        stored_post(&state, "patreon_176800000").title.as_deref(),
        Some("A new post")
    );
    assert_eq!(
        stored_post(&state, "patreon_176800000").rating,
        Rating::Questionable
    );
}

#[tokio::test]
async fn native_pawchive_uses_the_thumbnail_when_the_full_file_is_missing() {
    let mut fixture = Fixture::from_api();
    fixture.profile = json!({
        "id": "94870823",
        "service": "fanbox",
        "name": "クカラチョ",
        "public_id": "kukaracho"
    });
    fixture.posts = vec![json!({
        "id": "10580414",
        "service": "fanbox",
        "user": "94870823",
        "title": "スイレン (free)",
        "content": "",
        "published": "2025-09-16T09:23:22",
        "added": "2026-06-11T00:00:00",
        "tags": "{free}",
        "has_full": false,
        "file": {
            "name": "page.jpeg",
            "path": "/missing/file.jpg",
            "server": "https://n3.pawchive.pw"
        },
        "attachments": []
    })];
    let server = TestServer::start(fixture).await;
    let home = tempfile::tempdir().unwrap();
    let state = server.app(&home);
    let outcome = crate::jobs::import_target(
        &state,
        "https://pawchive.pw/fanbox/user/94870823/post/10580414",
        None,
    )
    .await
    .unwrap();
    assert_eq!(outcome.created, 1);
    let post = stored_post(&state, "fanbox_10580414");
    assert_eq!(
        post.notes.as_deref(),
        Some("thumbnail only (full media missing)")
    );
    assert_eq!(post.media.len(), 1);
    assert_eq!(post.media[0].ext, "jpeg");
    assert_eq!(post.title.as_deref(), Some("スイレン (free)"));
    let requests = server.fixture.lock().unwrap().requests.clone();
    assert!(
        requests
            .iter()
            .any(|uri| uri.path() == "/thumbnail/data/missing/file.jpg"),
        "{requests:?}"
    );
    assert!(
        !requests
            .iter()
            .any(|uri| uri.path() == "/data/missing/file.jpg"),
        "{requests:?}"
    );
}

#[tokio::test]
async fn native_pawchive_extracts_zip_archives() {
    let mut fixture = Fixture::from_api();
    fixture.posts = vec![json!({
        "id": "zip-post",
        "service": "patreon",
        "user": "2339026",
        "title": "ZIP pack",
        "content": "",
        "published": "2025-09-16T09:23:22",
        "tags": "{free}",
        "has_full": true,
        "file": {
            "name": "pack.zip",
            "path": "/aa/bb/pack.zip",
            "server": "https://n3.pawchive.pw"
        },
        "attachments": [{
            "name": "pack.zip",
            "path": "/cc/dd/pack.zip",
            "server": "https://n3.pawchive.pw"
        }]
    })];
    let server = TestServer::start(fixture).await;
    let home = tempfile::tempdir().unwrap();
    let state = server.app(&home);
    let outcome = crate::jobs::import_target(
        &state,
        "https://pawchive.pw/patreon/user/2339026/post/zip-post",
        None,
    )
    .await
    .unwrap();
    assert_eq!(outcome.created, 1);
    assert_eq!(outcome.files, 4);
    let post = stored_post(&state, "patreon_zip-post");
    assert_eq!(post.media.len(), 4);
    assert_eq!(post.notes, None);
    let names: Vec<_> = post
        .media
        .iter()
        .map(|media| media.meta_json.as_deref().unwrap_or(""))
        .collect();
    assert!(names[0].contains("\"entry\":\"one.png\""), "{}", names[0]);
    assert!(names[0].contains("\"archive_index\":1"));
    assert!(names[2].contains("\"archive_index\":2"));
    assert_eq!(post.media[0].blob_hash, post.media[2].blob_hash);
    assert!(
        names[1].contains("\"entry\":\"nested/two.png\""),
        "{}",
        names[1]
    );
    assert!(
        server
            .fixture
            .lock()
            .unwrap()
            .requests
            .iter()
            .any(|uri| uri.path() == "/data/aa/bb/pack.zip")
    );
}

#[tokio::test]
async fn native_pawchive_import_rejects_a_post_without_playable_media() {
    let server = TestServer::start(Fixture::from_api()).await;
    let home = tempfile::tempdir().unwrap();
    let state = server.app(&home);
    let error = source::fetch_with(
        &state.cfg,
        "https://pawchive.pw/patreon/user/2339026/post/176000000",
    )
    .await
    .unwrap_err();
    assert!(
        error.to_string().contains("no downloadable image or video"),
        "{error}"
    );
}

#[tokio::test]
async fn native_pawchive_media_failure_surfaces_the_download_error() {
    let mut fixture = Fixture::from_api();
    fixture.fail_media = true;
    let server = TestServer::start(fixture).await;
    let home = tempfile::tempdir().unwrap();
    let state = server.app(&home);
    let error = crate::jobs::import_target(
        &state,
        "https://pawchive.pw/patreon/user/2339026/post/176707628",
        None,
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("download failed"), "{error}");
}
