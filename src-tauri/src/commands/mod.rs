use crate::deps;
use crate::logger;
use crate::media_tools;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::Command;

pub mod queue;

#[derive(Debug, Clone, Serialize)]
pub struct QueueDownloadProgress {
    pub item_id: String,
    pub progress: f32,
    pub audio_progress: f32,
    pub video_progress: f32,
    pub message: String,
    pub status: Option<String>,
    pub current_command: Option<String>,
    pub log_line: Option<String>,
    pub details_log: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChromeProfile {
    pub name: String,
    pub path: String,
    pub emails: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamUrls {
    pub audio: Option<String>,
    pub video: Option<String>,
    pub cookies: Option<String>,
    pub audio_label: Option<String>,
    pub video_label: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DownloadProgress {
    pub stage: String,
    pub progress: f32,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    pub download_dir: String,
    pub max_concurrent: usize,
    pub rate_limit: String,
    pub auto_start: bool,
    pub default_profile: Option<String>,
    #[serde(default = "default_transfer_workers", alias = "download_connections")]
    pub transfer_workers: usize,
}

fn default_transfer_workers() -> usize {
    4
}

fn settings_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("mediabridge")
        .join("settings.json")
}

fn default_download_dir() -> String {
    dirs::download_dir()
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("mediabridge")
        .to_string_lossy()
        .to_string()
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            download_dir: default_download_dir(),
            max_concurrent: 2,
            rate_limit: "10M".to_string(),
            auto_start: true,
            default_profile: None,
            transfer_workers: default_transfer_workers(),
        }
    }
}

pub fn get_settings() -> Result<AppSettings, String> {
    let path = settings_path();
    if !path.exists() {
        return Ok(AppSettings::default());
    }

    let content = std::fs::read_to_string(&path).map_err(|e| logger::error("settings", e.to_string()))?;
    let mut settings: AppSettings =
        serde_json::from_str(&content).map_err(|e| logger::error("settings", e.to_string()))?;
    settings.transfer_workers = settings.transfer_workers.clamp(1, 16);

    if settings.download_dir.is_empty() {
        settings.download_dir = default_download_dir();
    }

    Ok(settings)
}

pub fn save_settings(mut settings: AppSettings) -> Result<AppSettings, String> {
    settings.transfer_workers = settings.transfer_workers.clamp(1, 16);
    settings.max_concurrent = settings.max_concurrent.clamp(1, 5);

    if settings.download_dir.is_empty() {
        settings.download_dir = default_download_dir();
    }

    let path = settings_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }

    let json = serde_json::to_string_pretty(&settings).map_err(|e| logger::error("settings", e.to_string()))?;
    std::fs::write(path, json).map_err(|e| logger::error("settings", format!("Failed to save settings: {e}")))?;

    Ok(settings)
}

pub async fn detect_profiles() -> Result<Vec<ChromeProfile>, String> {
    let chrome_dir = deps::chrome_user_data_dir()
        .ok_or_else(|| logger::error("detect_profiles", "Home directory not found"))?;

    if !chrome_dir.exists() {
        return Err(logger::error(
            "detect_profiles",
            format!(
                "Google Chrome profile directory not found at {}",
                chrome_dir.display()
            ),
        ));
    }

    let mut profiles = Vec::new();

    for entry in std::fs::read_dir(&chrome_dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        
        if !path.is_dir() {
            continue;
        }

        let prefs_path = path.join("Preferences");
        if !prefs_path.exists() {
            continue;
        }

        let prefs_str = std::fs::read_to_string(&prefs_path).unwrap_or_default();
        let prefs: serde_json::Value = serde_json::from_str(&prefs_str).unwrap_or_default();

        let mut emails = Vec::new();

        if let Some(accounts) = prefs.get("account_info").and_then(|v| v.as_array()) {
            for account in accounts {
                if let Some(email) = account.get("email").and_then(|v| v.as_str()) {
                    emails.push(email.to_string());
                }
            }
        }

        if let Some(email) = prefs
            .pointer("/google/services/gaia_cookie/email")
            .and_then(|v| v.as_str())
        {
            if !emails.contains(&email.to_string()) {
                emails.push(email.to_string());
            }
        }

        if !emails.is_empty() {
            profiles.push(ChromeProfile {
                name: path.file_name().unwrap().to_string_lossy().to_string(),
                path: path.to_string_lossy().to_string(),
                emails,
            });
        }
    }

    Ok(profiles)
}

fn resolve_python() -> PathBuf {
    deps::resolve_python()
}

fn probe_script_path(app: &AppHandle) -> PathBuf {
    deps::media_probe_script_path_for_app(app)
}

