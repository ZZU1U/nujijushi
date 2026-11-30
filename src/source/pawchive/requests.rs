//! Pawchive's owner asks for identifiable clients, at most one file request
//! per second, and no more than five active downloads. Be conservative: share
//! one slot across native downloads and entire gallery-dl download processes.

use std::time::Duration;

use tokio::sync::{Mutex, MutexGuard};
use tokio::time::Instant;

static FILE_REQUESTS: FileRequests = FileRequests::new();

struct FileRequests {
    next: Mutex<Option<Instant>>,
}

impl FileRequests {
    const fn new() -> Self {
        Self {
            next: Mutex::const_new(None),
        }
    }

    async fn acquire(&self) -> FileRequest<'_> {
        let next = self.next.lock().await;
        if let Some(until) = *next {
            tokio::time::sleep_until(until).await;
        }
        FileRequest(next)
    }
}

/// Hold until the body is consumed (or the subprocess exits), including errors
/// and cancellation. Waiting a full second after completion also prevents bursts
/// across jobs and across the native/gallery-dl backend boundary.
pub(in crate::source) struct FileRequest<'a>(MutexGuard<'a, Option<Instant>>);

impl Drop for FileRequest<'_> {
    fn drop(&mut self) {
        *self.0 = Some(Instant::now() + Duration::from_secs(1));
    }
}

pub(in crate::source) async fn file_request() -> FileRequest<'static> {
    FILE_REQUESTS.acquire().await
}

pub(in crate::source) fn is_target(target: &str) -> bool {
    url::Url::parse(target).ok().is_some_and(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.host_str().is_some_and(|host| {
                host == "pawchive.pw"
                    || host.ends_with(".pawchive.pw")
                    || host == "pawchive.st"
                    || host.ends_with(".pawchive.st")
            })
    })
}

pub(in crate::source) fn gallery_dl_args(download_files: bool) -> Vec<String> {
    let user_agent = nujijushi_sources::pawchive::DOWNLOAD_USER_AGENT;
    let mut args = vec![
        "--user-agent".into(),
        user_agent.into(),
        "--sleep-request".into(),
        "1".into(),
    ];
    if download_files {
        // Pawchive supplies a file-specific User-Agent. The session override
        // alone does not replace it; downloader headers take precedence.
        args.extend([
            "-o".into(),
            format!("downloader.http.headers.User-Agent={user_agent}"),
            "--sleep".into(),
            "1".into(),
            "--sleep-retries".into(),
            "1".into(),
        ]);
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_only_pawchive_hosts() {
        for target in [
            "https://pawchive.pw/posts",
            "https://www.pawchive.st/patreon/user/1",
            "https://n1.pawchive.pw/data/image.jpg",
        ] {
            assert!(is_target(target), "{target}");
        }
        for target in [
            "https://pawchive.pw.example.com/posts",
            "https://notpawchive.pw/posts",
            "https://pawchive.pw@example.com/posts",
            "file:///tmp/pawchive.pw",
        ] {
            assert!(!is_target(target), "{target}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn holds_the_slot_and_cools_down_after_completion() {
        let requests = FileRequests::new();
        let first = requests.acquire().await;
        let waiting = requests.acquire();
        tokio::pin!(waiting);
        assert!(
            tokio::time::timeout(Duration::from_secs(10), &mut waiting)
                .await
                .is_err()
        );
        drop(first);
        let released = Instant::now();
        let second = waiting.await;
        assert_eq!(released.elapsed(), Duration::from_secs(1));
        drop(second);
        let released = Instant::now();
        let _third = requests.acquire().await;
        assert_eq!(released.elapsed(), Duration::from_secs(1));
    }

    #[tokio::test(start_paused = true)]
    async fn cancellation_releases_the_slot_but_preserves_the_cooldown() {
        let requests = std::sync::Arc::new(FileRequests::new());
        let worker_requests = requests.clone();
        let (started, ready) = tokio::sync::oneshot::channel();
        let worker = tokio::spawn(async move {
            let _slot = worker_requests.acquire().await;
            started.send(()).unwrap();
            std::future::pending::<()>().await;
        });
        ready.await.unwrap();
        worker.abort();
        assert!(worker.await.unwrap_err().is_cancelled());
        let released = Instant::now();
        let _next = requests.acquire().await;
        assert_eq!(released.elapsed(), Duration::from_secs(1));
    }
}
