use super::{get_settings, run_queued_download};
use crate::logger;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueueItem {
    pub id: String,
    pub url: String,
    pub file_id: String,
    pub profile_name: Option<String>,
    pub profile_path: Option<String>,
    pub audio_url: String,
    pub video_url: String,
    pub cookies: String,
    pub status: String,
    pub progress: f32,
    #[serde(default)]
    pub audio_progress: f32,
    #[serde(default)]
    pub video_progress: f32,
    pub message: String,
    pub created_at: String,
    pub completed_at: Option<String>,
    pub output_path: Option<String>,
    pub file_size: Option<String>,
    pub current_command: Option<String>,
    #[serde(default)]
    pub details_log: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppStats {
    pub downloaded_total: usize,
    pub queue_active: usize,
    pub queue_paused: bool,
}

#[derive(Clone)]
pub struct QueueState {
    inner: Arc<QueueStateInner>,
}

struct QueueStateInner {
    items: Mutex<Vec<QueueItem>>,
    history: Mutex<Vec<QueueItem>>,
    worker_running: Mutex<bool>,
    queue_paused: Mutex<bool>,
    active_item_id: Mutex<Option<String>>,
    cancel_flags: Mutex<HashMap<String, Arc<AtomicBool>>>,
}

impl Default for QueueState {
    fn default() -> Self {
        let (items, history) = load_persisted_data();
        Self {
            inner: Arc::new(QueueStateInner {
                items: Mutex::new(items),
                history: Mutex::new(history),
                worker_running: Mutex::new(false),
                queue_paused: Mutex::new(false),
                active_item_id: Mutex::new(None),
                cancel_flags: Mutex::new(HashMap::new()),
            }),
        }
    }
}

fn config_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("mediabridge")
}

fn queue_path() -> PathBuf {
    config_dir().join("queue.json")
}

fn history_path() -> PathBuf {
    config_dir().join("history.json")
}

fn load_persisted_data() -> (Vec<QueueItem>, Vec<QueueItem>) {
    let _ = fs::create_dir_all(config_dir());

    let queue = fs::read_to_string(queue_path())
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();

    let history = fs::read_to_string(history_path())
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();

    (queue, history)
}

fn save_queue(items: &[QueueItem]) -> Result<(), String> {
    let _ = fs::create_dir_all(config_dir());
    let raw = serde_json::to_string_pretty(items).map_err(|e| logger::error("persistence", e.to_string()))?;
    fs::write(queue_path(), raw).map_err(|e| logger::error("persistence", format!("Failed to save queue: {e}")))
}

fn save_history(items: &[QueueItem]) -> Result<(), String> {
    let _ = fs::create_dir_all(config_dir());
    let raw = serde_json::to_string_pretty(items).map_err(|e| logger::error("persistence", e.to_string()))?;
    fs::write(history_path(), raw).map_err(|e| logger::error("persistence", format!("Failed to save history: {e}")))
}

fn new_id() -> String {
    format!("{}", Utc::now().timestamp_nanos_opt().unwrap_or(0))
}

pub fn is_active_status(status: &str) -> bool {
    matches!(
        status,
        "queued" | "downloading" | "merging" | "analyzing" | "paused"
    )
}

fn is_stale_active_status(status: &str) -> bool {
    matches!(status, "downloading" | "merging" | "analyzing")
}

fn set_active_item(state: &QueueState, item_id: Option<&str>) {
    if let Ok(mut active) = state.inner.active_item_id.lock() {
        *active = item_id.map(str::to_string);
    }
}

fn active_item_id(state: &QueueState) -> Option<String> {
    state
        .inner
        .active_item_id
        .lock()
        .ok()
        .and_then(|active| active.clone())
}

fn is_live_download(state: &QueueState, item_id: &str) -> bool {
    active_item_id(state).as_deref() == Some(item_id)
}

fn recover_stale_queue_items(state: &QueueState) -> Result<bool, String> {
    let mut items = state.inner.items.lock().map_err(|e| e.to_string())?;
    let mut changed = false;

    for item in items.iter_mut() {
        if is_stale_active_status(&item.status) {
            item.status = "queued".to_string();
            item.message = "Queued (resuming after restart)".to_string();
            item.current_command = None;
            changed = true;
        }
    }

    if changed {
        save_queue(&items)?;
        logger::log_info("queue", "Recovered stale queue items after restart");
    }

    Ok(changed)
}