pub async fn media_probe(
    drive_url: String,
    profile_path: String,
    app: tauri::AppHandle,
) -> Result<StreamUrls, String> {
    let window = app.get_webview_window("main").unwrap();

    let emit_progress = |stage: &str, progress: f32, message: &str| {
        let _ = window.emit("capture-progress", DownloadProgress {
            stage: stage.to_string(),
            progress,
            message: message.to_string(),
        });
    };

    let python = resolve_python();
    let script = probe_script_path(&app);

    if !script.exists() {
        return Err(logger::error(
            "media_probe",
            format!("Media probe script not found at {}", script.display()),
        ));
    }

    emit_progress("launching", 5.0, "Launching Chrome...");

    let mut child = Command::new(&python)
        .arg(&script)
        .arg(&profile_path)
        .arg(&drive_url)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            let message = format!(
                "Failed to start media probe: {e}. Try Setup from the app menu or run dependency setup first."
            );
            logger::error("media_probe", &message);
            message
        })?;

    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let stdout_reader = BufReader::new(stdout);
    let mut stderr_reader = BufReader::new(stderr);
    let mut stdout_lines = stdout_reader.lines();

    let stderr_task = tokio::spawn(async move {
        let mut output = String::new();
        let _ = stderr_reader.read_to_string(&mut output).await;
        output
    });

    let mut audio = None;
    let mut video = None;
    let mut cookies = None;
    let mut audio_label = None;
    let mut video_label = None;
    let mut script_error = None;

    while let Some(line) = stdout_lines.next_line().await.map_err(|e| e.to_string())? {
        let line = line.trim();

        if line.starts_with("AUDIO:") {
            audio = Some(line[6..].to_string());
            emit_progress("analyzing", 40.0, "Audio track ready");
        } else if line.starts_with("VIDEO:") {
            video = Some(line[6..].to_string());
            emit_progress("analyzing", 70.0, "Video track ready");
        } else if line.starts_with("AUDIO_META:") {
            audio_label = Some(line[11..].to_string());
        } else if line.starts_with("VIDEO_META:") {
            video_label = Some(line[11..].to_string());
            if let Some(label) = &video_label {
                emit_progress("analyzing", 75.0, &format!("Best video so far: {label}"));
            }
        } else if line.starts_with("QUALITY:") {
            emit_progress("analyzing", 72.0, &format!("Raised player quality: {}", &line[8..]));
        } else if line == "SESSION:SEEDED" {
            emit_progress("launching", 8.0, "Copied Chrome profile for first-time setup...");
        } else if line == "SESSION:REUSED" {
            emit_progress("launching", 8.0, "Using saved Chrome session...");
        } else if line == "BROWSER:launching" {
            emit_progress("launching", 12.0, "Opening Chrome...");
        } else if line == "BROWSER:ready" {
            emit_progress("launching", 18.0, "Chrome is ready");
        } else if line.starts_with("ERROR:") {
            script_error = Some(line[6..].to_string());
            break;
        } else if line.starts_with("WAITING:") {
            let sec: f32 = line[8..].parse().unwrap_or(0.0);
            emit_progress("waiting", 10.0 + (sec / 90.0) * 80.0, &format!("Waiting... {}s", sec as i32));
        } else if line.starts_with("STREAMS_READY:") {
            if line.ends_with(":done") {
                emit_progress("analyzing", 92.0, "Media analysis complete");
            } else if let Some(grace) = line.strip_prefix("STREAMS_READY:") {
                emit_progress(
                    "analyzing",
                    85.0,
                    &format!("Tracks found, checking for higher quality ({grace}s)..."),
                );
            }
        } else if line.starts_with("{") {
            let result: serde_json::Value = serde_json::from_str(line).unwrap_or_default();
            if audio.is_none() {
                audio = result["audio"].as_str().map(|s| s.to_string());
            }
            if video.is_none() {
                video = result["video"].as_str().map(|s| s.to_string());
            }
            if cookies.is_none() {
                cookies = result["cookies"].as_str().map(|s| s.to_string());
            }
            if audio_label.is_none() {
                audio_label = result["audio_label"].as_str().map(|s| s.to_string());
            }
            if video_label.is_none() {
                video_label = result["video_label"].as_str().map(|s| s.to_string());
            }
            break;
        }
    }

    drop(stdout_lines);

    let status = child.wait().await.map_err(|e| e.to_string())?;
    let stderr_output = stderr_task.await.unwrap_or_default();

    if let Some(error) = script_error {
        return Err(logger::error("media_probe", &error));
    }

    if !status.success() {
        let details = stderr_output.trim();
        if details.contains("No module named 'playwright'") {
            return Err(logger::error(
                "media_probe",
                "Playwright is not installed. Open the app and wait for dependency setup to finish, or click Retry Setup.",
            ));
        }

        let message = if details.is_empty() {
            format!("Media probe failed with exit code {:?}", status.code())
        } else {
            details.to_string()
        };
        return Err(logger::error_details("media_probe", &message, details));
    }

    if audio.is_none() || video.is_none() {
        let hint = if stderr_output.trim().is_empty() {
            "Make sure you are signed into Google in the opened Chrome window and the video can play."
                .to_string()
        } else {
            stderr_output.trim().to_string()
        };
        return Err(logger::error_details(
            "media_probe",
            format!("Failed to resolve both tracks. {}", hint),
            &hint,
        ));
    }

    emit_progress("done", 100.0, "Ready to download!");

    Ok(StreamUrls {
        audio,
        video,
        cookies,
        audio_label,
        video_label,
    })
}

