mod commands;
mod config;
mod conversation;
mod inference;
mod prompt;
mod validator;

use commands::AppState;
use config::StoragePaths;
use conversation::{ConversationStore, DEFAULT_WINDOW_LIMIT};
use inference::InferenceManager;
use std::sync::{Arc, Mutex};
use tauri::{Manager, RunEvent, WindowEvent};

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let app_data_dir = app.path().app_data_dir().map_err(|e| {
                format!("OS標準ユーザーデータ領域の取得に失敗しました: {e}")
            })?;

            let storage = StoragePaths::init(app_data_dir)?;
            let config = storage.load_config();
            let conversation =
                ConversationStore::load_or_new(&storage.conversation_file, DEFAULT_WINDOW_LIMIT);
            let inference = Arc::new(InferenceManager::new(storage.bin_dir.clone())?);

            app.manage(AppState {
                storage,
                config: Mutex::new(config),
                conversation: Mutex::new(conversation),
                session_generation: Mutex::new(1),
                inference,
            });

            Ok(())
        })
        .on_window_event(|window, event| {
            // メインウィンドウ破棄時にも推論子プロセスを確実に停止する（絶対条件 4）
            if matches!(event, WindowEvent::Destroyed) {
                if let Some(state) = window.app_handle().try_state::<AppState>() {
                    state.inference.shutdown_blocking();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_app_state,
            commands::send_user_turn,
            commands::reset_conversation,
            commands::update_settings,
            commands::update_ui_preferences,
            commands::pick_local_file,
            commands::open_data_folder,
        ])
        .build(tauri::generate_context!())
        .expect("Smallm のアプリケーション構築に失敗しました");

    app.run(|app_handle, event| {
        if matches!(event, RunEvent::ExitRequested { .. } | RunEvent::Exit) {
            if let Some(state) = app_handle.try_state::<AppState>() {
                state.inference.shutdown_blocking();
            }
        }
    });
}
