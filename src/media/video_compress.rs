//! Bounded ffmpeg compression of large videos to a byte budget.
//!
//! Telegram caps video uploads, so an oversized source has to become a new MP4
//! derivative rather than being sent as-is. The encoder is planned from ffprobe
//! metadata (duration, dimensions, audio), targets a duration-aware two-pass
//! bitrate, and only reports success after the resulting file is actually no
//! larger than the caller's budget. Nothing is ever truncated: a target that is
//! impossible for a video's duration fails with a clear error instead.

use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;
use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};

use crate::config::Config;
use crate::error::{Error, Result};

/// Long edge of every encoded frame. A larger output only slows libx264 down
/// without improving what Telegram shows.
pub const MAX_VIDEO_EDGE: u32 = 1920;

/// Reject absurd dimensions before libx264 has to allocate frames for them.
const MAX_INPUT_EDGE: u32 = 8192;
const MAX_DURATION_SECS: f64 = 24.0 * 60.0 * 60.0;
const MIN_DURATION_SECS: f64 = 0.01;

/// AAC bitrate used when the source has audio. The video bitrate gets the rest
/// of the budget.
const AUDIO_BPS: u64 = 96_000;
const MIN_VIDEO_BPS: u64 = 50_000;
/// Two-pass quality above this is a waste even when the byte budget is huge.
const MAX_VIDEO_BPS: u64 = 12_000_000;
/// A target outside this range is a caller bug, not a video Telegram accepts.
const MIN_TARGET_BYTES: u64 = 64 * 1024;
const MAX_TARGET_BYTES: u64 = 4 * 1024 * 1024 * 1024;
/// Leave room for the MP4 container, `moov` atom and encoder overhead.
const BUDGET_RESERVE: f64 = 0.97;
const MAX_ENCODE_ATTEMPTS: u32 = 2;
const RETRY_SCALE: f64 = 0.9;

/// Hard cap on how many bytes of each tool stream are kept in memory. The
/// subprocess is killed (not merely drained) when it writes past the cap.
const STDOUT_CAPTURE_LIMIT: usize = 256 * 1024;
const STDERR_CAPTURE_LIMIT: usize = 64 * 1024;
/// How much stderr makes it into an error message.
const STDERR_LIMIT: usize = 4 * 1024;

const PROBE_TIMEOUT_SECS: u64 = 60;
const ENCODE_PASS_TIMEOUT_SECS: u64 = 30 * 60;
const TOTAL_TIMEOUT_SECS: u64 = 60 * 60;

/// Metadata for the encoded derivative.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VideoInfo {
    /// Planned output width after scaling to [`MAX_VIDEO_EDGE`] (always even).
    pub width: u32,
    /// Planned output height after scaling to [`MAX_VIDEO_EDGE`] (always even).
    pub height: u32,
    /// Duration preserved from the source, in seconds.
    pub duration_secs: f64,
    /// Whether the output carries an AAC audio track.
    pub has_audio: bool,
}

/// Compress `input` into a Telegram-sized MP4 at `output`.
///
/// The caller owns the budget (the configured upload limit or a smaller server
/// limit). Success means the file on disk is `<= target_bytes`; on any failure
/// the output path is left untouched and no temporary files remain.
pub async fn compress(
    cfg: &Config,
    input: &Path,
    output: &Path,
    target_bytes: u64,
) -> Result<VideoInfo> {
    compress_with(cfg, input, output, target_bytes, Limits::default()).await
}

#[derive(Debug, Clone, Copy)]
struct Limits {
    probe_timeout_secs: u64,
    encode_pass_timeout_secs: u64,
    total_timeout_secs: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            probe_timeout_secs: PROBE_TIMEOUT_SECS,
            encode_pass_timeout_secs: ENCODE_PASS_TIMEOUT_SECS,
            total_timeout_secs: TOTAL_TIMEOUT_SECS,
        }
    }
}

#[derive(Debug, Clone)]
struct Probe {
    width: u32,
    height: u32,
    duration_secs: f64,
    has_audio: bool,
    rotation: i64,
    video_codec: Option<String>,
    format_name: Option<String>,
}

#[derive(Debug, Clone)]
struct Plan {
    width: u32,
    height: u32,
    duration_secs: f64,
    has_audio: bool,
    video_bps: u64,
    audio_bps: u64,
}

async fn compress_with(
    cfg: &Config,
    input: &Path,
    output: &Path,
    target_bytes: u64,
    limits: Limits,
) -> Result<VideoInfo> {
    validate_target(target_bytes)?;
    let metadata = std::fs::metadata(input)
        .map_err(|err| Error::invalid(format!("Cannot read {}: {err}", input.display())))?;
    if !metadata.is_file() {
        return Err(Error::invalid(format!(
            "{} is not a video file",
            input.display()
        )));
    }
    if metadata.len() == 0 {
        return Err(Error::invalid("The video file is empty"));
    }

    if output.file_name().is_none() {
        return Err(Error::invalid("The video output path has no file name"));
    }
    let parent = output
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty());
    if let Some(parent) = parent {
        std::fs::create_dir_all(parent)?;
    }
    if same_path(input, output) {
        return Err(Error::invalid(
            "The video input and output paths must be different",
        ));
    }
    match std::fs::symlink_metadata(output) {
        Ok(_) => {
            return Err(Error::invalid(format!(
                "Refusing to overwrite existing output {}; compression needs a fresh path",
                output.display()
            )));
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err.into()),
    }

    let deadline = Instant::now() + Duration::from_secs(limits.total_timeout_secs);
    let probe = probe_video(cfg, input, &deadline, limits).await?;
    let plan = plan(&probe, target_bytes)?;

    let suffix = unique_suffix();
    let temporary = with_sibling(output, &format!(".nujijushi-video-{suffix}.mp4"));
    let pass_dir = with_sibling(output, &format!(".nujijushi-ffmpeg-{suffix}"));
    std::fs::create_dir(&pass_dir)?;
    // This guard also runs when the compression future is cancelled, so a
    // killed job cannot leave a partial MP4 or ffmpeg two-pass logs behind.
    let _cleanup = Cleanup {
        temporary: temporary.clone(),
        pass_dir: pass_dir.clone(),
    };

    let mut video_bps = plan.video_bps;
    let mut last_size = 0;
    for attempt in 0..MAX_ENCODE_ATTEMPTS {
        let _ = std::fs::remove_file(&temporary);
        let passlog = pass_dir.join(format!("pass-{attempt}"));
        let timeout = limits
            .encode_pass_timeout_secs
            .min(remaining_secs(&deadline, limits.total_timeout_secs)?);

        run_ffmpeg(
            cfg,
            &first_pass_args(input, video_bps, &passlog),
            timeout,
            "first pass",
        )
        .await?;
        run_ffmpeg(
            cfg,
            &second_pass_args(input, &plan, video_bps, &passlog, &temporary),
            remaining_secs(&deadline, limits.total_timeout_secs)?
                .min(limits.encode_pass_timeout_secs),
            "second pass",
        )
        .await?;

        let size = std::fs::metadata(&temporary)
            .map_err(|err| {
                Error::other(format!(
                    "ffmpeg reported success but wrote no video to {}: {err}",
                    temporary.display()
                ))
            })?
            .len();
        if size == 0 {
            return Err(Error::other(
                "ffmpeg reported success but produced an empty video",
            ));
        }
        if size <= target_bytes {
            let actual = probe_video(cfg, &temporary, &deadline, limits).await?;
            verify_output(&actual, &plan)?;
            install_file(&temporary, output)?;
            return Ok(VideoInfo {
                width: plan.width,
                height: plan.height,
                duration_secs: plan.duration_secs,
                has_audio: plan.has_audio,
            });
        }

        last_size = size;
        tracing::warn!(
            output_bytes = size,
            target_bytes,
            attempt = attempt + 1,
            "ffmpeg overshot the video byte budget"
        );
        if attempt + 1 < MAX_ENCODE_ATTEMPTS {
            let scaled =
                (video_bps as f64 * target_bytes as f64 / size as f64 * RETRY_SCALE).floor() as u64;
            video_bps = scaled.min(video_bps.saturating_sub(1)).max(MIN_VIDEO_BPS);
        }
    }

    Err(Error::invalid(format!(
        "Could not fit the video into {target_bytes} bytes with H.264 (the best attempt was {last_size} bytes). Use a longer target or a shorter video."
    )))
}

