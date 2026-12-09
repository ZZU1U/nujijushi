//! End-to-end watched X artist feeds: media plus reposts, through a fake
//! `gallery-dl` placed in the temporary home.
//!
//! The watch has to scan two timelines. `/media` lists the artist's own posts;
//! `/reposts` lists retweets, whose gallery-dl metadata names the wrapper tweet
//! (`tweet_id`) and the original one (`retweet_id`) separately. The archive must
//! keep the original post's identity, attribution, content and publication time,
//! while the watch checkpoint moves with the repost activity (the wrapper
//! `date`) so a late repost of an old original is not skipped.

#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;

use chrono::{DateTime, Utc};
use nujijushi::config::Config;
use nujijushi::db::{jobs as job_db, posts, watches};
use nujijushi::jobs::JobReport;
use nujijushi::model::Post;
use nujijushi::state::AppState;
use serde_json::{Value, json};
use tempfile::TempDir;

const WATCH_URL: &str = "https://x.com/example_artist/media";

/// Records every invocation as one `|`-joined line so concurrent scans cannot
/// interleave a separator with an argument list. Scans load `media.json` or
/// `reposts.json`; a download copies `status-<id>.png` and its sidecar. Any
/// unexpected target fails loudly so a wrong identity is visible as a failed
/// import instead of a silently skipped one.
const SCRIPT: &str = r#"#!/bin/sh
set -eu
dir=$(dirname "$0")
line=""
for arg in "$@"; do
    line="$line|$arg"
done
printf '%s\n' "$line" >> "$dir/args.log"

scan=false
staging=
target=
while [ "$#" -gt 0 ]; do
    case "$1" in
        --dump-json) scan=true ;;
        -d) staging="$2"; shift ;;
        http*) target="$1" ;;
    esac
    shift
done

if [ "$scan" = true ]; then
    case "$target" in
        *"/reposts"*)
            if [ -f "$dir/fail-reposts" ]; then
                printf 'reposts timeline unavailable\n' >&2
                exit 4
            fi
            cat "$dir/reposts.json"
            ;;
        *"/media"*)
            cat "$dir/media.json"
            ;;
        *)
            printf 'unexpected scan target %s\n' "$target" >&2
            exit 3
            ;;
    esac
else
    case "$target" in
        https://x.com/i/web/status/*) id="${target##*/}" ;;
        *)
            printf 'unexpected download target %s\n' "$target" >&2
            exit 3
            ;;
    esac
    if [ ! -f "$dir/status-$id.png" ]; then
        printf 'unexpected download %s\n' "$id" >&2
        exit 9
    fi
    cp "$dir/status-$id.png" "$staging/${id}_1.png"
    cp "$dir/status-$id.json" "$staging/${id}_1.png.json"
fi
"#;

struct Fixture {
    dir: TempDir,
    state: AppState,
}

