//! Turn Pixiv's timed frame archive into a single, publishable video.

use std::fmt::Write as _;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

use image::ImageFormat::{Jpeg, Png};
use nujijushi_sources::pixiv::{Animation, Frame};

use super::super::{PostFile, staging};
use crate::config::Config;
use crate::error::{Error, Result};

const MAX_ZIP_BYTES: u64 = 512 * 1024 * 1024;
const MAX_FRAME_BYTES: u64 = 64 * 1024 * 1024;
const MAX_FRAME_TOTAL: u64 = 2 * 1024 * 1024 * 1024;
const MAX_FRAME_PIXELS: u64 = 64 * 1024 * 1024;
const MAX_ZIP_ENTRIES: usize = 2_000;
const ARCHIVE: &str = "frames.zip";
const MANIFEST: &str = "frames.ffconcat";

pub(super) async fn stage(
    cfg: &Config,
    http: &reqwest::Client,
    staging: staging::StagingDir,
    referer: &str,
    animation: Animation,
) -> Result<(staging::StagingDir, PostFile)> {
    let url = animation.archive;
    #[cfg(test)]
    let url = super::fixture_media_url(cfg, url);
    // The animation client validated the asset authority. The session cookie
    // belongs to the metadata origin, not to the CDN serving the ZIP.
    let response = http
        .get(url)
        .header(reqwest::header::REFERER, referer)
        .send()
        .await
        .map_err(|_| Error::other("Pixiv Ugoira frame archive download failed"))?;
    staging::download_response_bounded(
        response,
        &staging.path().join(ARCHIVE),
        "Pixiv Ugoira frame archive",
        "application/",
        MAX_ZIP_BYTES,
    )
    .await?;

    let count = animation.frames.len();
    let duration_ms: u64 = animation
        .frames
        .iter()
        .map(|frame| u64::from(frame.delay))
        .sum();
    // Pass ownership into the worker: if the importer deadline expires while
    // extracting, the worker still removes its files when that bounded step ends.
    let staging = tokio::task::spawn_blocking(move || {
        prepare(staging.path(), &animation.frames)?;
        Ok::<_, Error>(staging)
    })
    .await??;

    let output_path = staging.path().join("animation.mp4");
    let output = tokio::process::Command::new(&cfg.ffmpeg)
        .kill_on_drop(true)
        .args([
            "-nostdin",
            "-v",
            "error",
            "-xerror",
            "-f",
            "concat",
            "-safe",
            "0",
            "-protocol_whitelist",
            "file",
            "-i",
        ])
        .arg(staging.path().join(MANIFEST))
        .args([
            "-an",
            "-vf",
            "scale=out_range=tv,pad=ceil(iw/2)*2:ceil(ih/2)*2",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-crf",
            "18",
            "-fps_mode",
            "vfr",
            "-enc_time_base",
            "1:1000",
            "-movflags",
            "+faststart",
        ])
        .arg(&output_path)
        .output()
        .await
        .map_err(|_| Error::other("Cannot start FFmpeg for Pixiv Ugoira; check [import] ffmpeg"))?;
    if !output.status.success()
        || !tokio::fs::metadata(&output_path)
            .await
            .is_ok_and(|info| info.len() > 0)
    {
        return Err(Error::other(
            "FFmpeg could not convert Pixiv Ugoira to MP4; check that it supports libx264",
        ));
    }
    Ok((staging, PostFile {
        path: output_path,
        is_video: true,
        sensitive: false,
        meta: Some(serde_json::json!({"format": "ugoira", "frames": count, "duration_ms": duration_ms}).to_string()),
    }))
}

fn prepare(dir: &Path, frames: &[Frame]) -> Result<()> {
    let invalid =
        || Error::other("Pixiv Ugoira frame archive does not match its animation metadata");
    let mut zip = zip::ZipArchive::new(BufReader::new(File::open(dir.join(ARCHIVE))?))
        .map_err(|_| invalid())?;
    if frames.is_empty() || zip.len() > MAX_ZIP_ENTRIES || zip.len() < frames.len() {
        return Err(invalid());
    }
    let mut manifest = String::from("ffconcat version 1.0\n");
    let mut total = 0;
    let mut format = None;
    let mut last = String::new();
    for (index, frame) in frames.iter().enumerate() {
        let (extension, expected) = match frame
            .file
            .rsplit_once('.')
            .map(|(_, ext)| ext.to_ascii_lowercase())
            .as_deref()
        {
            Some("png") => ("png", Png),
            Some("jpg" | "jpeg") => ("jpg", Jpeg),
            _ => return Err(invalid()),
        };
        if *format.get_or_insert(expected) != expected {
            return Err(invalid());
        }
        let mut entry = zip.by_name(&frame.file).map_err(|_| invalid())?;
        if !entry.is_file() || entry.encrypted() || entry.is_symlink() {
            return Err(invalid());
        }
        let limit = MAX_FRAME_BYTES.min(MAX_FRAME_TOTAL - total);
        if entry.size() > limit {
            return Err(invalid());
        }
        // Never expose downloaded names to the filesystem or ffconcat. Even
        // a malformed archive can only write the generated names in staging.
        let filename = format!("frame-{index:04}.{extension}");
        let path = dir.join(&filename);
        let bytes = std::io::copy(
            &mut entry.by_ref().take(limit + 1),
            &mut File::create(&path)?,
        )?;
        if bytes == 0 || bytes > limit {
            return Err(invalid());
        }
        let reader =
            image::ImageReader::new(BufReader::new(File::open(&path)?)).with_guessed_format()?;
        if reader.format() != Some(expected)
            || !reader
                .into_dimensions()
                .is_ok_and(|(w, h)| u64::from(w) * u64::from(h) <= MAX_FRAME_PIXELS)
        {
            return Err(invalid());
        }
        total += bytes;
        // Use a millisecond time base instead of image2's 25 fps default.
        let _ = write!(
            manifest,
            "file {filename}\noption framerate 1000\nduration {}.{:03}\n",
            frame.delay / 1_000,
            frame.delay % 1_000
        );
        last = filename;
    }
    // The duplicate keeps the final frame on screen for its specified delay.
    let _ = write!(manifest, "file {last}\noption framerate 1000\n");
    std::fs::write(dir.join(MANIFEST), manifest)?;
    Ok(())
}

#[cfg(test)]
mod tests;