async fn probe_video(
    cfg: &Config,
    input: &Path,
    deadline: &Instant,
    limits: Limits,
) -> Result<Probe> {
    let program = ffprobe_program(&cfg.ffmpeg);
    let args = probe_args(input);
    let timeout = limits
        .probe_timeout_secs
        .min(remaining_secs(deadline, limits.total_timeout_secs)?);
    let output = run_bounded(&program, &args, timeout)
        .await
        .map_err(|err| tool_not_found(&program, err))?;
    if !output.status.success() {
        return Err(process_error("ffprobe", &output));
    }
    parse_probe(&output.stdout)
}

/// The input URL is deliberately limited to local files and pipes: a playlist
/// or manifest must not make ffprobe open a network URL (which would bypass the
/// shared `[proxy]` client).
fn probe_args(input: &Path) -> Vec<String> {
    vec![
        "-v".into(),
        "error".into(),
        "-protocol_whitelist".into(),
        "file,pipe".into(),
        "-show_entries".into(),
        "format=duration,format_name:stream=codec_type,codec_name,width,height,duration:stream_side_data=rotation"
            .into(),
        "-of".into(),
        "json".into(),
        input.display().to_string(),
    ]
}

fn parse_probe(stdout: &[u8]) -> Result<Probe> {
    if stdout.len() > STDOUT_CAPTURE_LIMIT {
        return Err(Error::invalid(
            "ffprobe returned more metadata than expected for a video",
        ));
    }
    let value: Value = serde_json::from_slice(stdout)
        .map_err(|_| Error::invalid("ffprobe returned invalid video metadata"))?;
    let streams = value
        .get("streams")
        .and_then(Value::as_array)
        .ok_or_else(|| Error::invalid("ffprobe found no video streams"))?;

    let mut video = None;
    let mut has_audio = false;
    for stream in streams {
        match stream.get("codec_type").and_then(Value::as_str) {
            Some("video") if video.is_none() => video = Some(stream),
            Some("audio") => has_audio = true,
            _ => {}
        }
    }
    let video = video.ok_or_else(|| Error::invalid("ffprobe found no video streams"))?;
    let width = integer(video.get("width"))
        .ok_or_else(|| Error::invalid("ffprobe returned no video width"))?;
    let height = integer(video.get("height"))
        .ok_or_else(|| Error::invalid("ffprobe returned no video height"))?;
    if width == 0 || height == 0 {
        return Err(Error::invalid("ffprobe returned invalid video dimensions"));
    }
    // Prefer the longer of the stream and container durations: a trailing
    // audio tail must not make the compressor plan for less content than the
    // output will actually contain.
    let stream_duration = number(video.get("duration")).filter(|duration| *duration > 0.0);
    let format_duration = value
        .get("format")
        .and_then(|format| format.get("duration"))
        .and_then(|duration| number(Some(duration)))
        .filter(|duration| *duration > 0.0);
    let duration_secs = match (stream_duration, format_duration) {
        (Some(stream), Some(format)) => stream.max(format),
        (Some(duration), None) | (None, Some(duration)) => duration,
        (None, None) => {
            return Err(Error::invalid("ffprobe returned no video duration"));
        }
    };
    let rotation = video
        .get("side_data_list")
        .and_then(Value::as_array)
        .and_then(|side_data| {
            side_data.iter().find_map(|entry| {
                number(entry.get("rotation")).or_else(|| {
                    entry
                        .get("tags")
                        .and_then(|tags| tags.get("rotate"))
                        .and_then(|rotate| number(Some(rotate)))
                })
            })
        })
        .unwrap_or(0.0) as i64;
    let video_codec = video
        .get("codec_name")
        .and_then(Value::as_str)
        .map(str::to_string);
    let format_name = value
        .get("format")
        .and_then(|format| format.get("format_name"))
        .and_then(Value::as_str)
        .map(str::to_string);

    Ok(Probe {
        width,
        height,
        duration_secs,
        has_audio,
        rotation,
        video_codec,
        format_name,
    })
}

fn plan(probe: &Probe, target_bytes: u64) -> Result<Plan> {
    validate_target(target_bytes)?;
    if !probe.duration_secs.is_finite() || probe.duration_secs < MIN_DURATION_SECS {
        return Err(Error::invalid("The video has no usable duration"));
    }
    if probe.duration_secs > MAX_DURATION_SECS {
        return Err(Error::invalid(
            "The video is too long to compress (the limit is 24 hours)",
        ));
    }
    if probe.width < 2 || probe.height < 2 {
        return Err(Error::invalid("The video dimensions are too small"));
    }
    if probe.width > MAX_INPUT_EDGE || probe.height > MAX_INPUT_EDGE {
        return Err(Error::invalid(format!(
            "The video dimensions ({}x{}) exceed the {MAX_INPUT_EDGE}-pixel limit",
            probe.width, probe.height
        )));
    }

    // ffmpeg autorotates by default, so plan against what the viewer sees.
    let (width, height) = if probe.rotation.rem_euclid(180) == 90 {
        (probe.height, probe.width)
    } else {
        (probe.width, probe.height)
    };
    let (width, height) = planned_dimensions(width, height);

    let total_bps = (target_bytes as f64 * 8.0 * BUDGET_RESERVE / probe.duration_secs)
        .floor()
        .min(u64::MAX as f64) as u64;
    let audio_bps = if probe.has_audio { AUDIO_BPS } else { 0 };
    let video_bps = total_bps.saturating_sub(audio_bps);
    if video_bps < MIN_VIDEO_BPS {
        let needed = ((MIN_VIDEO_BPS + audio_bps) as f64 * probe.duration_secs
            / (8.0 * BUDGET_RESERVE))
            .ceil() as u64;
        return Err(Error::invalid(format!(
            "A {target_bytes}-byte target is too small for a {:.1}-second video; at least {needed} bytes are needed for H.264{}",
            probe.duration_secs,
            if probe.has_audio { " and AAC" } else { "" }
        )));
    }

    Ok(Plan {
        width,
        height,
        duration_secs: probe.duration_secs,
        has_audio: probe.has_audio,
        video_bps: video_bps.min(MAX_VIDEO_BPS),
        audio_bps,
    })
}