fn emit_queue_updated(app: &AppHandle, items: &[QueueItem]) -> Result<(), String> {
    app.emit("queue-updated", items.to_vec())
        .map_err(|e| e.to_string())
}

fn emit_history_updated(app: &AppHandle, items: &[QueueItem]) -> Result<(), String> {
    app.emit("history-updated", items.to_vec())
        .map_err(|e| e.to_string())
}

fn emit_stats_updated(app: &AppHandle, state: &QueueState) -> Result<(), String> {
    app.emit("stats-updated", get_app_stats(state)?)
        .map_err(|e| e.to_string())
}

fn update_item<F>(state: &QueueState, id: &str, update: F) -> Result<QueueItem, String>
where
    F: FnOnce(&mut QueueItem),
{
    let mut items = state.inner.items.lock().map_err(|e| e.to_string())?;
    let item = items
        .iter_mut()
        .find(|item| item.id == id)
        .ok_or_else(|| format!("Queue item not found: {}", id))?;
    update(item);
    let updated = item.clone();
    save_queue(&items)?;
    Ok(updated)
}

pub fn compute_download_total(audio_progress: f32, video_progress: f32) -> f32 {
    (5.0 + (audio_progress / 100.0) * 40.0 + (video_progress / 100.0) * 35.0).min(85.0)
}

pub fn publish_download_update(
    state: &QueueState,
    app: &AppHandle,
    item_id: &str,
    message: &str,
    status: Option<&str>,
    current_command: Option<&str>,
    log_line: Option<&str>,
    overall_progress: Option<f32>,
    audio_progress: Option<f32>,
    video_progress: Option<f32>,
) -> Result<(), String> {
    let payload = update_item(state, item_id, |entry| {
        if let Some(audio) = audio_progress {
            entry.audio_progress = audio.clamp(0.0, 100.0);
        }
        if let Some(video) = video_progress {
            entry.video_progress = video.clamp(0.0, 100.0);
        }
        entry.progress = overall_progress.unwrap_or_else(|| {
            compute_download_total(entry.audio_progress, entry.video_progress)
        });
        entry.message = message.to_string();
        if let Some(next_status) = status {
            entry.status = next_status.to_string();
        }
        if let Some(command) = current_command {
            entry.current_command = Some(command.to_string());
        }
        if let Some(line) = log_line {
            if !entry.details_log.is_empty() {
                entry.details_log.push('\n');
            }
            entry.details_log.push_str(line);
            trim_details_log(&mut entry.details_log);
        }
    })?;

    let _ = app.emit(
        "download-progress",
        super::QueueDownloadProgress {
            item_id: item_id.to_string(),
            progress: payload.progress,
            audio_progress: payload.audio_progress,
            video_progress: payload.video_progress,
            message: message.to_string(),
            status: status.map(str::to_string),
            current_command: current_command.map(str::to_string),
            log_line: log_line.map(str::to_string),
            details_log: payload.details_log.clone(),
        },
    );

    Ok(())
}

fn trim_details_log(details: &mut String) {
    const MAX_LINES: usize = 200;
    let lines: Vec<&str> = details.lines().collect();
    if lines.len() > MAX_LINES {
        *details = lines[lines.len() - MAX_LINES..].join("\n");
    }
}

pub fn get_queue_items(state: &QueueState) -> Result<Vec<QueueItem>, String> {
    let items = state.inner.items.lock().map_err(|e| e.to_string())?;
    Ok(items.clone())
}

pub fn get_history_items(state: &QueueState) -> Result<Vec<QueueItem>, String> {
    let items = state.inner.history.lock().map_err(|e| e.to_string())?;
    Ok(items.clone())
}

pub fn get_app_stats(state: &QueueState) -> Result<AppStats, String> {
    let items = state.inner.items.lock().map_err(|e| e.to_string())?;
    let history = state.inner.history.lock().map_err(|e| e.to_string())?;
    let paused = state
        .inner
        .queue_paused
        .lock()
        .map_err(|e| e.to_string())?;

    let downloaded_total = history
        .iter()
        .filter(|item| item.status == "completed")
        .count();
    let queue_active = items.iter().filter(|item| is_active_status(&item.status)).count();

    Ok(AppStats {
        downloaded_total,
        queue_active,
        queue_paused: *paused,
    })
}

fn append_to_history(state: &QueueState, item: QueueItem) -> Result<(), String> {
    let mut history = state.inner.history.lock().map_err(|e| e.to_string())?;
    if !history.iter().any(|entry| entry.id == item.id) {
        history.insert(0, item);
    }
    const MAX_HISTORY: usize = 500;
    history.truncate(MAX_HISTORY);
    save_history(&history)
}