impl Fixture {
    fn new(initial_batch: u16) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("fake-gallery-dl");
        std::fs::write(&script, SCRIPT).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        image::RgbImage::from_pixel(8, 8, image::Rgb([20, 40, 60]))
            .save(dir.path().join("original.png"))
            .unwrap();
        let mut cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
        cfg.gallery_dl = script.display().to_string();
        let state = AppState::open(cfg, None).unwrap();
        state
            .db
            .with(|conn| watches::create(conn, "X artist", WATCH_URL, initial_batch))
            .unwrap();
        Self { dir, state }
    }

    /// Metadata sidecar for a downloaded original status: gallery-dl's
    /// transformed user object (`name` is the screen name, `nick` the display
    /// name).
    fn add_status(
        &self,
        id: u64,
        date: &str,
        content: &str,
        handle: &str,
        nick: &str,
        user_id: &str,
    ) {
        std::fs::copy(
            self.dir.path().join("original.png"),
            self.dir.path().join(format!("status-{id}.png")),
        )
        .unwrap();
        let sidecar = json!({
            "category": "twitter",
            "tweet_id": id,
            "date": date,
            "content": content,
            "user": {"id": user_id, "name": handle, "nick": nick},
        });
        std::fs::write(
            self.dir.path().join(format!("status-{id}.json")),
            serde_json::to_vec(&sidecar).unwrap(),
        )
        .unwrap();
    }

    fn set_media(&self, records: &[Value]) {
        self.write_listing("media.json", records);
    }

    fn set_reposts(&self, records: &[Value]) {
        self.write_listing("reposts.json", records);
    }

    fn write_listing(&self, name: &str, records: &[Value]) {
        std::fs::write(
            self.dir.path().join(name),
            serde_json::to_vec(records).unwrap(),
        )
        .unwrap();
    }

    async fn run_watch(&self) -> nujijushi::error::Result<JobReport> {
        let (id, created) = nujijushi::jobs::create_watch_check_job(&self.state, 1)
            .await
            .unwrap();
        assert!(created, "the previous check must be terminal");
        let job = self
            .state
            .db
            .with(|conn| {
                job_db::set_state(conn, id, "running", None)?;
                Ok(job_db::get(conn, id)?.unwrap())
            })
            .unwrap();
        nujijushi::jobs::run_job(&self.state, &job).await
    }

    fn watch(&self) -> watches::Watch {
        self.state.db.with(|conn| watches::get(conn, 1)).unwrap()
    }

    fn stored_post(&self, source_id: &str) -> Option<Post> {
        let id = self
            .state
            .db
            .with(|conn| posts::find_by_source_id(conn, "twitter", source_id))
            .unwrap()?;
        Some(self.state.db.with(|conn| posts::get(conn, id)).unwrap())
    }

    fn post_count(&self) -> i64 {
        self.state.db.with(|conn| posts::count(conn, None)).unwrap()
    }

    fn clear_log(&self) {
        let _ = std::fs::remove_file(self.dir.path().join("args.log"));
    }

    fn invocations(&self) -> Vec<Vec<String>> {
        std::fs::read_to_string(self.dir.path().join("args.log"))
            .unwrap_or_default()
            .lines()
            .filter(|line| !line.is_empty())
            .map(|line| {
                line.trim_start_matches('|')
                    .split('|')
                    .map(str::to_owned)
                    .collect()
            })
            .collect()
    }

    fn scans(&self) -> Vec<Vec<String>> {
        self.invocations()
            .into_iter()
            .filter(|args| args.iter().any(|arg| arg == "--dump-json"))
            .collect()
    }

    fn downloaded_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .invocations()
            .into_iter()
            .filter(|args| !args.iter().any(|arg| arg == "--dump-json"))
            .filter_map(|args| {
                let target = args
                    .iter()
                    .rev()
                    .find(|arg| arg.starts_with("http"))?
                    .clone();
                target.rsplit('/').next().map(str::to_owned)
            })
            .collect();
        ids.sort();
        ids
    }
}

/// One media-timeline record: the artist's own tweet.
fn media(tweet_id: u64, date: &str, content: &str) -> Value {
    json!([
        3,
        format!("https://pbs.twimg.com/media/{tweet_id}.jpg"),
        {
            "category": "twitter",
            "tweet_id": tweet_id,
            "date": date,
            "content": content,
            "user": {"id": "77", "name": "example_artist", "nick": "Example Artist"},
            "possibly_sensitive": false,
        }
    ])
}

/// One repost record in gallery-dl's current shape: `tweet_id` is the wrapper,
/// `retweet_id` the original, `date` the repost activity and `date_original` the
/// original's publication time. `author` is the original artist; `user` is the
/// watched profile that reposted it.
fn repost(wrapper_id: u64, original_id: u64, date: &str, date_original: &str) -> Value {
    json!([
        3,
        format!("https://pbs.twimg.com/media/{original_id}.jpg"),
        {
            "category": "twitter",
            "tweet_id": wrapper_id,
            "retweet_id": original_id,
            "date": date,
            "date_original": date_original,
            "content": format!("RT @original_artist: listing-only text {original_id}"),
            "author": {"id": "88", "name": "original_artist", "nick": "Original Artist"},
            "user": {"id": "77", "name": "example_artist", "nick": "Example Artist"},
        }
    ])
}

