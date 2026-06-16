use crate::logger;
use ar::Archive as ArArchive;
use flate2::read::GzDecoder;
use serde::Serialize;
use std::fs::{self, File};
use std::io::copy;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tauri::{AppHandle, Emitter, Manager};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use xz2::read::XzDecoder;

const PYTHON_RELEASE: &str = "20241206";
const PYTHON_VERSION: &str = "3.12.8";
const PLAYWRIGHT_VERSION: &str = "1.49.1";
const ARIA2_DEB_VERSION: &str = "1.37.0+debian-4+b1";
const ARIA2_WIN_VERSION: &str = "1.37.0";

#[derive(Debug, Clone, Serialize)]
pub struct DependencyStatus {
    pub name: String,
    pub ready: bool,
    pub path: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SetupProgress {
    pub stage: String,
    pub progress: f32,
    pub message: String,
}

#[derive(Debug, Clone, Copy)]
enum Platform {
    LinuxX64,
    LinuxArm64,
    MacX64,
    MacArm64,
    WindowsX64,
}

impl Platform {
    fn detect() -> Result<Self, String> {
        let arch = std::env::consts::ARCH;
        match std::env::consts::OS {
            "linux" if arch == "x86_64" => Ok(Self::LinuxX64),
            "linux" if arch == "aarch64" => Ok(Self::LinuxArm64),
            "macos" if arch == "aarch64" => Ok(Self::MacArm64),
            "macos" if arch == "x86_64" => Ok(Self::MacX64),
            "windows" if arch == "x86_64" => Ok(Self::WindowsX64),
            other => Err(format!("Unsupported platform: {other} {arch}")),
        }
    }
}

pub fn cache_root() -> PathBuf {
    dirs::cache_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("mediabridge")
}

pub fn bin_dir() -> PathBuf {
    cache_root().join("bin")
}

pub fn python_root() -> PathBuf {
    cache_root().join("python")
}

fn bin_name(base: &str) -> String {
    if cfg!(windows) {
        format!("{base}.exe")
    } else {
        base.to_string()
    }
}

fn emit_progress(app: &AppHandle, stage: &str, progress: f32, message: &str) {
    let _ = app.emit(
        "setup-progress",
        SetupProgress {
            stage: stage.to_string(),
            progress,
            message: message.to_string(),
        },
    );
}

fn command_works(program: &Path, args: &[&str]) -> bool {
    std::process::Command::new(program)
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

#[cfg(unix)]
fn make_executable(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;

    let mut perms = fs::metadata(path)
        .map_err(|e| format!("Failed to read permissions for {}: {e}", path.display()))?
        .permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms)
        .map_err(|e| format!("Failed to chmod {}: {e}", path.display()))
}

#[cfg(not(unix))]
fn make_executable(_path: &Path) -> Result<(), String> {
    Ok(())
}

pub fn chrome_user_data_dir() -> Option<PathBuf> {
    if cfg!(target_os = "linux") {
        dirs::home_dir().map(|home| home.join(".config").join("google-chrome"))
    } else if cfg!(target_os = "macos") {
        dirs::home_dir().map(|home| {
            home.join("Library")
                .join("Application Support")
                .join("Google")
                .join("Chrome")
        })
    } else if cfg!(target_os = "windows") {
        std::env::var_os("LOCALAPPDATA").map(|local| {
            PathBuf::from(local)
                .join("Google")
                .join("Chrome")
                .join("User Data")
        })
    } else {
        None
    }
}

pub fn find_chrome_executable() -> Option<PathBuf> {
    if let Ok(custom) = std::env::var("MEDIABRIDGE_CHROME_PATH") {
        let path = PathBuf::from(custom);
        if path.exists() {
            return Some(path);
        }
    }

    let mut candidates: Vec<PathBuf> = Vec::new();

    if cfg!(target_os = "linux") {
        for name in ["google-chrome-stable", "google-chrome", "chrome"] {
            if let Some(path) = which::which(name).ok() {
                candidates.push(path);
            }
        }
        candidates.push(PathBuf::from("/opt/google/chrome/google-chrome"));
    } else if cfg!(target_os = "macos") {
        candidates.push(
            PathBuf::from("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"),
        );
        candidates.push(
            PathBuf::from("/Applications/Google Chrome Canary.app/Contents/MacOS/Google Chrome Canary"),
        );
    } else if cfg!(target_os = "windows") {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            candidates.push(
                PathBuf::from(local)
                    .join("Google")
                    .join("Chrome")
                    .join("Application")
                    .join("chrome.exe"),
            );
        }
        if let Some(program_files) = std::env::var_os("ProgramFiles") {
            candidates.push(
                PathBuf::from(program_files)
                    .join("Google")
                    .join("Chrome")
                    .join("Application")
                    .join("chrome.exe"),
            );
        }
        if let Some(program_files_x86) = std::env::var_os("ProgramFiles(x86)") {
            candidates.push(
                PathBuf::from(program_files_x86)
                    .join("Google")
                    .join("Chrome")
                    .join("Application")
                    .join("chrome.exe"),
            );
        }
    }