fn remove_item_from_queue(state: &QueueState, item_id: &str) -> Result<(), String> {
    let mut items = state.inner.items.lock().map_err(|e| e.to_string())?;
    let original_len = items.len();
    items.retain(|item| item.id != item_id);
    if items.len() == original_len {
        return Err(format!("Queue item not found: {}", item_id));
    }
    save_queue(&items)
}

fn archive_queue_item<F>(state: &QueueState, item_id: &str, update: F) -> Result<(), String>
where
    F: FnOnce(&mut QueueItem),
{
    let snapshot = update_item(state, item_id, update)?;
    let _ = append_to_history(state, snapshot)?;
    let _ = remove_item_from_queue(state, item_id)?;
    Ok(())
}

fn migrate_finished_queue_items(state: &QueueState) -> Result<(), String> {
    let archived = {
        let mut items = state.inner.items.lock().map_err(|e| e.to_string())?;
        let mut finished = Vec::new();
        items.retain(|item| {
            if matches!(
                item.status.as_str(),
                "completed" | "error" | "cancelled"
            ) {
                finished.push(item.clone());
                false
            } else {
                true
            }
        });
        if finished.is_empty() {
            return Ok(());
        }
        save_queue(&items)?;
        finished
    };

    for item in archived {
        let _ = append_to_history(state, item);
    }

    Ok(())
}

pub fn register_cancel_flag(state: &QueueState, item_id: &str) -> Arc<AtomicBool> {
    let flag = Arc::new(AtomicBool::new(false));
    if let Ok(mut flags) = state.inner.cancel_flags.lock() {
        flags.insert(item_id.to_string(), flag.clone());
    }
    flag
}

pub fn unregister_cancel_flag(state: &QueueState, item_id: &str) {
    if let Ok(mut flags) = state.inner.cancel_flags.lock() {
        flags.remove(item_id);
    }
}

pub fn is_cancelled(state: &QueueState, item_id: &str) -> bool {
    state
        .inner
        .cancel_flags
        .lock()
        .ok()
        .and_then(|flags| flags.get(item_id).map(|flag| flag.load(Ordering::Relaxed)))
        .unwrap_or(false)
}

pub fn add_item(
    state: &QueueState,
    app: &AppHandle,
    url: String,
    file_id: String,
    profile_name: Option<String>,
    profile_path: Option<String>,
    audio_url: String,
    video_url: String,
    cookies: String,
) -> Result<QueueItem, String> {
    let item = QueueItem {
        id: new_id(),
        url,
        file_id,
        profile_name,
        profile_path,
        audio_url,
        video_url,
        cookies,
        status: "queued".to_string(),
        progress: 0.0,
        audio_progress: 0.0,
        video_progress: 0.0,
        message: "Queued".to_string(),
        created_at: Utc::now().to_rfc3339(),
        completed_at: None,
        output_path: None,
        file_size: None,
        current_command: None,
        details_log: String::new(),
    };

    let snapshot = {
        let mut items = state.inner.items.lock().map_err(|e| e.to_string())?;
        items.push(item.clone());
        save_queue(&items)?;
        items.clone()
    };
    emit_queue_updated(app, &snapshot)?;
    emit_stats_updated(app, state)?;

    spawn_queue_worker(app.clone(), state.clone());
    Ok(item)
}

pub fn remove_item(state: &QueueState, app: &AppHandle, id: String) -> Result<(), String> {
    if let Ok(items) = get_queue_items(state) {
        if let Some(item) = items.iter().find(|entry| entry.id == id) {
            if item.status == "downloading" || item.status == "merging" {
                cancel_item(state, app, id.clone())?;
            }
        }
    }

    let snapshot = {
        let mut items = state.inner.items.lock().map_err(|e| e.to_string())?;
        let original_len = items.len();
        items.retain(|item| item.id != id);
        if items.len() == original_len {
            return Err(format!("Queue item not found: {}", id));
        }
        save_queue(&items)?;
        items.clone()
    };
    emit_queue_updated(app, &snapshot)?;
    emit_stats_updated(app, state)
}