fn ts(value: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(value)
        .unwrap()
        .with_timezone(&Utc)
}

fn scan_target(args: &[String]) -> &str {
    args.iter()
        .rev()
        .find(|arg| arg.starts_with("http"))
        .map(String::as_str)
        .expect("scan target")
}

fn option_value<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.windows(2)
        .find(|pair| pair[0] == name)
        .map(|pair| pair[1].as_str())
}

#[tokio::test]
async fn x_watch_imports_media_and_reposts_with_original_identity() {
    let fixture = Fixture::new(10);
    fixture.add_status(
        1001,
        "2025-06-01 00:00:00",
        "downloaded first artwork",
        "example_artist",
        "Example Artist",
        "77",
    );
    fixture.add_status(
        1002,
        "2019-01-01 00:00:00",
        "downloaded old artwork",
        "original_artist",
        "Original Artist",
        "88",
    );
    fixture.set_media(&[media(1001, "2025-06-01 00:00:00", "media listing text")]);
    fixture.set_reposts(&[
        // The same original also appears in the media list: dedup by original id.
        repost(2001, 1001, "2025-06-01 12:00:00", "2025-06-01 00:00:00"),
        // A repost of an old original: its activity is the repost time.
        repost(2002, 1002, "2025-06-02 00:00:00", "2019-01-01 00:00:00"),
    ]);

    let report = fixture.run_watch().await.unwrap();
    let message = report.message();
    assert!(message.contains("2 added"), "{message}");
    assert!(message.contains("0 pending"), "{message}");

    // Both timelines are scanned, each with its own retweet setting and the
    // same first-check window.
    let scans = fixture.scans();
    assert_eq!(scans.len(), 2, "{scans:?}");
    let media_scan = scans
        .iter()
        .find(|args| scan_target(args).ends_with("/media"))
        .expect("media scan");
    let reposts_scan = scans
        .iter()
        .find(|args| scan_target(args).ends_with("/reposts"))
        .expect("reposts scan");
    assert!(
        media_scan
            .iter()
            .any(|arg| arg == "extractor.twitter.retweets=false")
    );
    assert!(
        reposts_scan
            .iter()
            .any(|arg| arg == "extractor.twitter.retweets=true")
    );
    for scan in [media_scan, reposts_scan] {
        assert_eq!(option_value(scan, "--post-range"), Some("1-10"), "{scan:?}");
        assert!(!scan.iter().any(|arg| arg == "--date-after"), "{scan:?}");
    }

    // The original status URL is downloaded once per original; the wrapper ids
    // are never archive identities.
    assert_eq!(fixture.downloaded_ids(), ["1001", "1002"]);
    assert!(fixture.stored_post("2001").is_none());
    assert!(fixture.stored_post("2002").is_none());
    assert_eq!(fixture.post_count(), 2);

    let first = fixture.stored_post("1001").expect("original media post");
    assert_eq!(first.source_id, "1001");
    assert_eq!(
        first.url.as_deref(),
        Some("https://x.com/i/web/status/1001")
    );
    assert_eq!(first.posted_at, Some(ts("2025-06-01T00:00:00Z")));
    assert_eq!(
        first.description.as_deref(),
        Some("downloaded first artwork"),
        "content comes from the downloaded original, not the listing"
    );
    let author = first.author.as_ref().unwrap();
    assert_eq!(author.source_id, "77");
    assert_eq!(author.handle.as_deref(), Some("example_artist"));
    assert_eq!(author.name.as_deref(), Some("Example Artist"));
    assert_eq!(first.media.len(), 1);

    let reposted = fixture.stored_post("1002").expect("original reposted post");
    assert_eq!(
        reposted.source_id, "1002",
        "the original tweet id, not 2002"
    );
    assert_eq!(
        reposted.url.as_deref(),
        Some("https://x.com/i/web/status/1002")
    );
    assert_eq!(
        reposted.posted_at,
        Some(ts("2019-01-01T00:00:00Z")),
        "the archived post keeps the original publication time"
    );
    assert_eq!(
        reposted.description.as_deref(),
        Some("downloaded old artwork"),
        "the RT prefix and wrapper text are not archived"
    );
    let author = reposted.author.as_ref().unwrap();
    assert_eq!(author.source_id, "88");
    assert_eq!(author.handle.as_deref(), Some("original_artist"));
    assert_eq!(author.name.as_deref(), Some("Original Artist"));
    assert_eq!(reposted.media.len(), 1);

    // The checkpoint follows repost activity, not the original's age.
    assert_eq!(fixture.watch().checkpoint, Some(ts("2025-06-02T00:00:00Z")));
}