fn validate_target(target_bytes: u64) -> Result<()> {
    if !(MIN_TARGET_BYTES..=MAX_TARGET_BYTES).contains(&target_bytes) {
        return Err(Error::invalid(format!(
            "The video target size must be between {MIN_TARGET_BYTES} and {MAX_TARGET_BYTES} bytes; got {target_bytes}"
        )));
    }
    Ok(())
}

/// Reject an output that is legally distinct but resolves to the input (or the
/// same file through a symlinked directory).
fn same_path(input: &Path, output: &Path) -> bool {
    let input = std::fs::canonicalize(input).ok();
    let output = std::fs::canonicalize(output).ok().or_else(|| {
        let parent = output
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        Some(
            std::fs::canonicalize(parent)
                .ok()?
                .join(output.file_name()?),
        )
    });
    match (input, output) {
        (Some(input), Some(output)) => input == output,
        _ => false,
    }
}

/// Confirm ffmpeg really produced the MP4 derivative we planned instead of a
/// container with the right byte count and the wrong media.
fn verify_output(actual: &Probe, plan: &Plan) -> Result<()> {
    if actual.video_codec.as_deref() != Some("h264") {
        return Err(Error::other(format!(
            "ffmpeg did not produce an H.264 video (codec: {})",
            actual.video_codec.as_deref().unwrap_or("none")
        )));
    }
    let is_mp4 = actual.format_name.as_deref().is_some_and(|names| {
        names
            .split(',')
            .any(|name| name.trim().eq_ignore_ascii_case("mp4"))
    });
    if !is_mp4 {
        return Err(Error::other(format!(
            "ffmpeg did not produce an MP4 container (format: {})",
            actual.format_name.as_deref().unwrap_or("none")
        )));
    }
    if actual.has_audio != plan.has_audio {
        return Err(Error::other(if plan.has_audio {
            "ffmpeg dropped the audio track from the compressed video"
        } else {
            "ffmpeg added an unexpected audio track to the compressed video"
        }));
    }
    if (actual.width, actual.height) != (plan.width, plan.height) {
        return Err(Error::other(format!(
            "ffmpeg produced {}x{} instead of the planned {}x{}",
            actual.width, actual.height, plan.width, plan.height
        )));
    }
    let tolerance = (plan.duration_secs * 0.005).clamp(0.5, 2.0);
    if !actual.duration_secs.is_finite()
        || actual.duration_secs <= 0.0
        || (actual.duration_secs - plan.duration_secs).abs() > tolerance
    {
        return Err(Error::other(format!(
            "ffmpeg produced a {:.2}-second video; the source is {:.2} seconds",
            actual.duration_secs, plan.duration_secs
        )));
    }
    Ok(())
}

/// Scale to fit the 1920-pixel box without upscaling, then round down to even
/// dimensions because libx264 in `yuv420p` requires them.
fn planned_dimensions(width: u32, height: u32) -> (u32, u32) {
    let longest = width.max(height);
    let (width, height) = if longest > MAX_VIDEO_EDGE {
        let scale = |edge: u32| {
            ((u64::from(edge) * u64::from(MAX_VIDEO_EDGE) / u64::from(longest)) as u32).max(2)
        };
        (scale(width), scale(height))
    } else {
        (width, height)
    };
    let even = |edge: u32| (edge & !1).max(2);
    (even(width), even(height))
}

fn scale_filter() -> String {
    format!(
        "scale=w='min({MAX_VIDEO_EDGE},iw)':h='min({MAX_VIDEO_EDGE},ih)':force_original_aspect_ratio=decrease:force_divisible_by=2,setsar=1"
    )
}

fn first_pass_args(input: &Path, video_bps: u64, passlog: &Path) -> Vec<String> {
    let mut args = common_args(input, video_bps);
    args.extend([
        "-pass".into(),
        "1".into(),
        "-passlogfile".into(),
        passlog.display().to_string(),
        "-an".into(),
        "-f".into(),
        "null".into(),
        "-".into(),
    ]);
    args
}

fn second_pass_args(
    input: &Path,
    plan: &Plan,
    video_bps: u64,
    passlog: &Path,
    output: &Path,
) -> Vec<String> {
    let mut args = common_args(input, video_bps);
    args.extend([
        "-pass".into(),
        "2".into(),
        "-passlogfile".into(),
        passlog.display().to_string(),
    ]);
    if plan.has_audio {
        args.extend([
            "-map".into(),
            "0:a:0?".into(),
            "-c:a".into(),
            "aac".into(),
            "-b:a".into(),
            plan.audio_bps.to_string(),
        ]);
    } else {
        args.push("-an".into());
    }
    args.extend([
        "-movflags".into(),
        "+faststart".into(),
        "-f".into(),
        "mp4".into(),
        output.display().to_string(),
    ]);
    args
}

fn common_args(input: &Path, video_bps: u64) -> Vec<String> {
    vec![
        "-y".into(),
        "-nostdin".into(),
        "-hide_banner".into(),
        "-protocol_whitelist".into(),
        "file,pipe".into(),
        "-loglevel".into(),
        "error".into(),
        "-i".into(),
        input.display().to_string(),
        "-map".into(),
        "0:v:0".into(),
        "-c:v".into(),
        "libx264".into(),
        "-preset".into(),
        "veryfast".into(),
        "-pix_fmt".into(),
        "yuv420p".into(),
        "-vf".into(),
        scale_filter(),
        "-b:v".into(),
        video_bps.to_string(),
        "-maxrate".into(),
        video_bps.to_string(),
        "-bufsize".into(),
        video_bps.saturating_mul(2).to_string(),
    ]
}