pub async fn download_video(
    audio_url: String,
    video_url: String,
    file_id: String,
    cookies: String,
    app: AppHandle,
) -> Result<String, String> {
    run_download(
        app,
        None,
        audio_url,
        video_url,
        file_id,
        cookies,
        "https://drive.google.com/".to_string(),
        None,
    )
    .await
}

pub async fn run_queued_download(
    app: AppHandle,
    state: &queue::QueueState,
    item_id: String,
    audio_url: String,
    video_url: String,
    file_id: String,
    cookies: String,
    referer: String,
    cancel_flag: Arc<AtomicBool>,
) -> Result<String, String> {
    run_download(
        app,
        Some((state.clone(), item_id)),
        audio_url,
        video_url,
        file_id,
        cookies,
        referer,
        Some(cancel_flag),
    )
    .await
}

struct QueueReporter<'a> {
    app: &'a AppHandle,
    state: &'a queue::QueueState,
    item_id: &'a str,
}

impl<'a> QueueReporter<'a> {
    fn report(
        &self,
        message: &str,
        status: Option<&str>,
        command: Option<&str>,
        log_line: Option<&str>,
        overall_progress: Option<f32>,
        audio_progress: Option<f32>,
        video_progress: Option<f32>,
    ) {
        let _ = queue::publish_download_update(
            self.state,
            self.app,
            self.item_id,
            message,
            status,
            command,
            log_line,
            overall_progress,
            audio_progress,
            video_progress,
        );
    }

    fn report_stream(
        &self,
        label: &str,
        stream_percent: f32,
        message: &str,
        status: Option<&str>,
        command: Option<&str>,
        log_line: Option<&str>,
    ) {
        let (audio, video) = match label {
            "audio" => (Some(stream_percent), None),
            "video" => (None, Some(stream_percent)),
            _ => (None, None),
        };
        self.report(
            message,
            status,
            command,
            log_line,
            None,
            audio,
            video,
        );
    }
}

fn truncate_for_display(value: &str, max: usize) -> String {
    if value.len() <= max {
        return value.to_string();
    }
    format!("{}...", &value[..max])
}

const AUDIO_ITAGS: &[&str] = &["139", "140", "141", "171", "249", "250", "251"];

fn url_query_param(url: &str, key: &str) -> Option<String> {
    let query = url.split_once('?')?.1;
    for part in query.split('&') {
        let (name, value) = part.split_once('=')?;
        if name == key {
            return Some(
                value
                    .replace("%2F", "/")
                    .replace("%3B", ";")
                    .replace("+", " "),
            );
        }
    }
    None
}

fn stream_kind(url: &str) -> &'static str {
    let mime = url_query_param(url, "mime")
        .unwrap_or_default()
        .to_lowercase();
    let itag = url_query_param(url, "itag").unwrap_or_default();

    if mime.starts_with("audio/") || AUDIO_ITAGS.contains(&itag.as_str()) {
        return "audio";
    }
    if mime.starts_with("video/") {
        return "video";
    }
    if !itag.is_empty() && itag.chars().all(|ch| ch.is_ascii_digit()) {
        return "video";
    }
    "unknown"
}

fn normalize_stream_urls(audio_url: String, video_url: String) -> (String, String, Vec<String>) {
    let audio_kind = stream_kind(&audio_url);
    let video_kind = stream_kind(&video_url);
    let mut notes = Vec::new();

    notes.push(format!("Stream check: audio URL -> {audio_kind}"));
    notes.push(format!("Stream check: video URL -> {video_kind}"));

    if audio_kind == "video" && video_kind == "audio" {
        notes.push("Corrected swapped audio/video URLs based on stream metadata".into());
        return (video_url, audio_url, notes);
    }

    if audio_kind != "audio" {
        notes.push(format!("Warning: expected audio stream, got {audio_kind}"));
    }
    if video_kind != "video" {
        notes.push(format!("Warning: expected video stream, got {video_kind}"));
    }

    (audio_url, video_url, notes)
}

#[derive(Debug, Clone)]
struct MediaProbe {
    size: u64,
    has_video: bool,
    has_audio: bool,
    container: Option<String>,
}

