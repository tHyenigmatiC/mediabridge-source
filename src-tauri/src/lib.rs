mod commands;
mod deps;
mod logger;
mod media_tools;

use commands::queue::QueueState;
use tauri::Manager;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .manage(QueueState::default())
        .setup(|app| {
            logger::init();
            media_tools::init();
            let state = app.state::<QueueState>();
            commands::queue::initialize_queue(&state, app.handle());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            detect_profiles,
            media_probe,
            download_video,
            app_settings,
            save_app_settings,
            get_dependency_status,
            ensure_dependencies,
            get_queue,
            get_history,
            get_app_stats,
            add_to_queue,
            remove_from_queue,
            cancel_queue_item,
            pause_queue_item,
            resume_queue_item,
            pause_queue,
            resume_queue,
            clear_completed,
            delete_history_item,
            retry_history_item,
            open_downloads_folder,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

#[tauri::command]
fn get_dependency_status() -> Result<Vec<deps::DependencyStatus>, String> {
    deps::get_status()
}

#[tauri::command]
async fn ensure_dependencies(app: tauri::AppHandle) -> Result<Vec<deps::DependencyStatus>, String> {
    let result = deps::ensure_all(&app).await;
    media_tools::refresh();
    result
}

#[tauri::command]
async fn detect_profiles() -> Result<Vec<commands::ChromeProfile>, String> {
    commands::detect_profiles().await
}

#[tauri::command]
async fn media_probe(
    drive_url: String,
    profile_path: String,
    app: tauri::AppHandle,
) -> Result<commands::StreamUrls, String> {
    commands::media_probe(drive_url, profile_path, app).await
}

#[tauri::command]
async fn download_video(
    audio_url: String,
    video_url: String,
    file_id: String,
    cookies: String,
    app: tauri::AppHandle,
) -> Result<String, String> {
    commands::download_video(audio_url, video_url, file_id, cookies, app).await
}

#[tauri::command]
async fn app_settings() -> Result<commands::AppSettings, String> {
    commands::get_settings()
}

#[tauri::command]
fn save_app_settings(settings: commands::AppSettings) -> Result<commands::AppSettings, String> {
    commands::save_settings(settings)
}

#[tauri::command]
fn get_queue(state: tauri::State<QueueState>) -> Result<Vec<commands::queue::QueueItem>, String> {
    commands::queue::get_queue_items(&state)
}

#[tauri::command]
fn get_history(state: tauri::State<QueueState>) -> Result<Vec<commands::queue::QueueItem>, String> {
    commands::queue::get_history_items(&state)
}

#[tauri::command]
fn get_app_stats(state: tauri::State<QueueState>) -> Result<commands::queue::AppStats, String> {
    commands::queue::get_app_stats(&state)
}

#[tauri::command]
fn add_to_queue(
    url: String,
    file_id: Option<String>,
    profile_name: Option<String>,
    profile_path: Option<String>,
    audio_url: String,
    video_url: String,
    cookies: Option<String>,
    state: tauri::State<QueueState>,
    app: tauri::AppHandle,
) -> Result<commands::queue::QueueItem, String> {
    let file_id = file_id.unwrap_or_else(|| "unknown".to_string());
    commands::queue::add_item(
        &state,
        &app,
        url.clone(),
        file_id,
        profile_name,
        profile_path,
        audio_url,
        video_url,
        cookies.unwrap_or_default(),
    )
}

#[tauri::command]
fn remove_from_queue(
    id: String,
    state: tauri::State<QueueState>,
    app: tauri::AppHandle,
) -> Result<(), String> {
    commands::queue::remove_item(&state, &app, id)
}

#[tauri::command]
fn cancel_queue_item(
    id: String,
    state: tauri::State<QueueState>,
    app: tauri::AppHandle,
) -> Result<(), String> {
    commands::queue::cancel_item(&state, &app, id)
}

#[tauri::command]
fn pause_queue_item(
    id: String,
    state: tauri::State<QueueState>,
    app: tauri::AppHandle,
) -> Result<(), String> {
    commands::queue::pause_item(&state, &app, id)
}

#[tauri::command]
fn resume_queue_item(
    id: String,
    state: tauri::State<QueueState>,
    app: tauri::AppHandle,
) -> Result<(), String> {
    commands::queue::resume_item(&state, &app, id)
}

#[tauri::command]
fn pause_queue(state: tauri::State<QueueState>, app: tauri::AppHandle) -> Result<(), String> {
    commands::queue::pause_queue(&state, &app)
}

#[tauri::command]
fn resume_queue(state: tauri::State<QueueState>, app: tauri::AppHandle) -> Result<(), String> {
    commands::queue::resume_queue(&state, &app)
}

#[tauri::command]
fn clear_completed(state: tauri::State<QueueState>, app: tauri::AppHandle) -> Result<(), String> {
    commands::queue::clear_completed(&state, &app)
}

#[tauri::command]
fn delete_history_item(
    id: String,
    state: tauri::State<QueueState>,
    app: tauri::AppHandle,
) -> Result<(), String> {
    commands::queue::delete_history_item(&state, &app, id)
}

#[tauri::command]
fn retry_history_item(
    id: String,
    state: tauri::State<QueueState>,
    app: tauri::AppHandle,
) -> Result<commands::queue::QueueItem, String> {
    commands::queue::retry_history_item(&state, &app, id)
}

#[tauri::command]
fn open_downloads_folder() -> Result<(), String> {
    commands::queue::open_downloads_folder()
}