    candidates.into_iter().find(|path| path.exists())
}

pub fn managed_python_executable() -> PathBuf {
    if cfg!(windows) {
        python_root().join("python.exe")
    } else {
        python_root().join("bin").join("python3")
    }
}

pub fn managed_ffmpeg() -> PathBuf {
    bin_dir().join(bin_name("ffmpeg"))
}

pub fn managed_ffprobe() -> PathBuf {
    bin_dir().join(bin_name("ffprobe"))
}

pub fn managed_aria2c() -> PathBuf {
    bin_dir().join(bin_name("aria2c"))
}

pub fn resolve_ffmpeg() -> PathBuf {
    let managed = managed_ffmpeg();
    if command_works(&managed, &["-version"]) {
        return managed;
    }

    for candidate in [
        PathBuf::from("/usr/bin/ffmpeg"),
        PathBuf::from("/usr/local/bin/ffmpeg"),
        PathBuf::from("ffmpeg"),
    ] {
        if command_works(&candidate, &["-version"]) {
            return candidate;
        }
    }

    managed
}

pub fn resolve_ffprobe(ffmpeg: &Path) -> Option<PathBuf> {
    let managed = managed_ffprobe();
    if command_works(&managed, &["-version"]) {
        return Some(managed);
    }

    if let Some(parent) = ffmpeg.parent() {
        let sibling = parent.join(bin_name("ffprobe"));
        if command_works(&sibling, &["-version"]) {
            return Some(sibling);
        }
    }

    for candidate in [
        PathBuf::from("/usr/bin/ffprobe"),
        PathBuf::from("/usr/local/bin/ffprobe"),
        PathBuf::from("ffprobe"),
    ] {
        if command_works(&candidate, &["-version"]) {
            return Some(candidate);
        }
    }

    None
}

pub fn resolve_aria2c() -> PathBuf {
    let managed = managed_aria2c();
    if command_works(&managed, &["--version"]) {
        return managed;
    }

    if let Ok(path) = which::which("aria2c") {
        if command_works(&path, &["--version"]) {
            return path;
        }
    }

    managed
}

pub fn resolve_python() -> PathBuf {
    if let Ok(custom) = std::env::var("MEDIABRIDGE_PYTHON") {
        let path = PathBuf::from(custom);
        if path.exists() {
            return path;
        }
    }

    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    if let Some(project_root) = manifest_dir.parent() {
        let unix_venv = project_root.join(".venv/bin/python3");
        if unix_venv.exists() {
            return unix_venv;
        }
        let win_venv = project_root.join(".venv/Scripts/python.exe");
        if win_venv.exists() {
            return win_venv;
        }
    }

    let managed = managed_python_executable();
    if managed.exists() {
        return managed;
    }

    if cfg!(windows) {
        PathBuf::from("python")
    } else {
        PathBuf::from("python3")
    }
}

pub fn media_probe_script_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("scripts/media_probe.py")
}

