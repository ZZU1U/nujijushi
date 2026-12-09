use std::path::{Path, PathBuf};

use reqwest::header::{CONTENT_TYPE, REFERER};
use tokio::io::AsyncWriteExt;

use crate::config::Config;
use crate::error::{Error, Result};

/// Free space a download must leave on its volume after it completes. The
/// watch preflight rechecks this between posts; this is the write-time guard
/// for a single file that can consume the rest of the disk on its own.
pub(super) const SPACE_HEADROOM_BYTES: u64 = 64 * 1024 * 1024;
/// `statvfs` between chunks would be called thousands of times for a large
/// file; rechecking on each 64 MiB written bounds the overshoot to that.
const SPACE_CHECK_INTERVAL: u64 = 64 * 1024 * 1024;

/// Pure decision used by the download loop: `None` (non-Unix or an unreadable
/// volume) stays permissive — the ENOSPC propagation and the watch preflight
/// still stop the import, they just cannot predict it.
pub(super) fn space_ok(available: Option<u64>, needed: u64) -> bool {
    available.is_none_or(|available| available.saturating_sub(needed) >= SPACE_HEADROOM_BYTES)
}

/// Discard incomplete downloads, including when the enclosing job times out.
pub(super) struct StagingDir {
    path: PathBuf,
    complete: bool,
}

impl StagingDir {
    pub(super) fn new(cfg: &Config, prefix: &str) -> Result<Self> {
        let parent = cfg.staging_dir();
        std::fs::create_dir_all(&parent)?;
        let path = parent.join(format!("{prefix}{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&path)?;
        Ok(Self {
            path,
            complete: false,
        })
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn finish(mut self) {
        self.complete = true;
    }
}

impl Drop for StagingDir {
    fn drop(&mut self) {
        if !self.complete {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

pub(super) async fn download(
    http: &reqwest::Client,
    url: url::Url,
    referer: &str,
    path: &Path,
    label: &str,
    content_prefix: &str,
) -> Result<()> {
    let failure = || Error::other(format!("{label} download failed"));
    let response = http
        .get(url)
        .header(REFERER, referer)
        .send()
        .await
        .map_err(|_| failure())?;
    download_response(response, path, label, content_prefix).await
}

pub(super) async fn download_response(
    response: reqwest::Response,
    path: &Path,
    label: &str,
    content_prefix: &str,
) -> Result<()> {
    download_response_bounded(response, path, label, content_prefix, u64::MAX).await
}

pub(super) async fn download_response_bounded(
    mut response: reqwest::Response,
    path: &Path,
    label: &str,
    content_prefix: &str,
    byte_limit: u64,
) -> Result<()> {
    let failure = || Error::other(format!("{label} download failed"));
    if response.status() != reqwest::StatusCode::OK {
        return Err(Error::other(format!(
            "{label} download failed (HTTP {})",
            response.status()
        )));
    }
    if response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            !value.starts_with(content_prefix) && value != "application/octet-stream"
        })
    {
        return Err(Error::other(format!(
            "{label} has an unexpected content type"
        )));
    }
    let too_large = || Error::other(format!("{label} exceeds the download size limit"));
    if response
        .content_length()
        .is_some_and(|len| len > byte_limit)
    {
        return Err(too_large());
    }
    let available = crate::storage::stats::available_bytes(path.parent().unwrap_or(path));
    if response
        .content_length()
        .is_some_and(|len| !space_ok(available, len))
    {
        return Err(Error::LowStorage("staged downloads"));
    }
    let mut file = tokio::fs::File::create(path).await?;
    let mut written = 0;
    let mut next_space_check = SPACE_CHECK_INTERVAL;
    while let Some(chunk) = response.chunk().await.map_err(|_| failure())? {
        if chunk.len() as u64 > byte_limit - written {
            return Err(too_large());
        }
        file.write_all(&chunk).await?;
        written += chunk.len() as u64;
        if written >= next_space_check {
            next_space_check = next_space_check.saturating_add(SPACE_CHECK_INTERVAL);
            if !space_ok(
                crate::storage::stats::available_bytes(path.parent().unwrap_or(path)),
                0,
            ) {
                return Err(Error::LowStorage("staged downloads"));
            }
        }
    }
    file.flush().await?;
    if written == 0 {
        return Err(Error::other(format!("{label} is empty")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn space_budget_leaves_headroom() {
        // An unreadable volume stays permissive; other guards still stop it.
        assert!(space_ok(None, u64::MAX));
        assert!(!space_ok(Some(SPACE_HEADROOM_BYTES), 1));
        assert!(space_ok(Some(SPACE_HEADROOM_BYTES + 1), 1));
        assert!(!space_ok(Some(SPACE_HEADROOM_BYTES + 5), 6));
    }
}