pub fn cancel_item(state: &QueueState, app: &AppHandle, id: String) -> Result<(), String> {
    let live_download = is_live_download(state, &id);

    if live_download {
        if let Ok(flags) = state.inner.cancel_flags.lock() {
            if let Some(flag) = flags.get(&id) {
                flag.store(true, Ordering::Relaxed);
            }
        }
    }

    let _ = update_item(state, &id, |entry| {
        if live_download && (entry.status == "downloading" || entry.status == "merging") {
            entry.message = "Cancelling...".to_string();
        } else if matches!(
            entry.status.as_str(),
            "queued" | "paused" | "downloading" | "merging" | "analyzing"
        ) {
            entry.status = "cancelled".to_string();
            entry.message = "Cancelled".to_string();
            entry.completed_at = Some(Utc::now().to_rfc3339());
            entry.current_command = None;
        }
    });

    if let Ok(items) = get_queue_items(state) {
        emit_queue_updated(app, &items)?;
        emit_stats_updated(app, state)?;
    }

    Ok(())
}

pub fn pause_item(state: &QueueState, app: &AppHandle, id: String) -> Result<(), String> {
    update_item(state, &id, |entry| {
        if entry.status == "queued" {
            entry.status = "paused".to_string();
            entry.message = "Paused".to_string();
        }
    })?;

    if let Ok(items) = get_queue_items(state) {
        emit_queue_updated(app, &items)?;
        emit_stats_updated(app, state)?;
    }
    Ok(())
}

pub fn resume_item(state: &QueueState, app: &AppHandle, id: String) -> Result<(), String> {
    update_item(state, &id, |entry| {
        if entry.status == "paused" {
            entry.status = "queued".to_string();
            entry.message = "Queued".to_string();
        }
    })?;

    if let Ok(items) = get_queue_items(state) {
        emit_queue_updated(app, &items)?;
        emit_stats_updated(app, state)?;
    }

    spawn_queue_worker(app.clone(), state.clone());
    Ok(())
}

pub fn pause_queue(state: &QueueState, app: &AppHandle) -> Result<(), String> {
    {
        let mut paused = state.inner.queue_paused.lock().map_err(|e| e.to_string())?;
        *paused = true;
    }
    emit_stats_updated(app, state)
}

pub fn resume_queue(state: &QueueState, app: &AppHandle) -> Result<(), String> {
    {
        let mut paused = state.inner.queue_paused.lock().map_err(|e| e.to_string())?;
        *paused = false;
    }
    emit_stats_updated(app, state)?;
    spawn_queue_worker(app.clone(), state.clone());
    Ok(())
}

pub fn clear_completed(state: &QueueState, app: &AppHandle) -> Result<(), String> {
    let active_id = active_item_id(state);
    let snapshot = {
        let mut items = state.inner.items.lock().map_err(|e| e.to_string())?;
        items.retain(|item| {
            match item.status.as_str() {
                "queued" | "paused" => true,
                "downloading" | "merging" | "analyzing" => {
                    active_id.as_deref() == Some(item.id.as_str())
                }
                _ => false,
            }
        });
        save_queue(&items)?;
        items.clone()
    };
    emit_queue_updated(app, &snapshot)?;
    emit_stats_updated(app, state)
}

pub fn delete_history_item(state: &QueueState, app: &AppHandle, id: String) -> Result<(), String> {
    let snapshot = {
        let mut history = state.inner.history.lock().map_err(|e| e.to_string())?;
        let original_len = history.len();
        history.retain(|item| item.id != id);
        if history.len() == original_len {
            return Err(format!("History item not found: {}", id));
        }
        save_history(&history)?;
        history.clone()
    };
    emit_history_updated(app, &snapshot)?;
    emit_stats_updated(app, state)
}

pub fn retry_history_item(state: &QueueState, app: &AppHandle, id: String) -> Result<QueueItem, String> {
    let item = {
        let history = state.inner.history.lock().map_err(|e| e.to_string())?;
        history
            .iter()
            .find(|entry| entry.id == id)
            .cloned()
            .ok_or_else(|| format!("History item not found: {id}"))?
    };

    if item.status != "error" && item.status != "cancelled" {
        return Err("Only failed or cancelled downloads can be retried".into());
    }

    add_item(
        state,
        app,
        item.url,
        item.file_id,
        item.profile_name,
        item.profile_path,
        item.audio_url,
        item.video_url,
        item.cookies,
    )
}

pub fn open_downloads_folder() -> Result<(), String> {
    let download_dir = get_settings()?.download_dir;
    std::process::Command::new("xdg-open")
        .arg(&download_dir)
        .spawn()
        .map_err(|e| {
            logger::error(
                "open_downloads_folder",
                format!("Failed to open downloads folder {download_dir}: {e}"),
            )
        })?;
    Ok(())
}

