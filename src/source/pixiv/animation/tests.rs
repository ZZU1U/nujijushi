use std::io::{Cursor, Write};

use super::*;

fn png(color: [u8; 3]) -> Vec<u8> {
    let image = image::RgbImage::from_pixel(8, 8, image::Rgb(color));
    let mut bytes = Cursor::new(Vec::new());
    image.write_to(&mut bytes, Png).unwrap();
    bytes.into_inner()
}

fn archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, contents) in entries {
        zip.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(contents).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn frames() -> Vec<Frame> {
    vec![
        Frame {
            file: "000000.png".into(),
            delay: 80,
        },
        Frame {
            file: "000001.png".into(),
            delay: 90,
        },
    ]
}

#[test]
fn metadata_orders_frames_and_preserves_uneven_delays() {
    let dir = tempfile::tempdir().unwrap();
    let red = png([255, 0, 0]);
    let blue = png([0, 0, 255]);
    // ZIP entry order is not playback order. Unlisted entries are not used.
    std::fs::write(
        dir.path().join(ARCHIVE),
        archive(&[
            ("000001.png", &blue),
            ("../ignored.png", &blue),
            ("000000.png", &red),
        ]),
    )
    .unwrap();
    prepare(dir.path(), &frames()).unwrap();
    assert_eq!(
        std::fs::read(dir.path().join("frame-0000.png")).unwrap(),
        red
    );
    assert_eq!(
        std::fs::read(dir.path().join("frame-0001.png")).unwrap(),
        blue
    );
    let manifest = std::fs::read_to_string(dir.path().join(MANIFEST)).unwrap();
    assert_eq!(
        manifest,
        concat!(
            "ffconcat version 1.0\n",
            "file frame-0000.png\noption framerate 1000\nduration 0.080\n",
            "file frame-0001.png\noption framerate 1000\nduration 0.090\n",
            "file frame-0001.png\noption framerate 1000\n"
        )
    );
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 4);
}

#[test]
fn refuses_missing_or_non_image_frames() {
    let dir = tempfile::tempdir().unwrap();
    for (second, body) in [
        ("unlisted.png", png([0, 0, 0])),
        ("000001.png", b"ffconcat version 1.0\n".to_vec()),
    ] {
        std::fs::write(
            dir.path().join(ARCHIVE),
            archive(&[("000000.png", &png([0, 0, 0])), (second, &body)]),
        )
        .unwrap();
        assert!(prepare(dir.path(), &frames()).is_err());
        assert!(!dir.path().join(MANIFEST).exists());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn native_watched_import_outputs_one_video_and_keeps_artwork_metadata() {
    use std::os::unix::fs::PermissionsExt;

    use axum::{Json, Router, http::HeaderMap, routing::get};
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let mut cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
    cfg.ensure_layout().unwrap();
    cfg.pixiv_backend = crate::config::PixivBackend::Native;
    let ffmpeg = dir.path().join("fake-ffmpeg");
    std::fs::write(&ffmpeg, "#!/bin/sh\nset -eu\nfor arg in \"$@\"; do output=$arg; done\nprintf '%s' 'fixture mp4' > \"$output\"\n").unwrap();
    std::fs::set_permissions(&ffmpeg, std::fs::Permissions::from_mode(0o700)).unwrap();
    cfg.ffmpeg = ffmpeg.to_string_lossy().into_owned();
    std::fs::write(
        cfg.cookies_dir().join("pixiv.txt"),
        ".pixiv.net\tTRUE\t/\tTRUE\t0\tPHPSESSID\tfixture-session\n",
    )
    .unwrap();

    let payload = archive(&[
        ("000000.png", &png([255, 0, 0])),
        ("000001.png", &png([0, 0, 255])),
    ]);
    let routes = Router::new()
        .route("/ajax/illust/123", get(|| async { Json(json!({"error": false, "body": {
            "id":"123", "userId":"42", "userName":"Paper Bird", "title":"Animated drawing",
            "description":"<p>First sketch.</p>", "createDate":"2025-01-02T03:04:05Z", "xRestrict":1,
            "illustType":2, "pageCount":1,"width":8,"height":8, "tags":{"tags":[{"tag":"ink"}]}
        }})) }))
        .route("/ajax/illust/123/ugoira_meta", get(|headers: HeaderMap| async move {
            assert_eq!(headers["cookie"], "PHPSESSID=fixture-session");
            Json(json!({"error": false, "body": {
                "src":"https://i.pximg.net/img-zip-ugoira/img/2025/01/02/03/04/05/123_ugoira600x600.zip",
                "originalSrc":"https://i.pximg.net/img-zip-ugoira/img/2025/01/02/03/04/05/123_ugoira1920x1080.zip",
                "frames":[{"file":"000000.png", "delay":80}, {"file":"000001.png", "delay":90}]
            }}))
        }))
        .route("/img-zip-ugoira/img/2025/01/02/03/04/05/123_ugoira1920x1080.zip", get(move |headers: HeaderMap| {
            let payload = payload.clone();
            async move {
                assert!(headers.get("cookie").is_none());
                assert_eq!(headers["referer"], "https://www.pixiv.net/artworks/123");
                ([("content-type", "application/zip")], payload)
            }
        }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    cfg.pixiv_test_origin = Some(
        format!("http://{}", listener.local_addr().unwrap())
            .parse()
            .unwrap(),
    );
    let server = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    let posts = crate::source::fetch_watched(&cfg, "https://www.pixiv.net/artworks/123")
        .await
        .unwrap();
    let [post] = posts.as_slice() else {
        panic!("expected one normalized post")
    };
    assert_eq!(post.source_id, "123");
    assert_eq!(post.title.as_deref(), Some("Animated drawing"));
    assert_eq!(post.description.as_deref(), Some("First sketch."));
    assert_eq!(post.rating, crate::model::Rating::Questionable);
    assert_eq!(post.author.as_ref().unwrap().source_id, "42");
    assert_eq!(post.tags, ["ink", "sketch"]);
    let [file] = post.files.as_slice() else {
        panic!("expected one converted file")
    };
    assert!(file.is_video && file.path.ends_with("animation.mp4"));
    assert_eq!(std::fs::read(&file.path).unwrap(), b"fixture mp4");
    assert!(file.meta.as_ref().unwrap().contains("\"duration_ms\":170"));
    crate::source::cleanup_staging(&cfg, &posts);
    assert!(!file.path.exists());

    cfg.ffmpeg = dir
        .path()
        .join("missing-ffmpeg")
        .to_string_lossy()
        .into_owned();
    let error = crate::source::fetch_watched(&cfg, "https://www.pixiv.net/artworks/123")
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("check [import] ffmpeg"),
        "{error}"
    );
    assert_eq!(std::fs::read_dir(cfg.staging_dir()).unwrap().count(), 0);
    server.abort();
}