#[tokio::test]
async fn x_watch_skips_an_archived_original_and_keeps_a_late_reposts_original_date() {
    let fixture = Fixture::new(10);
    fixture.add_status(
        1001,
        "2025-06-01 00:00:00",
        "baseline artwork",
        "example_artist",
        "Example Artist",
        "77",
    );
    fixture.add_status(
        1003,
        "2019-05-05 00:00:00",
        "late old artwork",
        "original_artist",
        "Original Artist",
        "88",
    );
    // Archive the original outside the watch, as a direct import would. The
    // watch has never recorded this source id, so the next check really reaches
    // the archive-level skip instead of hitting its own handled row.
    let archived =
        nujijushi::jobs::import_target(&fixture.state, "https://x.com/i/web/status/1001", None)
            .await
            .unwrap();
    assert_eq!(archived.post_ids.len(), 1);
    fixture.clear_log();

    // The first watch check sees a repost of that archived original. It resolves
    // to the original id and is skipped before any download.
    fixture.set_media(&[]);
    fixture.set_reposts(&[repost(
        2001,
        1001,
        "2025-06-05 00:00:00",
        "2025-06-01 00:00:00",
    )]);
    let report = fixture.run_watch().await.unwrap();
    let message = report.message();
    assert!(message.contains("0 added"), "{message}");
    assert!(
        message.contains("1 skipped (already archived)"),
        "{message}"
    );
    assert!(
        fixture.downloaded_ids().is_empty(),
        "an archived original must not be downloaded again"
    );
    assert_eq!(fixture.post_count(), 1);
    assert_eq!(fixture.watch().checkpoint, Some(ts("2025-06-05T00:00:00Z")));

    // A late repost's activity is after the checkpoint even though the original
    // predates it by years; the archived post keeps the original date.
    fixture.clear_log();
    fixture.set_media(&[]);
    fixture.set_reposts(&[repost(
        2003,
        1003,
        "2025-06-06 00:00:00",
        "2019-05-05 00:00:00",
    )]);
    let report = fixture.run_watch().await.unwrap();
    let message = report.message();
    assert!(message.contains("1 added"), "{message}");
    assert_eq!(fixture.downloaded_ids(), ["1003"]);
    let post = fixture.stored_post("1003").expect("late repost");
    assert_eq!(post.source_id, "1003");
    assert_eq!(post.url.as_deref(), Some("https://x.com/i/web/status/1003"));
    assert_eq!(post.posted_at, Some(ts("2019-05-05T00:00:00Z")));
    // Both timelines are bound to the same checkpoint window, minus the second
    // that keeps an item published at the checkpoint itself inside the scan.
    let expected_cutoff = (ts("2025-06-05T00:00:00Z").timestamp() - 1).to_string();
    for scan in fixture.scans() {
        assert_eq!(
            option_value(&scan, "--date-after"),
            Some(expected_cutoff.as_str()),
            "{scan:?}"
        );
        assert!(!scan.iter().any(|arg| arg == "--post-range"), "{scan:?}");
    }
    assert_eq!(fixture.post_count(), 2);
    assert_eq!(fixture.watch().checkpoint, Some(ts("2025-06-06T00:00:00Z")));

    // Repeating the check over the same listings is idempotent.
    fixture.clear_log();
    let report = fixture.run_watch().await.unwrap();
    let message = report.message();
    assert!(message.contains("0 added"), "{message}");
    assert!(message.contains("0 pending"), "{message}");
    assert!(fixture.downloaded_ids().is_empty(), "{message}");
    assert_eq!(fixture.post_count(), 2);
    assert_eq!(fixture.watch().checkpoint, Some(ts("2025-06-06T00:00:00Z")));
}