fn sniff_container(path: &Path) -> Option<String> {
    use std::io::Read;

    let mut file = std::fs::File::open(path).ok()?;
    let mut header = [0u8; 16];
    file.read_exact(&mut header).ok()?;

    if header[4..8] == *b"ftyp" {
        let brand = String::from_utf8_lossy(&header[8..12]).trim().to_string();
        return Some(if brand.is_empty() {
            "mp4".to_string()
        } else {
            format!("mp4/{brand}")
        });
    }

    if header[..4] == [0x1A, 0x45, 0xDF, 0xA3] {
        return Some("webm".to_string());
    }

    if header[..3] == *b"ID3" || header[..2] == [0xFF, 0xFB] || header[..2] == [0xFF, 0xF3] {
        return Some("mp3".to_string());
    }

    None
}

async fn probe_media_file(path: &Path) -> MediaProbe {
    let size = std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
    let container = sniff_container(path);
    let tools = media_tools::tools();

    if let Some(ffprobe) = &tools.ffprobe {
        if let Ok(output) = Command::new(ffprobe)
            .args([
                "-v",
                "error",
                "-probesize",
                "100M",
                "-analyzeduration",
                "100M",
                "-show_entries",
                "stream=codec_type",
                "-of",
                "csv=p=0",
            ])
            .arg(path)
            .output()
            .await
        {
            if output.status.success() {
                let text = String::from_utf8_lossy(&output.stdout);
                let has_video = text.lines().any(|line| line.trim() == "video");
                let has_audio = text.lines().any(|line| line.trim() == "audio");
                if has_video || has_audio {
                    return MediaProbe {
                        size,
                        has_video,
                        has_audio,
                        container,
                    };
                }
            }
        }
    }

    if let Ok(output) = Command::new(&tools.ffmpeg)
        .args(["-hide_banner", "-i"])
        .arg(path)
        .args(["-f", "null", "-"])
        .output()
        .await
    {
        let details = format!(
            "{}\n{}",
            String::from_utf8_lossy(&output.stderr),
            String::from_utf8_lossy(&output.stdout)
        );
        let has_video = details.contains("Video:") || details.contains(", video,");
        let has_audio = details.contains("Audio:") || details.contains(", audio,");
        if has_video || has_audio {
            return MediaProbe {
                size,
                has_video,
                has_audio,
                container,
            };
        }
    }

    MediaProbe {
        size,
        has_video: false,
        has_audio: false,
        container,
    }
}

fn stream_probe_is_valid(probe: &MediaProbe, expect_video: bool) -> bool {
    if probe.size < 4096 {
        return false;
    }

    if expect_video {
        if probe.has_video {
            return true;
        }
        return probe.size > 100_000
            && probe
                .container
                .as_deref()
                .is_some_and(|value| value.starts_with("mp4") || value == "webm");
    }

    if probe.has_audio {
        return true;
    }

    // Google Drive audio often arrives as mp4/m4a fragments that ffprobe misreads.
    probe.size > 100_000
        && probe.container.is_some()
        && !probe.has_video
}

fn remove_partial_download_files(path: &Path) {
    let _ = std::fs::remove_file(path);
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
        let control = parent.join(format!("{}.aria2", name.to_string_lossy()));
        let _ = std::fs::remove_file(control);
    }
}

async fn prepare_stream_output(
    path: &Path,
    expect_video: bool,
    label: &str,
    reporter: Option<&QueueReporter<'_>>,
) -> Result<(), String> {
    if !path.exists() {
        return Ok(());
    }

    let probe = probe_media_file(path).await;
    if stream_probe_is_valid(&probe, expect_video) {
        if let Some(reporter) = reporter {
            reporter.report_stream(
                label,
                100.0,
                &format!("{label}: reusing valid existing file"),
                Some("downloading"),
                None,
                Some(&format!(
                    "[{label}] Reusing existing file ({} bytes, video={}, audio={}, container={:?})",
                    probe.size, probe.has_video, probe.has_audio, probe.container
                )),
            );
        }
        return Ok(());
    }

    let reason = if probe.size == 0 {
        "empty partial file".to_string()
    } else if expect_video && !probe.has_video {
        format!(
            "missing video stream in {} bytes (container={:?})",
            probe.size, probe.container
        )
    } else if !expect_video && !probe.has_audio {
        format!(
            "missing audio stream in {} bytes (container={:?})",
            probe.size, probe.container
        )
    } else {
        format!("corrupt partial file ({} bytes)", probe.size)
    };

    remove_partial_download_files(path);
    logger::log_warn(
        "prepare_stream",
        &format!("{label}: removing incomplete file at {} ({reason})", path.display()),
    );
    if let Some(reporter) = reporter {
        reporter.report_stream(
            label,
            0.0,
            &format!("{label}: removing incomplete file"),
            Some("downloading"),
            None,
            Some(&format!("[{label}] Removing incomplete file: {reason}")),
        );
    }

    Ok(())
}