pub fn media_probe_script_path_for_app(app: &AppHandle) -> PathBuf {
    if let Ok(path) = app
        .path()
        .resolve("scripts/media_probe.py", tauri::path::BaseDirectory::Resource)
    {
        if path.exists() {
            return path;
        }
    }

    media_probe_script_path()
}

async fn download_file(app: &AppHandle, url: &str, dest: &Path, label: &str) -> Result<(), String> {
    fs::create_dir_all(
        dest.parent()
            .ok_or_else(|| format!("Invalid destination path: {}", dest.display()))?,
    )
    .map_err(|e| format!("Failed to create download directory: {e}"))?;

    let temp_dest = dest.with_extension("part");
    if temp_dest.exists() {
        let _ = fs::remove_file(&temp_dest);
    }

    emit_progress(app, label, 0.05, &format!("Downloading {label}..."));

    let client = reqwest::Client::builder()
        .user_agent("mediabridge/1.0")
        .build()
        .map_err(|e| format!("Failed to create HTTP client: {e}"))?;

    let response = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("Failed to download {label}: {e}"))?;

    if !response.status().is_success() {
        return Err(format!(
            "Failed to download {label}: HTTP {}",
            response.status()
        ));
    }

    let total = response.content_length().unwrap_or(0);
    let mut stream = response.bytes_stream();
    let mut file = tokio::fs::File::create(&temp_dest)
        .await
        .map_err(|e| format!("Failed to create temp file for {label}: {e}"))?;
    let mut downloaded = 0u64;

    use futures_util::StreamExt;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| format!("Download stream failed for {label}: {e}"))?;
        file.write_all(&chunk)
            .await
            .map_err(|e| format!("Failed to write {label}: {e}"))?;
        downloaded += chunk.len() as u64;
        if total > 0 {
            let ratio = downloaded as f32 / total as f32;
            emit_progress(
                app,
                label,
                0.05 + ratio * 0.45,
                &format!("Downloading {label} ({downloaded}/{total} bytes)"),
            );
        }
    }

    file.flush()
        .await
        .map_err(|e| format!("Failed to flush {label}: {e}"))?;
    drop(file);

    fs::rename(&temp_dest, dest).map_err(|e| format!("Failed to finalize {label} download: {e}"))?;
    Ok(())
}

fn extract_tar_gz(archive_path: &Path, destination: &Path) -> Result<(), String> {
    fs::create_dir_all(destination)
        .map_err(|e| format!("Failed to create extract directory: {e}"))?;
    let file = File::open(archive_path).map_err(|e| format!("Failed to open archive: {e}"))?;
    let decoder = GzDecoder::new(file);
    let mut archive = tar::Archive::new(decoder);
    archive
        .unpack(destination)
        .map_err(|e| format!("Failed to extract tar.gz: {e}"))
}

fn extract_tar_xz(archive_path: &Path, destination: &Path) -> Result<(), String> {
    fs::create_dir_all(destination)
        .map_err(|e| format!("Failed to create extract directory: {e}"))?;
    let file = File::open(archive_path).map_err(|e| format!("Failed to open archive: {e}"))?;
    let decoder = XzDecoder::new(file);
    let mut archive = tar::Archive::new(decoder);
    archive
        .unpack(destination)
        .map_err(|e| format!("Failed to extract tar.xz: {e}"))
}

fn extract_zip(archive_path: &Path, destination: &Path) -> Result<(), String> {
    fs::create_dir_all(destination)
        .map_err(|e| format!("Failed to create extract directory: {e}"))?;
    let file = File::open(archive_path).map_err(|e| format!("Failed to open zip: {e}"))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("Invalid zip archive: {e}"))?;
    archive
        .extract(destination)
        .map_err(|e| format!("Failed to extract zip: {e}"))
}

fn find_file_recursive(root: &Path, file_name: &str) -> Option<PathBuf> {
    if !root.exists() {
        return None;
    }

    let entries = fs::read_dir(root).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() && path.file_name()?.to_str()? == file_name {
            return Some(path);
        }
        if path.is_dir() {
            if let Some(found) = find_file_recursive(&path, file_name) {
                return Some(found);
            }
        }
    }
    None
}