#[tokio::test]
async fn x_watch_caps_the_first_check_across_both_timelines_by_activity() {
    let fixture = Fixture::new(2);
    for (id, date) in [
        (1001, "2025-06-01 00:00:00"),
        (1002, "2019-01-01 00:00:00"),
        (1003, "2019-01-01 00:00:00"),
        (1004, "2025-06-04 00:00:00"),
    ] {
        fixture.add_status(
            id,
            date,
            "artwork",
            "example_artist",
            "Example Artist",
            "77",
        );
    }
    fixture.set_media(&[
        media(1001, "2025-06-01 00:00:00", "oldest text"),
        media(1004, "2025-06-04 00:00:00", "newest text"),
    ]);
    fixture.set_reposts(&[
        repost(2002, 1002, "2025-06-05 00:00:00", "2019-01-01 00:00:00"),
        repost(2003, 1003, "2025-06-02 00:00:00", "2019-01-01 00:00:00"),
    ]);

    let report = fixture.run_watch().await.unwrap();
    assert!(report.message().contains("2 added"), "{}", report.message());
    for scan in fixture.scans() {
        assert_eq!(option_value(&scan, "--post-range"), Some("1-2"), "{scan:?}");
        assert!(!scan.iter().any(|arg| arg == "--date-after"), "{scan:?}");
    }

    // Activity order across both timelines: 06-05 (1002), 06-04 (1004),
    // 06-02 (1003), 06-01 (1001); the first check keeps the two newest.
    assert!(fixture.stored_post("1002").is_some());
    assert!(fixture.stored_post("1004").is_some());
    assert!(fixture.stored_post("1001").is_none());
    assert!(fixture.stored_post("1003").is_none());
    assert_eq!(fixture.downloaded_ids(), ["1002", "1004"]);
    assert_eq!(fixture.watch().checkpoint, Some(ts("2025-06-05T00:00:00Z")));
}

#[tokio::test]
async fn x_watch_keeps_the_checkpoint_when_the_reposts_timeline_fails() {
    let fixture = Fixture::new(10);
    fixture.add_status(
        1001,
        "2025-06-01 00:00:00",
        "baseline artwork",
        "example_artist",
        "Example Artist",
        "77",
    );
    fixture.set_media(&[media(1001, "2025-06-01 00:00:00", "baseline text")]);
    fixture.set_reposts(&[]);
    fixture.run_watch().await.unwrap();
    let checkpoint = fixture.watch().checkpoint;
    assert_eq!(checkpoint, Some(ts("2025-06-01T00:00:00Z")));
    fixture.clear_log();

    fixture.set_media(&[]);
    fixture.set_reposts(&[repost(
        2002,
        1002,
        "2025-06-02 00:00:00",
        "2019-01-01 00:00:00",
    )]);
    std::fs::write(fixture.dir.path().join("fail-reposts"), "").unwrap();
    let error = fixture.run_watch().await.unwrap_err().to_string();
    assert!(
        error.to_ascii_lowercase().contains("repost"),
        "the failure must name the reposts timeline: {error}"
    );

    // The failed scan must not advance the checkpoint or touch the archive.
    assert_eq!(fixture.watch().checkpoint, checkpoint);
    assert_eq!(fixture.post_count(), 1);
    assert!(fixture.downloaded_ids().is_empty());
    assert_eq!(fixture.scans().len(), 2, "both timelines are attempted");
}