async fn validate_stream_output(path: &Path, expect_video: bool, label: &str) -> Result<(), String> {
    if !path.exists() {
        return Err(logger::error(
            "validate_stream",
            format!("{label} file was not created at {}", path.display()),
        ));
    }

    let probe = probe_media_file(path).await;
    if stream_probe_is_valid(&probe, expect_video) {
        return Ok(());
    }

    remove_partial_download_files(path);
    Err(logger::error(
        "validate_stream",
        format!(
            "{label} download is invalid ({} bytes, video={}, audio={}, container={:?}) at {}. \
             Source URLs or cookies may have expired — analyze media again and retry.",
            probe.size,
            probe.has_video,
            probe.has_audio,
            probe.container,
            path.display()
        ),
    ))
}

fn describe_media_file(path: &Path, probe: &MediaProbe) -> String {
    format!(
        "{} ({} bytes, video={}, audio={}, container={:?})",
        path.display(),
        probe.size,
        probe.has_video,
        probe.has_audio,
        probe.container
    )
}

async fn run_ffmpeg_merge(
    video_input: &Path,
    audio_input: &Path,
    output: &Path,
    reporter: Option<&QueueReporter<'_>>,
) -> Result<(), String> {
    let mut video_path = video_input.to_path_buf();
    let mut audio_path = audio_input.to_path_buf();

    let video_probe = probe_media_file(&video_path).await;
    let audio_probe = probe_media_file(&audio_path).await;

    if !stream_probe_is_valid(&video_probe, true) {
        return Err(logger::error(
            "ffmpeg_merge",
            format!(
                "Video input is unreadable: {}",
                describe_media_file(&video_path, &video_probe)
            ),
        ));
    }

    if !stream_probe_is_valid(&audio_probe, false) {
        return Err(logger::error(
            "ffmpeg_merge",
            format!(
                "Audio input is unreadable: {}",
                describe_media_file(&audio_path, &audio_probe)
            ),
        ));
    }

    let video_has_video = video_probe.has_video;
    let video_has_audio = video_probe.has_audio;
    let audio_has_video = audio_probe.has_video;
    let audio_has_audio = audio_probe.has_audio;

    if !video_has_video && audio_has_video {
        std::mem::swap(&mut video_path, &mut audio_path);
        if let Some(reporter) = reporter {
            reporter.report(
                "Swapped downloaded files for merge (video/audio streams were reversed)",
                Some("merging"),
                None,
                Some("[merge] Corrected reversed downloaded files before ffmpeg"),
                Some(90.0),
                Some(100.0),
                Some(100.0),
            );
        }
    } else if video_has_audio && !video_has_video && audio_has_audio {
        if let Some(reporter) = reporter {
            reporter.report(
                "Audio-only stream found in video slot; using downloaded audio file",
                Some("merging"),
                None,
                Some("[merge] Video file had no video stream"),
                Some(90.0),
                Some(100.0),
                Some(100.0),
            );
        }
    }

    let attempts: [Vec<&str>; 3] = [
        vec!["-map", "0:v:0", "-map", "1:a:0", "-c", "copy"],
        vec![
            "-map", "0:v:0", "-map", "1:a:0", "-c:v", "copy", "-c:a", "aac", "-b:a",
            "192k", "-movflags", "+faststart",
        ],
        vec![
            "-map", "0:v:0", "-map", "1:a:0", "-c:v", "libx264", "-preset", "fast",
            "-c:a", "aac", "-b:a", "192k", "-movflags", "+faststart",
        ],
    ];

    let mut last_error = String::from("FFmpeg merge failed");

    for (index, extra_args) in attempts.iter().enumerate() {
        let mut args = vec!["-y", "-i", video_path.to_str().unwrap(), "-i", audio_path.to_str().unwrap()];
        args.extend(extra_args.iter().copied());
        args.push(output.to_str().unwrap());

        let command_summary = format!("ffmpeg {}", args.join(" "));
        if let Some(reporter) = reporter {
            reporter.report(
                &format!("Merging audio and video (attempt {})...", index + 1),
                Some("merging"),
                Some(&command_summary),
                Some(&format!("[merge] {command_summary}")),
                Some(90.0),
                Some(100.0),
                Some(100.0),
            );
        }

        let result = Command::new(&media_tools::tools().ffmpeg)
            .args(&args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .await
            .map_err(|e| logger::error("ffmpeg_merge", e.to_string()))?;

        if result.status.success() && output.exists() {
            if let Some(reporter) = reporter {
                reporter.report(
                    "Merge complete",
                    Some("merging"),
                    Some(&command_summary),
                    Some("[merge] completed"),
                    Some(95.0),
                    Some(100.0),
                    Some(100.0),
                );
            }
            return Ok(());
        }

        last_error = String::from_utf8_lossy(&result.stderr)
            .lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("FFmpeg merge failed")
            .to_string();

        if let Some(reporter) = reporter {
            reporter.report(
                &format!("Merge attempt {} failed", index + 1),
                Some("merging"),
                Some(&command_summary),
                Some(&format!("[merge] ERROR: {last_error}")),
                Some(90.0),
                Some(100.0),
                Some(100.0),
            );
        }
        logger::log_error_details(
            "ffmpeg_merge",
            &format!("Merge attempt {} failed", index + 1),
            &last_error,
        );
    }

    Err(logger::error("ffmpeg_merge", last_error))
}

fn describe_aria2c_command(output: &Path, connections: &str, url: &str, cookies: &str) -> String {
    format!(
        "aria2c -x {connections} -s {connections} -k 1M -o \"{file}\" -d \"{dir}\" \
         --header=\"origin: https://youtube.googleapis.com\" \
         --header=\"referer: https://youtube.googleapis.com/\" \
         --header=\"cookie: <{cookie_len} chars>\" \"{url}\"",
        connections = connections,
        file = output
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("download.bin"),
        dir = output
            .parent()
            .and_then(|dir| dir.to_str())
            .unwrap_or("."),
        cookie_len = cookies.len(),
        url = truncate_for_display(url, 160),
    )
}

fn parse_aria2_percent(line: &str) -> Option<f32> {
    let mut last = None;
    for (idx, _) in line.match_indices('(') {
        let rest = &line[idx + 1..];
        if let Some(pct_idx) = rest.find('%') {
            let num_str = rest[..pct_idx].trim();
            if let Ok(value) = num_str.parse::<f32>() {
                if (0.0..=100.0).contains(&value) {
                    last = Some(value);
                }
            }
        }
    }
    last
}

fn is_aria2_noise_line(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.is_empty()
        || trimmed.chars().all(|ch| ch == '-' || ch == '=' || ch.is_whitespace())
        || trimmed.starts_with("FILE:")
        || trimmed.contains("Download Progress Summary")
}

fn expected_content_length(url: &str) -> Option<u64> {
    url_query_param(url, "clen").and_then(|value| value.parse().ok())
}

fn validate_download_bytes(path: &Path, url: &str) -> Result<(), String> {
    let size = std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
    if size < 4096 {
        return Err(format!(
            "downloaded only {size} bytes (likely an error page, not media)"
        ));
    }

    if let Some(expected) = expected_content_length(url) {
        if expected > 4096 {
            let minimum = expected.saturating_mul(9) / 10;
            if size < minimum {
                return Err(format!(
                    "downloaded {size} bytes but expected ~{expected} bytes"
                ));
            }
        }
    }

    Ok(())
}

async fn run_aria2c(
    url: &str,
    output: &Path,
    cookies: &str,
    _base_progress: f32,
    _progress_span: f32,
    label: &str,
    reporter: Option<&QueueReporter<'_>>,
    cancel: Option<&AtomicBool>,
) -> Result<(), String> {
    if cookies.is_empty() {
        return Err(logger::error(
            "aria2c",
            "No Google cookies were captured. Detect streams again, sign in if needed, then download immediately.",
        ));
    }

    let connections = get_settings()?
        .transfer_workers
        .clamp(1, 16)
        .to_string();

    let output_dir = output
        .parent()
        .and_then(|p| p.to_str())
        .ok_or_else(|| "Invalid output directory".to_string())?;
    let output_name = output
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| "Invalid output filename".to_string())?;

    let command_summary = describe_aria2c_command(output, &connections, url, cookies);
    if let Some(reporter) = reporter {
        reporter.report_stream(
            label,
            0.0,
            &format!("Starting {label} download..."),
            Some("downloading"),
            Some(&command_summary),
            Some(&format!("[{label}] {command_summary}")),
        );
    }

    let aria2c = deps::resolve_aria2c();
    let mut child = Command::new(&aria2c)
        .arg("-x")
        .arg(&connections)
        .arg("-s")
        .arg(&connections)
        .args([
            "-k", "1M",
            "--file-allocation=none",
            "--allow-overwrite=true",
            "--auto-file-renaming=false",
            "--summary-interval=1",
            "-o", output_name,
            "-d", output_dir,
        ])
        .arg("--header").arg("accept: */*")
        .arg("--header").arg("origin: https://youtube.googleapis.com")
        .arg("--header").arg("referer: https://youtube.googleapis.com/")
        .arg("--header").arg(
            "user-agent: Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 \
             (KHTML, like Gecko) Chrome/149.0.0.0 Safari/537.36",
        )
        .arg("--header").arg(format!("cookie: {}", cookies))
        .arg(url)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| logger::error("aria2c", format!("Failed to run aria2c: {e}")))?;

    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let mut stdout_lines = BufReader::new(stdout).lines();
    let mut stderr_lines = BufReader::new(stderr).lines();
    let mut stdout_open = true;
    let mut stderr_open = true;
    let mut last_stream_percent = 0.0_f32;
    let mut last_message = format!("Starting {label} download...");

    while stdout_open || stderr_open {
        if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            let _ = child.kill().await;
            return Err("Download cancelled".into());
        }

        let line = tokio::select! {
            line = stdout_lines.next_line(), if stdout_open => {
                match line {
                    Ok(Some(value)) => Some(value),
                    Ok(None) => {
                        stdout_open = false;
                        None
                    }
                    Err(error) => {
                        return Err(logger::error(
                            "aria2c",
                            format!("Failed to read aria2c stdout: {error}"),
                        ))
                    }
                }
            }
            line = stderr_lines.next_line(), if stderr_open => {
                match line {
                    Ok(Some(value)) => Some(value),
                    Ok(None) => {
                        stderr_open = false;
                        None
                    }
                    Err(error) => {
                        return Err(logger::error(
                            "aria2c",
                            format!("Failed to read aria2c stderr: {error}"),
                        ))
                    }
                }
            }
        };

        let Some(line) = line else {
            continue;
        };

        let clean = strip_ansi(line.trim());
        if clean.is_empty() {
            continue;
        }

        if let Some(percent) = parse_aria2_percent(&clean) {
            last_stream_percent = percent;
            last_message = format!("{label}: {percent:.0}%");
        } else if !is_aria2_noise_line(&clean) {
            last_message = format!("{label}: {clean}");
        }

        if let Some(reporter) = reporter {
            reporter.report_stream(
                label,
                last_stream_percent,
                &last_message,
                Some("downloading"),
                Some(&command_summary),
                Some(&format!("[{label}] {clean}")),
            );
        }
    }

    let status = child.wait().await.map_err(|e| e.to_string())?;

    if status.success() && output.exists() {
        if let Err(reason) = validate_download_bytes(output, url) {
            remove_partial_download_files(output);
            return Err(logger::error(
                "aria2c",
                format!("{label} download is invalid: {reason}"),
            ));
        }

        if let Some(reporter) = reporter {
            reporter.report_stream(
                label,
                100.0,
                &format!("{label} download complete"),
                Some("downloading"),
                Some(&command_summary),
                Some(&format!("[{label}] completed")),
            );
        }
        return Ok(());
    }

    let stdout_note = if output.exists() {
        "output file exists but aria2c returned non-zero status".to_string()
    } else {
        "output file was not created".to_string()
    };

    let detail = if !last_message.is_empty() && !last_message.starts_with("Starting") {
        last_message.clone()
    } else {
        stdout_note
    };

    if let Some(reporter) = reporter {
        reporter.report_stream(
            label,
            last_stream_percent,
            &format!("{label} failed"),
            Some("downloading"),
            Some(&command_summary),
            Some(&format!("[{label}] ERROR: {detail}")),
        );
    }

    Err(logger::error(
        "aria2c",
        format!("{label} download failed for {}: {detail}", output.display()),
    ))
}