async fn run_ffmpeg(cfg: &Config, args: &[String], timeout_secs: u64, stage: &str) -> Result<()> {
    let output = run_bounded(&cfg.ffmpeg, args, timeout_secs)
        .await
        .map_err(|err| tool_not_found(&cfg.ffmpeg, err))?;
    if output.status.success() {
        return Ok(());
    }
    Err(process_error(&format!("ffmpeg ({stage})"), &output))
}

struct BoundedOutput {
    status: ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

/// Owns the child while it is read. On cancellation (the future is dropped)
/// `Drop` starts the kill and Tokio's `kill_on_drop` reaps it; the timeout and
/// output-limit paths kill and wait explicitly.
struct Process {
    child: Child,
    finished: bool,
}

impl Drop for Process {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.child.start_kill();
        }
    }
}

enum ToolEvent {
    Timeout,
    Stdout(usize),
    Stderr(usize),
    StdoutEof,
    StderrEof,
    StdoutError(std::io::Error),
    StderrError(std::io::Error),
    Exited(ExitStatus),
    WaitError(std::io::Error),
}

/// Run an external tool with a fixed memory and wall-clock budget.
///
/// `tokio::process::Command::output` would buffer both streams without limit;
/// this reads them incrementally, keeps at most [`STDOUT_CAPTURE_LIMIT`] /
/// [`STDERR_CAPTURE_LIMIT`], and kills and reaps the child on a limit, timeout
/// or cancellation.
async fn run_bounded(program: &str, args: &[String], timeout_secs: u64) -> Result<BoundedOutput> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let child = match command.spawn() {
        Ok(child) => child,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(Error::Process {
                cmd: program.to_string(),
                code: None,
                stderr: String::new(),
            });
        }
        Err(err) => return Err(err.into()),
    };
    let mut process = Process {
        child,
        finished: false,
    };
    let Some(mut stdout) = process.child.stdout.take() else {
        return Err(Error::other(format!(
            "cannot capture {program}'s standard output"
        )));
    };
    let Some(mut stderr) = process.child.stderr.take() else {
        return Err(Error::other(format!(
            "cannot capture {program}'s standard error"
        )));
    };

    let mut stdout_bytes = Vec::with_capacity(8 * 1024);
    let mut stderr_bytes = Vec::with_capacity(4 * 1024);
    let mut stdout_open = true;
    let mut stderr_open = true;
    let mut status = None;
    let mut stdout_chunk = [0u8; 8 * 1024];
    let mut stderr_chunk = [0u8; 8 * 1024];
    let deadline = tokio::time::sleep(Duration::from_secs(timeout_secs));
    tokio::pin!(deadline);

    loop {
        if status.is_some() && !stdout_open && !stderr_open {
            break;
        }
        let event = tokio::select! {
            biased;
            _ = &mut deadline => ToolEvent::Timeout,
            read = stdout.read(&mut stdout_chunk), if stdout_open => match read {
                Ok(0) => ToolEvent::StdoutEof,
                Ok(read) => ToolEvent::Stdout(read),
                Err(err) => ToolEvent::StdoutError(err),
            },
            read = stderr.read(&mut stderr_chunk), if stderr_open => match read {
                Ok(0) => ToolEvent::StderrEof,
                Ok(read) => ToolEvent::Stderr(read),
                Err(err) => ToolEvent::StderrError(err),
            },
            waited = process.child.wait(), if status.is_none() => match waited {
                Ok(status) => ToolEvent::Exited(status),
                Err(err) => ToolEvent::WaitError(err),
            },
        };

        match event {
            ToolEvent::Timeout => {
                terminate(&mut process.child).await;
                process.finished = true;
                return Err(Error::Timeout(format!(
                    "{program} did not finish within {timeout_secs}s"
                )));
            }
            ToolEvent::Stdout(read) => {
                if stdout_bytes.len() + read > STDOUT_CAPTURE_LIMIT {
                    terminate(&mut process.child).await;
                    process.finished = true;
                    return Err(Error::other(format!(
                        "`{program}` produced more than {STDOUT_CAPTURE_LIMIT} bytes of output"
                    )));
                }
                stdout_bytes.extend_from_slice(&stdout_chunk[..read]);
            }
            ToolEvent::Stderr(read) => {
                if stderr_bytes.len() + read > STDERR_CAPTURE_LIMIT {
                    terminate(&mut process.child).await;
                    process.finished = true;
                    return Err(Error::other(format!(
                        "`{program}` produced more than {STDERR_CAPTURE_LIMIT} bytes of error output: {}",
                        bounded_stderr(&stderr_bytes)
                    )));
                }
                stderr_bytes.extend_from_slice(&stderr_chunk[..read]);
            }
            ToolEvent::StdoutEof => stdout_open = false,
            ToolEvent::StderrEof => stderr_open = false,
            ToolEvent::StdoutError(err) | ToolEvent::StderrError(err) => {
                terminate(&mut process.child).await;
                process.finished = true;
                return Err(err.into());
            }
            ToolEvent::Exited(exit) => status = Some(exit),
            ToolEvent::WaitError(err) => {
                terminate(&mut process.child).await;
                process.finished = true;
                return Err(err.into());
            }
        }
    }

    process.finished = true;
    Ok(BoundedOutput {
        status: status
            .ok_or_else(|| Error::other(format!("`{program}` exited without a process status")))?,
        stdout: stdout_bytes,
        stderr: stderr_bytes,
    })
}

async fn terminate(child: &mut Child) {
    let _ = child.start_kill();
    let _ = child.wait().await;
}

fn process_error(cmd: &str, output: &BoundedOutput) -> Error {
    Error::Process {
        cmd: cmd.to_string(),
        code: output.status.code(),
        stderr: bounded_stderr(&output.stderr),
    }
}

fn bounded_stderr(stderr: &[u8]) -> String {
    let start = stderr.len().saturating_sub(STDERR_LIMIT);
    let text = String::from_utf8_lossy(&stderr[start..]).trim().to_string();
    if text.is_empty() {
        "(no stderr)".into()
    } else {
        text
    }
}

/// A spawn failure reports a missing program as `Process { code: None }`;
/// replace generic hints with ffmpeg-specific guidance.
fn tool_not_found(program: &str, err: Error) -> Error {
    match err {
        Error::Process { code: None, .. } => Error::Other(format!(
            "`{program}` was not found; install ffmpeg (which includes ffprobe) or point import.ffmpeg at the ffmpeg binary"
        )),
        other => other,
    }
}

/// The ffprobe binary that belongs to the configured ffmpeg, without a second
/// config key. Public so `doctor` can check the same tool the compressor uses.
pub fn ffprobe_program(ffmpeg: &str) -> String {
    ffprobe_path(ffmpeg).display().to_string()
}

