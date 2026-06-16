use chrono::Utc;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

const MAX_LOG_BYTES: u64 = 10 * 1024 * 1024;

fn config_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("mediabridge")
}

fn log_path() -> PathBuf {
    config_dir().join("error.log")
}

fn write_line(level: &str, context: &str, message: &str, details: Option<&str>) {
    let _ = fs::create_dir_all(config_dir());

    if let Ok(meta) = fs::metadata(log_path()) {
        if meta.len() > MAX_LOG_BYTES {
            let _ = fs::write(&log_path(), "");
        }
    }

    static LOG_LOCK: Mutex<()> = Mutex::new(());
    let _guard = LOG_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());

    let timestamp = Utc::now().format("%Y-%m-%d %H:%M:%S%.3f");
    let mut file = match OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path())
    {
        Ok(file) => file,
        Err(_) => return,
    };

    let _ = writeln!(file, "[{timestamp}] [{level}] [{context}] {message}");
    if let Some(extra) = details {
        for line in extra.lines() {
            if !line.trim().is_empty() {
                let _ = writeln!(file, "  {line}");
            }
        }
    }
}

pub fn log_path_display() -> String {
    log_path().display().to_string()
}

pub fn init() {
    write_line(
        "INFO",
        "startup",
        &format!("Logger initialized at {}", log_path_display()),
        None,
    );
}

pub fn log_info(context: &str, message: &str) {
    write_line("INFO", context, message, None);
}

pub fn log_warn(context: &str, message: &str) {
    write_line("WARN", context, message, None);
}

pub fn log_error(context: &str, message: &str) {
    write_line("ERROR", context, message, None);
}

pub fn log_error_details(context: &str, message: &str, details: &str) {
    write_line("ERROR", context, message, Some(details));
}

/// Log the error and return the same message for `Err(...)`.
pub fn error(context: &str, message: impl Into<String>) -> String {
    let message = message.into();
    log_error(context, &message);
    message
}

/// Log error with extra details and return the message for `Err(...)`.
pub fn error_details(
    context: &str,
    message: impl Into<String>,
    details: impl AsRef<str>,
) -> String {
    let message = message.into();
    log_error_details(context, &message, details.as_ref());
    message
}