async fn run_stream_download(
    url: &str,
    output: &Path,
    cookies: &str,
    base_progress: f32,
    progress_span: f32,
    label: &str,
    reporter: Option<&QueueReporter<'_>>,
    cancel: Option<&AtomicBool>,
) -> Result<(), String> {
    const MAX_ATTEMPTS: usize = 3;

    for attempt in 1..=MAX_ATTEMPTS {
        if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            return Err("Download cancelled".into());
        }

        if attempt > 1 {
            remove_partial_download_files(output);
            if let Some(reporter) = reporter {
                reporter.report_stream(
                    label,
                    0.0,
                    &format!("{label}: retrying ({attempt}/{MAX_ATTEMPTS})..."),
                    Some("downloading"),
                    None,
                    Some(&format!(
                        "[{label}] Retrying download ({attempt}/{MAX_ATTEMPTS})"
                    )),
                );
            }
            tokio::time::sleep(std::time::Duration::from_millis(
                750 * attempt as u64,
            ))
            .await;
        }

        match run_aria2c(
            url,
            output,
            cookies,
            base_progress,
            progress_span,
            label,
            reporter,
            cancel,
        )
        .await
        {
            Ok(()) => return Ok(()),
            Err(error) if attempt < MAX_ATTEMPTS => {
                logger::log_warn(
                    "stream_download",
                    &format!("{label} attempt {attempt}/{MAX_ATTEMPTS} failed: {error}"),
                );
            }
            Err(error) => return Err(error),
        }
    }

    Err(logger::error(
        "stream_download",
        format!("{label} download failed after {MAX_ATTEMPTS} attempts"),
    ))
}