/// Discover ffprobe next to the configured ffmpeg binary.
fn ffprobe_path(ffmpeg: &str) -> PathBuf {
    let path = Path::new(ffmpeg);
    let name = match path.extension().and_then(|extension| extension.to_str()) {
        Some(extension) if extension.eq_ignore_ascii_case("exe") => "ffprobe.exe",
        _ => "ffprobe",
    };
    match path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        Some(parent) => parent.join(name),
        None => PathBuf::from(name),
    }
}

fn with_sibling(path: &Path, name: &str) -> PathBuf {
    match path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        Some(parent) => parent.join(name),
        None => PathBuf::from(name),
    }
}

/// Move the verified temporary into place without ever clobbering an existing
/// file. `rename` is not used because it silently overwrites on Unix.
fn install_file(from: &Path, to: &Path) -> Result<()> {
    if std::fs::symlink_metadata(to).is_ok() {
        return Err(Error::invalid(format!(
            "Refusing to overwrite existing output {}; compression needs a fresh path",
            to.display()
        )));
    }
    match std::fs::hard_link(from, to) {
        Ok(()) => {
            let _ = std::fs::remove_file(from);
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            Err(Error::invalid(format!(
                "Refusing to overwrite existing output {}; compression needs a fresh path",
                to.display()
            )))
        }
        // Filesystems without hard links (some FAT/exFAT mounts) still get a
        // non-clobbering create-new copy rather than a rename-over.
        Err(_) => {
            let mut source = std::fs::File::open(from)?;
            let mut target = match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(to)
            {
                Ok(target) => target,
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    return Err(Error::invalid(format!(
                        "Refusing to overwrite existing output {}; compression needs a fresh path",
                        to.display()
                    )));
                }
                Err(err) => return Err(err.into()),
            };
            let copied = std::io::copy(&mut source, &mut target).and_then(|_| target.sync_all());
            if let Err(err) = copied {
                let _ = std::fs::remove_file(to);
                return Err(err.into());
            }
            let _ = std::fs::remove_file(from);
            Ok(())
        }
    }
}

fn remaining_secs(deadline: &Instant, total_timeout_secs: u64) -> Result<u64> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    let secs = remaining.as_secs();
    if secs == 0 {
        return Err(Error::Timeout(format!(
            "video compression did not finish within {total_timeout_secs}s"
        )));
    }
    Ok(secs)
}