fn copy_binary(source: &Path, dest: &Path) -> Result<(), String> {
    fs::create_dir_all(
        dest.parent()
            .ok_or_else(|| format!("Invalid binary path: {}", dest.display()))?,
    )
    .map_err(|e| format!("Failed to create bin directory: {e}"))?;
    fs::copy(source, dest).map_err(|e| format!("Failed to copy {} to {}: {e}", source.display(), dest.display()))?;
    make_executable(dest)?;
    Ok(())
}

fn extract_deb_binary(deb_path: &Path, binary_name: &str, dest: &Path) -> Result<(), String> {
    let deb_file = File::open(deb_path).map_err(|e| format!("Failed to open deb: {e}"))?;
    let mut archive = ArArchive::new(deb_file);
    let temp_dir = cache_root().join("tmp").join("deb-extract");
    if temp_dir.exists() {
        let _ = fs::remove_dir_all(&temp_dir);
    }
    fs::create_dir_all(&temp_dir).map_err(|e| format!("Failed to create temp dir: {e}"))?;

    loop {
        let mut entry = match archive.next_entry() {
            Some(Ok(entry)) => entry,
            Some(Err(error)) => return Err(format!("Failed to read deb archive: {error}")),
            None => break,
        };

        let name = String::from_utf8_lossy(entry.header().identifier())
            .trim()
            .to_string();
        if !name.starts_with("data.tar") {
            continue;
        }

        let data_path = temp_dir.join(&name);
        let mut out = File::create(&data_path).map_err(|e| format!("Failed to write {name}: {e}"))?;
        copy(&mut entry, &mut out).map_err(|e| format!("Failed to copy {name}: {e}"))?;

        let data_dir = temp_dir.join("data");
        if name.ends_with(".xz") {
            extract_tar_xz(&data_path, &data_dir)?;
        } else if name.ends_with(".gz") {
            extract_tar_gz(&data_path, &data_dir)?;
        } else {
            return Err(format!("Unsupported deb data archive: {name}"));
        }

        let source = data_dir.join("usr").join("bin").join(binary_name);
        if !source.exists() {
            return Err(format!("{binary_name} not found inside deb package"));
        }
        copy_binary(&source, dest)?;
        let _ = fs::remove_dir_all(&temp_dir);
        return Ok(());
    }

    Err("No data archive found in deb package".into())
}

fn python_download_url(platform: Platform) -> &'static str {
    let _ = (PYTHON_RELEASE, PYTHON_VERSION);
    match platform {
        Platform::LinuxX64 => "https://github.com/astral-sh/python-build-standalone/releases/download/20241206/cpython-3.12.8%2B20241206-x86_64-unknown-linux-gnu-install_only_stripped.tar.gz",
        Platform::LinuxArm64 => "https://github.com/astral-sh/python-build-standalone/releases/download/20241206/cpython-3.12.8%2B20241206-aarch64-unknown-linux-gnu-install_only_stripped.tar.gz",
        Platform::MacX64 => "https://github.com/astral-sh/python-build-standalone/releases/download/20241206/cpython-3.12.8%2B20241206-x86_64-apple-darwin-install_only_stripped.tar.gz",
        Platform::MacArm64 => "https://github.com/astral-sh/python-build-standalone/releases/download/20241206/cpython-3.12.8%2B20241206-aarch64-apple-darwin-install_only_stripped.tar.gz",
        Platform::WindowsX64 => "https://github.com/astral-sh/python-build-standalone/releases/download/20241206/cpython-3.12.8%2B20241206-x86_64-pc-windows-msvc-install_only_stripped.tar.gz",
    }
}