fn strip_ansi(line: &str) -> String {
    let mut cleaned = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();

    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' {
            if chars.next_if_eq(&'[').is_some() {
                for next in chars.by_ref() {
                    if next.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            continue;
        }

        cleaned.push(ch);
    }

    cleaned
}

async fn run_download(
    app: AppHandle,
    queue_target: Option<(queue::QueueState, String)>,
    audio_url: String,
    video_url: String,
    file_id: String,
    cookies: String,
    _referer: String,
    cancel_flag: Option<Arc<AtomicBool>>,
) -> Result<String, String> {
    let window = app.get_webview_window("main");
    let reporter = queue_target.as_ref().map(|(state, item_id)| QueueReporter {
        app: &app,
        state,
        item_id,
    });
    let cancel_ref = cancel_flag.as_deref();

    let is_cancelled = || {
        cancel_ref.is_some_and(|flag| flag.load(Ordering::Relaxed))
            || queue_target
                .as_ref()
                .is_some_and(|(state, item_id)| queue::is_cancelled(state, item_id))
    };

    let (audio_url, video_url, stream_notes) = normalize_stream_urls(audio_url, video_url);
    if let Some(reporter) = reporter.as_ref() {
        for note in &stream_notes {
            reporter.report(
                note,
                Some("downloading"),
                None,
                Some(&format!("[streams] {note}")),
                Some(2.0),
                None,
                None,
            );
        }
    }

    if is_cancelled() {
        return Err("Download cancelled".into());
    }

    let emit = |stage: &str, progress: f32, message: &str| {
        if let Some((state, item_id)) = &queue_target {
            let _ = queue::publish_download_update(
                state,
                &app,
                item_id,
                message,
                Some(stage),
                None,
                Some(&format!("[stage] {stage}: {message}")),
                Some(progress),
                if stage == "merging" || stage == "done" {
                    Some(100.0)
                } else {
                    None
                },
                if stage == "merging" || stage == "done" {
                    Some(100.0)
                } else {
                    None
                },
            );
        } else if let Some(window) = &window {
            let _ = window.emit(
                "download-progress",
                DownloadProgress {
                    stage: stage.to_string(),
                    progress,
                    message: message.to_string(),
                },
            );
        }
    };

    let download_dir = PathBuf::from(get_settings()?.download_dir);
    std::fs::create_dir_all(&download_dir).map_err(|e| e.to_string())?;

    let tmp_dir = download_dir.join(format!("{}_tmp", file_id));
    std::fs::create_dir_all(&tmp_dir).map_err(|e| e.to_string())?;

    let audio_out = tmp_dir.join("audio.m4a");
    let video_out = tmp_dir.join("video.mp4");
    prepare_stream_output(&audio_out, false, "audio", reporter.as_ref()).await?;
    prepare_stream_output(&video_out, true, "video", reporter.as_ref()).await?;

    let audio_needed = !audio_out.exists();
    let video_needed = !video_out.exists();

    // Google Drive ties audio/video URLs to one playback session — download
    // them one at a time (video first) to avoid tiny error-page responses.
    if video_needed {
        if let Err(error) = run_stream_download(
            &video_url,
            &video_out,
            &cookies,
            50.0,
            35.0,
            "video",
            reporter.as_ref(),
            cancel_ref,
        )
        .await
        {
            if is_cancelled() {
                return Err("Download cancelled".into());
            }
            return Err(logger::error(
                "download",
                format!("Video download failed for {file_id}: {error}"),
            ));
        }
    } else if let Some(reporter) = reporter.as_ref() {
        reporter.report_stream(
            "video",
            100.0,
            "Video ready",
            Some("downloading"),
            None,
            None,
        );
    }

    validate_stream_output(&video_out, true, "Video").await?;

    if is_cancelled() {
        return Err("Download cancelled".into());
    }

    if audio_needed {
        if let Err(error) = run_stream_download(
            &audio_url,
            &audio_out,
            &cookies,
            5.0,
            40.0,
            "audio",
            reporter.as_ref(),
            cancel_ref,
        )
        .await
        {
            if is_cancelled() {
                return Err("Download cancelled".into());
            }
            return Err(logger::error(
                "download",
                format!("Audio download failed for {file_id}: {error}"),
            ));
        }
    } else if let Some(reporter) = reporter.as_ref() {
        reporter.report_stream(
            "audio",
            100.0,
            "Audio ready",
            Some("downloading"),
            None,
            None,
        );
    }

    validate_stream_output(&audio_out, false, "Audio").await?;

    if is_cancelled() {
        return Err("Download cancelled".into());
    }

    emit("merging", 90.0, "Merging audio and video...");
    let output = download_dir.join(format!("mediabridge_{}.mp4", file_id));
    if let Err(error) = run_ffmpeg_merge(&video_out, &audio_out, &output, reporter.as_ref()).await {
        return Err(logger::error(
            "download",
            format!("FFmpeg merge failed for {file_id}: {error}"),
        ));
    }

    let _ = std::fs::remove_dir_all(&tmp_dir);

    emit("done", 100.0, "Download complete!");
    if let Some(reporter) = reporter.as_ref() {
        reporter.report(
            "Download complete",
            Some("completed"),
            None,
            Some("[done] Download complete"),
            Some(100.0),
            Some(100.0),
            Some(100.0),
        );
    }

    Ok(output.to_string_lossy().to_string())
}