fn unique_suffix() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!(
        "{}-{nanos}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

fn integer(value: Option<&Value>) -> Option<u32> {
    value
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
}

fn number(value: Option<&Value>) -> Option<f64> {
    let value = value?;
    value
        .as_f64()
        .or_else(|| value.as_str().and_then(|text| text.parse().ok()))
}

struct Cleanup {
    temporary: PathBuf,
    pass_dir: PathBuf,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.temporary);
        let _ = std::fs::remove_dir_all(&self.pass_dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn probe(width: u32, height: u32, duration_secs: f64, has_audio: bool) -> Probe {
        Probe {
            width,
            height,
            duration_secs,
            has_audio,
            rotation: 0,
            video_codec: Some("h264".into()),
            format_name: Some("mov,mp4,m4a,3gp,3g2,mj2".into()),
        }
    }

    #[test]
    fn plans_a_duration_aware_two_pass_budget() {
        let plan = plan(&probe(1920, 1080, 60.0, true), 50_000_000).unwrap();
        // 50 MB * 8 * 0.97 / 60 s minus the 96 kbit/s audio track.
        assert_eq!(plan.video_bps, 6_370_666);
        assert_eq!(plan.audio_bps, AUDIO_BPS);
        assert_eq!((plan.width, plan.height), (1920, 1080));

        let input = Path::new("/archive/in.mp4");
        let output = Path::new("/archive/out.mp4");
        let passlog = Path::new("/tmp/pass");
        let first = first_pass_args(input, plan.video_bps, passlog);
        assert!(first.windows(2).any(|pair| pair == ["-pass", "1"]));
        assert!(first.windows(2).any(|pair| pair == ["-an", "-f"]));
        assert!(first.iter().all(|arg| arg != "-movflags"));
        assert!(first.windows(2).any(|pair| pair == ["-pix_fmt", "yuv420p"]));
        assert!(first.iter().all(|arg| arg != "-fs"));
        assert!(
            first
                .windows(2)
                .any(|pair| pair == ["-protocol_whitelist", "file,pipe"])
        );
        assert!(first.iter().any(|arg| arg == "-nostdin"));
        assert!(
            first
                .iter()
                .any(|arg| arg.contains("force_original_aspect_ratio=decrease"))
        );

        let second = second_pass_args(input, &plan, plan.video_bps, passlog, output);
        assert!(second.windows(2).any(|pair| pair == ["-pass", "2"]));
        assert!(second.windows(2).any(|pair| pair == ["-c:a", "aac"]));
        assert!(
            second
                .windows(2)
                .any(|pair| pair == ["-movflags", "+faststart"])
        );
        assert!(
            second
                .windows(2)
                .any(|pair| pair == ["-protocol_whitelist", "file,pipe"])
        );
        assert!(second.iter().any(|arg| arg == "-nostdin"));
        assert_eq!(second.last().unwrap(), &output.display().to_string());

        let probe = probe_args(input);
        assert!(
            probe
                .windows(2)
                .any(|pair| pair == ["-protocol_whitelist", "file,pipe"])
        );
        // ffprobe 9 rejects `-nostdin`; only ffmpeg gets it.
        assert!(probe.iter().all(|arg| arg != "-nostdin"));
        assert_eq!(probe.last().unwrap(), &input.display().to_string());
    }

    #[test]
    fn missing_audio_disables_the_audio_track() {
        let plan = plan(&probe(1280, 720, 10.0, false), 10_000_000).unwrap();
        assert_eq!(plan.audio_bps, 0);
        let args = second_pass_args(
            Path::new("in.mp4"),
            &plan,
            plan.video_bps,
            Path::new("pass"),
            Path::new("out.mp4"),
        );
        assert!(!args.iter().any(|arg| arg == "-c:a"));
        assert!(!args.iter().any(|arg| arg == "aac"));
        assert!(args.iter().any(|arg| arg == "-an"));
        assert!(!args.windows(2).any(|pair| pair == ["-map", "0:a:0?"]));
    }

    #[test]
    fn keeps_aspect_ratio_and_never_upscales() {
        assert_eq!(planned_dimensions(640, 480), (640, 480));
        assert_eq!(planned_dimensions(3840, 2160), (1920, 1080));
        assert_eq!(planned_dimensions(1080, 2160), (960, 1920));
        assert_eq!(planned_dimensions(5000, 1000), (1920, 384));
        assert_eq!(planned_dimensions(1919, 1079), (1918, 1078));
        assert_eq!(planned_dimensions(2, 2), (2, 2));
    }

    #[test]
    fn rotation_swaps_the_planned_dimensions() {
        let mut sideways = probe(1920, 1080, 10.0, false);
        sideways.rotation = 90;
        let plan = plan(&sideways, 10_000_000).unwrap();
        assert_eq!((plan.width, plan.height), (1080, 1920));
    }

    #[test]
    fn invalid_probe_metadata_is_rejected() {
        assert!(parse_probe(b"not json").is_err());
        assert!(parse_probe(br#"{"streams":[]}"#).is_err());
        assert!(
            parse_probe(
                br#"{"streams":[{"codec_type":"video","width":0,"height":1080,"duration":"1"}]}"#
            )
            .is_err()
        );
        assert!(
            parse_probe(br#"{"streams":[{"codec_type":"video","width":320,"height":240}]}"#)
                .is_err()
        );
        let oversized = vec![b' '; STDOUT_CAPTURE_LIMIT + 1];
        assert!(parse_probe(&oversized).is_err());
    }

    #[test]
    fn parses_ffprobe_json_with_a_format_duration_and_rotation() {
        let parsed = parse_probe(
            br#"{
                "streams": [
                    {"codec_type":"video","codec_name":"h264","width":1080,"height":1920,"duration":"2.5",
                     "side_data_list":[{"rotation":-90}]},
                    {"codec_type":"audio","codec_name":"aac","duration":"2.5"}
                ],
                "format": {"duration":"2.5","format_name":"mov,mp4,m4a,3gp,3g2,mj2"}
            }"#,
        )
        .unwrap();
        assert_eq!((parsed.width, parsed.height), (1080, 1920));
        assert_eq!(parsed.duration_secs, 2.5);
        assert!(parsed.has_audio);
        assert_eq!(parsed.rotation, -90);
        assert_eq!(parsed.video_codec.as_deref(), Some("h264"));
        assert!(
            parsed
                .format_name
                .as_deref()
                .is_some_and(|name| name.contains("mp4"))
        );
    }

    #[test]
    fn tiny_targets_are_rejected_before_ffmpeg_runs() {
        let err = plan(&probe(1280, 720, 3600.0, true), 100_000).unwrap_err();
        assert!(err.to_string().contains("too small"), "got: {err}");
        let err = plan(&probe(1280, 720, 10.0, true), 1_000).unwrap_err();
        assert!(err.to_string().contains("between"), "got: {err}");
        assert!(validate_target(MIN_TARGET_BYTES).is_ok());
        assert!(validate_target(MAX_TARGET_BYTES).is_ok());
        assert!(validate_target(MIN_TARGET_BYTES - 1).is_err());
        assert!(validate_target(MAX_TARGET_BYTES + 1).is_err());
        assert!(plan(&probe(1280, 720, MAX_DURATION_SECS + 1.0, false), 1_000_000).is_err());
        assert!(plan(&probe(1280, 720, 0.0, false), 1_000_000).is_err());
        assert!(plan(&probe(9000, 720, 1.0, false), 1_000_000).is_err());
        assert!(plan(&probe(1, 1, 1.0, false), 1_000_000).is_err());
    }

    #[test]
    fn verifies_the_encoded_streams_and_duration() {
        let plan = plan(&probe(1280, 720, 10.0, true), 10_000_000).unwrap();
        let actual = probe(1280, 720, 10.0, true);
        verify_output(&actual, &plan).unwrap();

        let mut wrong_codec = actual.clone();
        wrong_codec.video_codec = Some("hevc".into());
        assert!(
            verify_output(&wrong_codec, &plan)
                .unwrap_err()
                .to_string()
                .contains("H.264")
        );

        let mut wrong_container = actual.clone();
        wrong_container.format_name = Some("matroska".into());
        assert!(
            verify_output(&wrong_container, &plan)
                .unwrap_err()
                .to_string()
                .contains("MP4")
        );

        let mut lost_audio = actual.clone();
        lost_audio.has_audio = false;
        assert!(
            verify_output(&lost_audio, &plan)
                .unwrap_err()
                .to_string()
                .contains("audio")
        );

        let mut wrong_size = actual.clone();
        wrong_size.width = 1920;
        assert!(
            verify_output(&wrong_size, &plan)
                .unwrap_err()
                .to_string()
                .contains("1920x720")
        );

        let mut cut_short = actual;
        cut_short.duration_secs = 5.0;
        assert!(
            verify_output(&cut_short, &plan)
                .unwrap_err()
                .to_string()
                .contains("5.00-second")
        );
    }

    #[test]
    fn ffprobe_is_discovered_next_to_ffmpeg() {
        assert_eq!(ffprobe_program("ffmpeg"), "ffprobe");
        assert_eq!(
            ffprobe_program("/opt/ffmpeg/bin/ffmpeg"),
            "/opt/ffmpeg/bin/ffprobe"
        );
        assert_eq!(ffprobe_path("ffmpeg"), PathBuf::from("ffprobe"));
        assert_eq!(
            ffprobe_path("/opt/ffmpeg/bin/ffmpeg"),
            PathBuf::from("/opt/ffmpeg/bin/ffprobe")
        );
        assert_eq!(
            ffprobe_path("/opt/ffmpeg/bin/ffmpeg.exe"),
            PathBuf::from("/opt/ffmpeg/bin/ffprobe.exe")
        );
        assert_eq!(
            ffprobe_path("./tools/ffmpeg"),
            PathBuf::from("./tools/ffprobe")
        );
    }

    #[test]
    fn output_names_stay_hidden_next_to_the_destination() {
        assert_eq!(
            with_sibling(Path::new("/a/b/out.mp4"), "tmp"),
            PathBuf::from("/a/b/tmp")
        );
        assert_eq!(
            with_sibling(Path::new("out.mp4"), "tmp"),
            PathBuf::from("tmp")
        );
    }

    #[cfg(unix)]
    mod fake_tools {
        use std::os::unix::fs::PermissionsExt;

        use tempfile::tempdir;

        use super::*;
        use crate::source::gallerydl::run_with_timeout;

        fn limits() -> Limits {
            Limits {
                probe_timeout_secs: 5,
                encode_pass_timeout_secs: 5,
                total_timeout_secs: 30,
            }
        }

        fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
            let path = dir.join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            path
        }

        fn probe_json(width: u32, height: u32, duration: &str, audio: bool) -> String {
            let audio = if audio {
                format!(r#",{{"codec_type":"audio","codec_name":"aac","duration":"{duration}"}}"#)
            } else {
                String::new()
            };
            format!(
                r#"{{"streams":[{{"codec_type":"video","codec_name":"h264","width":{width},"height":{height},"duration":"{duration}"}}{audio}],"format":{{"duration":"{duration}","format_name":"mov,mp4,m4a,3gp,3g2,mj2"}}}}"#
            )
        }

        fn probe_body(input_json: &str, output_json: &str) -> String {
            format!(
                r#"last=""
for arg in "$@"; do last="$arg"; done
case "$last" in
  *.nujijushi-video-*)
    cat <<'EOF'
{output_json}
EOF
    ;;
  *)
    cat <<'EOF'
{input_json}
EOF
    ;;
esac"#
            )
        }

        fn ffmpeg_body(second_pass: &str) -> String {
            format!(
                r#"pass=""
prev=""
for arg in "$@"; do
  if [ "$prev" = "-pass" ]; then pass="$arg"; fi
  prev="$arg"
done
if [ "$pass" = "1" ]; then
  exit 0
fi
out=""
for arg in "$@"; do out="$arg"; done
{second_pass}"#
            )
        }

        fn fake_config(
            dir: &Path,
            input_json: &str,
            output_json: &str,
            second_pass: &str,
        ) -> Config {
            write_script(dir, "ffprobe", &probe_body(input_json, output_json));
            let ffmpeg = write_script(dir, "ffmpeg", &ffmpeg_body(second_pass));
            let mut cfg = Config::load_from_home(dir.join("home")).unwrap();
            cfg.ffmpeg = ffmpeg.display().to_string();
            cfg
        }

        fn dummy_input(dir: &Path) -> PathBuf {
            let input = dir.join("input.mp4");
            std::fs::write(&input, b"not actually a video; ffprobe is faked").unwrap();
            input
        }

        fn leftover_temporary_files(dir: &Path) -> Vec<String> {
            std::fs::read_dir(dir)
                .unwrap()
                .filter_map(|entry| entry.ok())
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .filter(|name| name.starts_with(".nujijushi-"))
                .collect()
        }

        fn process_is_alive(pid: u32) -> bool {
            std::process::Command::new("ps")
                .args(["-p", &pid.to_string(), "-o", "stat="])
                .output()
                .is_ok_and(|output| {
                    output.status.success()
                        && !String::from_utf8_lossy(&output.stdout).trim().is_empty()
                })
        }

        async fn wait_until_reaped(pid: u32) {
            for _ in 0..100 {
                if !process_is_alive(pid) {
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            panic!("child process {pid} was not killed and reaped");
        }

        #[tokio::test]
        async fn compresses_to_target_and_returns_output_metadata() {
            let dir = tempdir().unwrap();
            let cfg = fake_config(
                dir.path(),
                &probe_json(1280, 720, "10.000000", true),
                &probe_json(1280, 720, "10.000000", true),
                r#"head -c 500000 /dev/zero > "$out""#,
            );
            let input = dummy_input(dir.path());
            let output = dir.path().join("compressed.mp4");

            let info = compress_with(&cfg, &input, &output, 2_000_000, limits())
                .await
                .unwrap();
            assert_eq!(info.width, 1280);
            assert_eq!(info.height, 720);
            assert_eq!(info.duration_secs, 10.0);
            assert!(info.has_audio);
            assert_eq!(std::fs::metadata(&output).unwrap().len(), 500_000);
            assert!(leftover_temporary_files(dir.path()).is_empty());
        }

        #[tokio::test]
        async fn a_failed_ffmpeg_exit_reports_stderr_and_cleans_up() {
            let dir = tempdir().unwrap();
            let cfg = fake_config(
                dir.path(),
                &probe_json(1280, 720, "10.000000", false),
                &probe_json(1280, 720, "10.000000", false),
                "head -c 100 /dev/zero > \"$out\"\necho boom >&2\nexit 3",
            );
            let input = dummy_input(dir.path());
            let output = dir.path().join("compressed.mp4");

            let err = compress_with(&cfg, &input, &output, 2_000_000, limits())
                .await
                .unwrap_err();
            match &err {
                Error::Process { code, stderr, .. } => {
                    assert_eq!(*code, Some(3));
                    assert!(stderr.contains("boom"), "got: {stderr}");
                }
                other => panic!("expected a process error, got {other:?}"),
            }
            assert!(!output.exists());
            assert!(leftover_temporary_files(dir.path()).is_empty());
        }

        #[tokio::test]
        async fn oversized_output_retries_once_then_fails_clearly() {
            let dir = tempdir().unwrap();
            let cfg = fake_config(
                dir.path(),
                &probe_json(1280, 720, "10.000000", false),
                &probe_json(1280, 720, "10.000000", false),
                "head -c 3000000 /dev/zero > \"$out\"\necho pass2 >> \"$(dirname \"$0\")/calls.log\"",
            );
            let input = dummy_input(dir.path());
            let output = dir.path().join("compressed.mp4");

            let err = compress_with(&cfg, &input, &output, 2_000_000, limits())
                .await
                .unwrap_err();
            assert!(err.to_string().contains("Could not fit"), "got: {err}");
            assert!(!output.exists());
            assert!(leftover_temporary_files(dir.path()).is_empty());
            let calls = std::fs::read_to_string(dir.path().join("calls.log")).unwrap();
            assert_eq!(calls.lines().count(), MAX_ENCODE_ATTEMPTS as usize);
        }

        #[tokio::test]
        async fn cancellation_removes_the_partial_output_and_pass_logs() {
            let dir = tempdir().unwrap();
            let cfg = fake_config(
                dir.path(),
                &probe_json(1280, 720, "10.000000", false),
                &probe_json(1280, 720, "10.000000", false),
                "head -c 100 /dev/zero > \"$out\"\necho $$ > \"$(dirname \"$0\")/pid\"\n: > \"$(dirname \"$0\")/started\"\nexec sleep 30",
            );
            let input = dummy_input(dir.path());
            let output = dir.path().join("compressed.mp4");

            let result = tokio::time::timeout(
                std::time::Duration::from_secs(3),
                compress_with(&cfg, &input, &output, 2_000_000, limits()),
            )
            .await;
            assert!(result.is_err(), "compression should still be running");
            assert!(dir.path().join("started").exists());
            assert!(!output.exists());
            assert!(leftover_temporary_files(dir.path()).is_empty());
            let pid = std::fs::read_to_string(dir.path().join("pid"))
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            wait_until_reaped(pid).await;
        }

        #[tokio::test]
        async fn an_existing_output_is_never_overwritten() {
            let dir = tempdir().unwrap();
            let cfg = fake_config(
                dir.path(),
                &probe_json(1280, 720, "10.000000", false),
                &probe_json(1280, 720, "10.000000", false),
                "exit 0",
            );
            let input = dummy_input(dir.path());
            let output = dir.path().join("compressed.mp4");
            std::fs::write(&output, b"keep me").unwrap();

            let err = compress_with(&cfg, &input, &output, 2_000_000, limits())
                .await
                .unwrap_err();
            assert!(err.to_string().contains("Refusing to overwrite"));
            assert_eq!(std::fs::read(&output).unwrap(), b"keep me");
        }

        #[tokio::test]
        async fn input_and_output_must_differ() {
            let dir = tempdir().unwrap();
            let cfg = fake_config(
                dir.path(),
                &probe_json(1280, 720, "10.000000", false),
                &probe_json(1280, 720, "10.000000", false),
                "exit 0",
            );
            let input = dummy_input(dir.path());
            let err = compress_with(&cfg, &input, &input, 2_000_000, limits())
                .await
                .unwrap_err();
            assert!(err.to_string().contains("must be different"));
        }

        #[tokio::test]
        async fn a_probe_timeout_is_bounded() {
            let dir = tempdir().unwrap();
            write_script(
                dir.path(),
                "ffprobe",
                "echo $$ > \"$(dirname \"$0\")/pid\"\nexec sleep 10",
            );
            let ffmpeg = write_script(dir.path(), "ffmpeg", "exit 0");
            let mut cfg = Config::load_from_home(dir.path().join("home")).unwrap();
            cfg.ffmpeg = ffmpeg.display().to_string();
            let input = dummy_input(dir.path());
            let output = dir.path().join("compressed.mp4");
            let started = Instant::now();

            let err = compress_with(
                &cfg,
                &input,
                &output,
                2_000_000,
                Limits {
                    probe_timeout_secs: 1,
                    encode_pass_timeout_secs: 5,
                    total_timeout_secs: 10,
                },
            )
            .await
            .unwrap_err();
            assert!(matches!(err, Error::Timeout(_)), "got: {err}");
            assert!(started.elapsed() < std::time::Duration::from_secs(5));
            let pid = std::fs::read_to_string(dir.path().join("pid"))
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            wait_until_reaped(pid).await;
        }

        #[tokio::test]
        async fn oversized_probe_stdout_is_bounded_and_reported() {
            let dir = tempdir().unwrap();
            write_script(dir.path(), "ffprobe", "yes x | head -c 300000");
            let ffmpeg = write_script(dir.path(), "ffmpeg", "exit 0");
            let mut cfg = Config::load_from_home(dir.path().join("home")).unwrap();
            cfg.ffmpeg = ffmpeg.display().to_string();
            let input = dummy_input(dir.path());
            let output = dir.path().join("compressed.mp4");

            let err = compress_with(&cfg, &input, &output, 2_000_000, limits())
                .await
                .unwrap_err();
            assert!(err.to_string().contains("more than"), "got: {err}");
            assert!(!output.exists());
        }

        #[tokio::test]
        async fn oversized_probe_stderr_is_bounded_and_reported() {
            let dir = tempdir().unwrap();
            write_script(dir.path(), "ffprobe", "yes e | head -c 70000 >&2");
            let ffmpeg = write_script(dir.path(), "ffmpeg", "exit 0");
            let mut cfg = Config::load_from_home(dir.path().join("home")).unwrap();
            cfg.ffmpeg = ffmpeg.display().to_string();
            let input = dummy_input(dir.path());
            let output = dir.path().join("compressed.mp4");

            let err = compress_with(&cfg, &input, &output, 2_000_000, limits())
                .await
                .unwrap_err();
            assert!(err.to_string().contains("error output"), "got: {err}");
            assert!(!output.exists());
        }

        #[tokio::test]
        async fn a_missing_ffprobe_is_reported_clearly() {
            let dir = tempdir().unwrap();
            let ffmpeg = write_script(dir.path(), "ffmpeg", "exit 0");
            let mut cfg = Config::load_from_home(dir.path().join("home")).unwrap();
            cfg.ffmpeg = ffmpeg.display().to_string();
            let input = dummy_input(dir.path());
            let output = dir.path().join("compressed.mp4");

            let err = compress_with(&cfg, &input, &output, 2_000_000, limits())
                .await
                .unwrap_err();
            assert!(err.to_string().contains("ffprobe"), "got: {err}");
            assert!(err.to_string().contains("not found"), "got: {err}");
        }

        #[tokio::test]
        async fn a_failed_probe_exit_reports_stderr() {
            let dir = tempdir().unwrap();
            write_script(dir.path(), "ffprobe", "echo bad metadata >&2\nexit 2");
            let ffmpeg = write_script(dir.path(), "ffmpeg", "exit 0");
            let mut cfg = Config::load_from_home(dir.path().join("home")).unwrap();
            cfg.ffmpeg = ffmpeg.display().to_string();
            let input = dummy_input(dir.path());
            let output = dir.path().join("compressed.mp4");

            let err = compress_with(&cfg, &input, &output, 2_000_000, limits())
                .await
                .unwrap_err();
            match err {
                Error::Process { code, stderr, .. } => {
                    assert_eq!(code, Some(2));
                    assert!(stderr.contains("bad metadata"));
                }
                other => panic!("expected a process error, got {other:?}"),
            }
        }

        #[tokio::test]
        async fn real_ffmpeg_smoke_test_when_installed() {
            let available = |program: &'static str| async move {
                matches!(
                    run_with_timeout(program, &["-version".into()], 5).await,
                    Ok(output) if output.status.success()
                )
            };
            if !available("ffmpeg").await || !available("ffprobe").await {
                return;
            }
            let encoders =
                run_with_timeout("ffmpeg", &["-hide_banner".into(), "-encoders".into()], 5)
                    .await
                    .unwrap();
            if !String::from_utf8_lossy(&encoders.stdout).contains("libx264") {
                return;
            }

            let dir = tempdir().unwrap();
            let fixture = dir.path().join("fixture.mp4");
            let generated = run_with_timeout(
                "ffmpeg",
                &[
                    "-y".into(),
                    "-loglevel".into(),
                    "error".into(),
                    "-f".into(),
                    "lavfi".into(),
                    "-i".into(),
                    "testsrc=size=320x240:rate=30".into(),
                    "-f".into(),
                    "lavfi".into(),
                    "-i".into(),
                    "sine=frequency=440:sample_rate=44100".into(),
                    "-t".into(),
                    "1".into(),
                    "-c:v".into(),
                    "libx264".into(),
                    "-pix_fmt".into(),
                    "yuv420p".into(),
                    "-c:a".into(),
                    "aac".into(),
                    fixture.display().to_string(),
                ],
                60,
            )
            .await
            .unwrap();
            if !generated.status.success() {
                return;
            }

            let mut cfg = Config::load_from_home(dir.path().join("home")).unwrap();
            cfg.ffmpeg = "ffmpeg".into();
            let output = dir.path().join("out.mp4");
            let target = 600_000;
            let info = compress(&cfg, &fixture, &output, target).await.unwrap();
            assert_eq!((info.width, info.height), (320, 240));
            assert!((info.duration_secs - 1.0).abs() < 0.5);
            assert!(info.has_audio);
            let size = std::fs::metadata(&output).unwrap().len();
            assert!(size > 0 && size <= target, "output was {size} bytes");
            assert!(leftover_temporary_files(dir.path()).is_empty());
        }
    }
}