pub fn initialize_queue(state: &QueueState, app: &AppHandle) {
    let _ = recover_stale_queue_items(state);
    let _ = migrate_finished_queue_items(state);

    if let Ok(items) = get_queue_items(state) {
        let _ = emit_queue_updated(app, &items);
    }
    if let Ok(history) = get_history_items(state) {
        let _ = emit_history_updated(app, &history);
    }
    let _ = emit_stats_updated(app, state);
    spawn_queue_worker(app.clone(), state.clone());
}

fn spawn_queue_worker(app: AppHandle, state: QueueState) {
    let mut running = match state.inner.worker_running.lock() {
        Ok(guard) => guard,
        Err(_) => return,
    };

    if *running {
        return;
    }

    *running = true;
    drop(running);

    tauri::async_runtime::spawn(async move {
        loop {
            if is_queue_paused(&state) {
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                continue;
            }

            let next_item = {
                let items = match state.inner.items.lock() {
                    Ok(items) => items,
                    Err(_) => break,
                };

                items
                    .iter()
                    .find(|item| item.status == "queued")
                    .cloned()
            };

            let Some(item) = next_item else {
                break;
            };

            let item_id = item.id.clone();
            let file_id = item.file_id.clone();
            let cancel_flag = register_cancel_flag(&state, &item_id);
            set_active_item(&state, Some(&item_id));

            let _ = update_item(&state, &item_id, |entry| {
                entry.status = "downloading".to_string();
                entry.message = "Starting download...".to_string();
                entry.progress = 1.0;
            });
            if let Ok(items) = get_queue_items(&state) {
                let _ = emit_queue_updated(&app, &items);
                let _ = emit_stats_updated(&app, &state);
            }

            let result = run_queued_download(
                app.clone(),
                &state,
                item_id.clone(),
                item.audio_url,
                item.video_url,
                file_id.clone(),
                item.cookies.clone(),
                item.url.clone(),
                cancel_flag.clone(),
            )
            .await;

            unregister_cancel_flag(&state, &item_id);
            set_active_item(&state, None);

            let cancelled = cancel_flag.load(Ordering::Relaxed)
                || matches!(result.as_ref(), Err(message) if message.to_lowercase().contains("cancelled"));

            if cancelled {
                let _ = archive_queue_item(&state, &item_id, |entry| {
                    entry.status = "cancelled".to_string();
                    entry.message = "Cancelled".to_string();
                    entry.completed_at = Some(Utc::now().to_rfc3339());
                });
            } else {
                match result {
                    Ok(output_path) => {
                        let file_size = std::fs::metadata(&output_path)
                            .ok()
                            .map(|meta| format_bytes(meta.len()));

                        let _ = archive_queue_item(&state, &item_id, |entry| {
                            entry.status = "completed".to_string();
                            entry.progress = 100.0;
                            entry.message = "Download complete".to_string();
                            entry.completed_at = Some(Utc::now().to_rfc3339());
                            entry.output_path = Some(output_path);
                            entry.file_size = file_size;
                        });
                    }
                    Err(error) => {
                        logger::log_error_details(
                            "queue_worker",
                            &format!("Download failed for item {} ({})", item_id, file_id),
                            &error,
                        );
                        let _ = archive_queue_item(&state, &item_id, |entry| {
                            entry.status = "error".to_string();
                            entry.message = error;
                            entry.completed_at = Some(Utc::now().to_rfc3339());
                        });
                    }
                }
            }

            if let Ok(items) = get_queue_items(&state) {
                let _ = emit_queue_updated(&app, &items);
            }
            if let Ok(history) = get_history_items(&state) {
                let _ = emit_history_updated(&app, &history);
            }
            let _ = emit_stats_updated(&app, &state);
        }

        if let Ok(mut running) = state.inner.worker_running.lock() {
            *running = false;
        }
    });
}

fn is_queue_paused(state: &QueueState) -> bool {
    state
        .inner
        .queue_paused
        .lock()
        .map(|paused| *paused)
        .unwrap_or(false)
}

fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut size = bytes as f64;
    let mut unit = 0;

    while size >= 1024.0 && unit < UNITS.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }

    if unit == 0 {
        format!("{} {}", bytes, UNITS[unit])
    } else {
        format!("{:.1} {}", size, UNITS[unit])
    }
}