fn ffmpeg_download_url(platform: Platform) -> &'static str {
    match platform {
        Platform::LinuxX64 => "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-linux64-gpl.tar.xz",
        Platform::LinuxArm64 => "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-linuxarm64-gpl.tar.xz",
        Platform::MacX64 => "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-macos64-gpl.tar.xz",
        Platform::MacArm64 => "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-macosarm64-gpl.tar.xz",
        Platform::WindowsX64 => "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl.zip",
    }
}

async fn ensure_python(app: &AppHandle, platform: Platform) -> Result<(), String> {
    let python = managed_python_executable();
    if python.exists() && command_works(&python, &["--version"]) {
        emit_progress(app, "python", 1.0, "Python ready");
        return Ok(());
    }

    emit_progress(app, "python", 0.0, "Setting up Python...");
    let url = python_download_url(platform);
    let archive_path = cache_root().join("downloads").join("python.tar.gz");
    download_file(app, url, &archive_path, "python").await?;

    let extract_dir = cache_root().join("tmp").join("python-extract");
    if extract_dir.exists() {
        let _ = fs::remove_dir_all(&extract_dir);
    }
    extract_tar_gz(&archive_path, &extract_dir)?;

    let source_root = extract_dir.join("python");
    if !source_root.exists() {
        return Err("Python archive did not contain a python/ directory".into());
    }

    let target_root = python_root();
    if target_root.exists() {
        let _ = fs::remove_dir_all(&target_root);
    }
    fs::create_dir_all(target_root.parent().unwrap())
        .map_err(|e| format!("Failed to create python directory: {e}"))?;
    fs::rename(&source_root, &target_root)
        .or_else(|_| {
            copy_dir_recursive(&source_root, &target_root)?;
            Ok::<(), String>(())
        })
        .map_err(|e| format!("Failed to install Python runtime: {e}"))?;

    let _ = fs::remove_dir_all(&extract_dir);
    emit_progress(app, "python", 1.0, "Python installed");
    Ok(())
}

fn copy_dir_recursive(source: &Path, destination: &Path) -> Result<(), String> {
    fs::create_dir_all(destination).map_err(|e| format!("Failed to create directory: {e}"))?;
    for entry in fs::read_dir(source).map_err(|e| format!("Failed to read directory: {e}"))? {
        let entry = entry.map_err(|e| format!("Failed to read entry: {e}"))?;
        let target = destination.join(entry.file_name());
        if entry.file_type().map_err(|e| e.to_string())?.is_dir() {
            copy_dir_recursive(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), &target).map_err(|e| format!("Failed to copy file: {e}"))?;
        }
    }
    Ok(())
}

async fn ensure_playwright(app: &AppHandle) -> Result<(), String> {
    let python = managed_python_executable();
    if !python.exists() {
        return Err("Managed Python is not installed".into());
    }

    let check = Command::new(&python)
        .args(["-c", "import playwright"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .map_err(|e| format!("Failed to check Playwright install: {e}"))?;

    if check.success() {
        emit_progress(app, "playwright", 1.0, "Playwright ready");
        return Ok(());
    }

    emit_progress(app, "playwright", 0.1, "Installing Playwright...");
    let pip = Command::new(&python)
        .args(["-m", "pip", "install", "--upgrade", "pip"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .status()
        .await;

    if let Err(error) = pip {
        logger::log_warn("deps", &format!("pip upgrade skipped: {error}"));
    }

    let install = Command::new(&python)
        .args([
            "-m",
            "pip",
            "install",
            &format!("playwright=={PLAYWRIGHT_VERSION}"),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .await
        .map_err(|e| format!("Failed to install Playwright: {e}"))?;

    if !install.status.success() {
        let details = String::from_utf8_lossy(&install.stderr);
        return Err(format!("Playwright install failed: {details}"));
    }

    emit_progress(app, "playwright", 1.0, "Playwright installed");
    Ok(())
}

async fn ensure_ffmpeg(app: &AppHandle, platform: Platform) -> Result<(), String> {
    let ffmpeg = managed_ffmpeg();
    if command_works(&ffmpeg, &["-version"]) {
        emit_progress(app, "ffmpeg", 1.0, "FFmpeg ready");
        return Ok(());
    }

    emit_progress(app, "ffmpeg", 0.0, "Setting up FFmpeg...");
    let url = ffmpeg_download_url(platform);
    let downloads = cache_root().join("downloads");
    let archive_path = if matches!(platform, Platform::WindowsX64) {
        downloads.join("ffmpeg.zip")
    } else {
        downloads.join("ffmpeg.tar.xz")
    };
    download_file(app, url, &archive_path, "ffmpeg").await?;

    let extract_dir = cache_root().join("tmp").join("ffmpeg-extract");
    if extract_dir.exists() {
        let _ = fs::remove_dir_all(&extract_dir);
    }

    if matches!(platform, Platform::WindowsX64) {
        extract_zip(&archive_path, &extract_dir)?;
    } else {
        extract_tar_xz(&archive_path, &extract_dir)?;
    }

    let ffmpeg_src = find_file_recursive(&extract_dir, &bin_name("ffmpeg"))
        .ok_or_else(|| "ffmpeg binary not found in archive".to_string())?;
    let ffprobe_src = find_file_recursive(&extract_dir, &bin_name("ffprobe"))
        .ok_or_else(|| "ffprobe binary not found in archive".to_string())?;

    copy_binary(&ffmpeg_src, &managed_ffmpeg())?;
    copy_binary(&ffprobe_src, &managed_ffprobe())?;
    let _ = fs::remove_dir_all(&extract_dir);
    emit_progress(app, "ffmpeg", 1.0, "FFmpeg installed");
    Ok(())
}

async fn ensure_aria2(app: &AppHandle, platform: Platform) -> Result<(), String> {
    let aria2 = managed_aria2c();
    if command_works(&aria2, &["--version"]) {
        emit_progress(app, "aria2", 1.0, "aria2 ready");
        return Ok(());
    }

    emit_progress(app, "aria2", 0.0, "Setting up aria2...");
    match platform {
        Platform::WindowsX64 => {
            let url = format!(
                "https://github.com/aria2/aria2/releases/download/release-{ARIA2_WIN_VERSION}/aria2-{ARIA2_WIN_VERSION}-win-64bit-build1.zip"
            );
            let archive_path = cache_root().join("downloads").join("aria2.zip");
            download_file(app, &url, &archive_path, "aria2").await?;
            let extract_dir = cache_root().join("tmp").join("aria2-extract");
            if extract_dir.exists() {
                let _ = fs::remove_dir_all(&extract_dir);
            }
            extract_zip(&archive_path, &extract_dir)?;
            let source = find_file_recursive(&extract_dir, &bin_name("aria2c"))
                .ok_or_else(|| "aria2c.exe not found in archive".to_string())?;
            copy_binary(&source, &aria2)?;
        }
        Platform::LinuxX64 => {
            let url = format!(
                "https://deb.debian.org/debian/pool/main/a/aria2/aria2_{ARIA2_DEB_VERSION}_amd64.deb"
            );
            let archive_path = cache_root().join("downloads").join("aria2.deb");
            download_file(app, &url, &archive_path, "aria2").await?;
            extract_deb_binary(&archive_path, "aria2c", &aria2)?;
        }
        Platform::LinuxArm64 => {
            let url = format!(
                "https://deb.debian.org/debian/pool/main/a/aria2/aria2_{ARIA2_DEB_VERSION}_arm64.deb"
            );
            let archive_path = cache_root().join("downloads").join("aria2.deb");
            download_file(app, &url, &archive_path, "aria2").await?;
            extract_deb_binary(&archive_path, "aria2c", &aria2)?;
        }
        Platform::MacX64 | Platform::MacArm64 => {
            let client = reqwest::Client::new();
            let formula: serde_json::Value = client
                .get("https://formulae.brew.sh/api/formula/aria2.json")
                .send()
                .await
                .map_err(|e| format!("Failed to fetch Homebrew formula: {e}"))?
                .json()
                .await
                .map_err(|e| format!("Invalid Homebrew formula response: {e}"))?;

            let files = formula["bottle"]["stable"]["files"]
                .as_object()
                .ok_or_else(|| "Homebrew bottle metadata missing".to_string())?;

            let preferred_keys = if matches!(platform, Platform::MacArm64) {
                vec![
                    "arm64_tahoe",
                    "arm64_sequoia",
                    "arm64_sonoma",
                    "arm64_ventura",
                    "arm64_monterey",
                ]
            } else {
                vec![
                    "tahoe",
                    "sequoia",
                    "sonoma",
                    "ventura",
                    "monterey",
                    "big_sur",
                ]
            };

            let bottle_url = preferred_keys
                .iter()
                .find_map(|key| files.get(*key))
                .or_else(|| files.values().next())
                .and_then(|value| value.get("url"))
                .and_then(|value| value.as_str())
                .ok_or_else(|| "No Homebrew bottle URL found for aria2".to_string())?;

            let archive_path = cache_root().join("downloads").join("aria2-bottle.tar.gz");
            download_file(app, bottle_url, &archive_path, "aria2").await?;
            let extract_dir = cache_root().join("tmp").join("aria2-extract");
            if extract_dir.exists() {
                let _ = fs::remove_dir_all(&extract_dir);
            }
            extract_tar_gz(&archive_path, &extract_dir)?;
            let source = find_file_recursive(&extract_dir, "aria2c")
                .ok_or_else(|| "aria2c not found in Homebrew bottle".to_string())?;
            copy_binary(&source, &aria2)?;
        }
    }

    emit_progress(app, "aria2", 1.0, "aria2 installed");
    Ok(())
}

pub async fn ensure_all(app: &AppHandle) -> Result<Vec<DependencyStatus>, String> {
    let platform = Platform::detect()?;
    fs::create_dir_all(cache_root()).map_err(|e| format!("Failed to create cache dir: {e}"))?;
    fs::create_dir_all(bin_dir()).map_err(|e| format!("Failed to create bin dir: {e}"))?;

    emit_progress(app, "setup", 0.0, "Checking dependencies...");
    ensure_python(app, platform).await?;
    ensure_playwright(app).await?;
    ensure_ffmpeg(app, platform).await?;
    ensure_aria2(app, platform).await?;
    emit_progress(app, "setup", 1.0, "Dependencies ready");
    get_status()
}

pub fn get_status() -> Result<Vec<DependencyStatus>, String> {
    let python = resolve_python();
    let python_ready = command_works(&python, &["--version"])
        && std::process::Command::new(&python)
            .args(["-c", "import playwright"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false);

    let ffmpeg = resolve_ffmpeg();
    let ffmpeg_ready = command_works(&ffmpeg, &["-version"]);

    let aria2 = resolve_aria2c();
    let aria2_ready = command_works(&aria2, &["--version"]);

    let chrome = find_chrome_executable();
    let chrome_ready = chrome.is_some();

    Ok(vec![
        DependencyStatus {
            name: "python".into(),
            ready: python_ready,
            path: Some(python.display().to_string()),
            message: if python_ready {
                "Python and Playwright are ready".into()
            } else {
                "Python runtime or Playwright is missing".into()
            },
        },
        DependencyStatus {
            name: "ffmpeg".into(),
            ready: ffmpeg_ready,
            path: Some(ffmpeg.display().to_string()),
            message: if ffmpeg_ready {
                "FFmpeg is ready".into()
            } else {
                "FFmpeg is missing".into()
            },
        },
        DependencyStatus {
            name: "aria2".into(),
            ready: aria2_ready,
            path: Some(aria2.display().to_string()),
            message: if aria2_ready {
                "aria2 is ready".into()
            } else {
                "aria2 is missing".into()
            },
        },
        DependencyStatus {
            name: "chrome".into(),
            ready: chrome_ready,
            path: chrome.as_ref().map(|path| path.display().to_string()),
            message: if chrome_ready {
                "Google Chrome detected".into()
            } else {
                "Install Google Chrome and sign in to your Google account".into()
            },
        },
    ])
}
