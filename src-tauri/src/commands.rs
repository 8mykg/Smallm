use crate::config::{
    normalize_optional_path, AppConfig, BubbleSize, InferenceMode, StoragePaths, ThemeMode,
};
use crate::conversation::{ChatMessage, ConversationStore};
use crate::inference::{InferenceManager, InferenceRequest, InferenceStage};
use crate::prompt::build_chat_messages;
use serde::{Deserialize, Serialize};
use std::fs;
use std::process::Command;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, State};
use tauri_plugin_dialog::DialogExt;

/// アプリ全体で共有する状態
pub struct AppState {
    pub storage: StoragePaths,
    pub config: Mutex<AppConfig>,
    pub conversation: Mutex<ConversationStore>,
    pub session_generation: Mutex<u64>,
    pub inference: Arc<InferenceManager>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AppStatePayload {
    pub config: AppConfig,
    pub messages: Vec<ChatMessage>,
    pub window_limit: usize,
    pub data_dir: String,
    pub models_dir: String,
    pub server_status: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct TurnResponsePayload {
    pub user_message: ChatMessage,
    pub assistant_message: Option<ChatMessage>,
    pub bubbles: Vec<String>,
    pub used_fallback: bool,
    pub warnings: Vec<String>,
    pub mode: InferenceMode,
    pub server_status: String,
    pub discarded: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpdateSettingsPayload {
    pub mode: InferenceMode,
    pub model_path: Option<String>,
    pub server_binary_path: Option<String>,
    pub theme: Option<ThemeMode>,
    pub bubble_size: Option<BubbleSize>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpdateUiPreferencesPayload {
    pub theme: ThemeMode,
    pub bubble_size: BubbleSize,
}

#[tauri::command]
pub fn get_app_state(state: State<'_, AppState>) -> Result<AppStatePayload, String> {
    let config = state
        .config
        .lock()
        .map_err(|_| "設定状態の取得に失敗しました".to_string())?
        .clone();
    let (messages, window_limit) = {
        let conv = state
            .conversation
            .lock()
            .map_err(|_| "会話状態の取得に失敗しました".to_string())?;
        (conv.messages().to_vec(), conv.window_limit())
    };

    Ok(AppStatePayload {
        config,
        messages,
        window_limit,
        data_dir: state.storage.data_dir.display().to_string(),
        models_dir: state.storage.models_dir.display().to_string(),
        server_status: state.inference.local_server_status(),
    })
}

#[derive(Debug, Clone, Serialize)]
pub struct InferenceStageEventPayload {
    pub stage: InferenceStage,
}

#[tauri::command]
pub async fn send_user_turn(
    messages: Vec<String>,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<TurnResponsePayload, String> {
    let config = state
        .config
        .lock()
        .map_err(|_| "設定状態の取得に失敗しました".to_string())?
        .clone();

    // 1. 連投デバウンスされたユーザー発言を 1 ターンとして履歴に追加し、スナップショットを作る
    let (session_gen, user_message, prompt_messages) = {
        let gen_val = *state
            .session_generation
            .lock()
            .map_err(|_| "セッション世代の取得に失敗しました".to_string())?;

        let mut conv = state
            .conversation
            .lock()
            .map_err(|_| "会話状態の取得に失敗しました".to_string())?;

        let user_msg = conv
            .push_user_turn(messages)
            .ok_or_else(|| "空のメッセージは送信できません".to_string())?;

        let _ = conv.save_to_file(&state.storage.conversation_file);
        let built = build_chat_messages(conv.messages());
        (gen_val, user_msg, built)
    };

    // 2. 現在の推論バックエンド（dummy / local）で推論＋バリデーションを実行
    let request = InferenceRequest {
        messages: prompt_messages,
        latest_user_text: user_message.text.clone(),
        config,
    };

    let app_for_stage = app.clone();
    let outcome = state
        .inference
        .infer_turn(&request, move |stage| {
            let _ = app_for_stage.emit("inference-stage", InferenceStageEventPayload { stage });
        })
        .await?;

    // 3. 推論中に会話リセットが押されていなければ、AI応答を履歴に反映・保存する
    let current_gen = *state
        .session_generation
        .lock()
        .map_err(|_| "セッション世代の取得に失敗しました".to_string())?;

    if current_gen != session_gen {
        return Ok(TurnResponsePayload {
            user_message,
            assistant_message: None,
            bubbles: Vec::new(),
            used_fallback: false,
            warnings: Vec::new(),
            mode: outcome.mode,
            server_status: state.inference.local_server_status(),
            discarded: true,
        });
    }

    let assistant_message = {
        let mut conv = state
            .conversation
            .lock()
            .map_err(|_| "会話状態の取得に失敗しました".to_string())?;
        let msg = conv.push_assistant_turn(outcome.validation.bubbles.clone());
        let _ = conv.save_to_file(&state.storage.conversation_file);
        msg
    };

    Ok(TurnResponsePayload {
        user_message,
        assistant_message: Some(assistant_message),
        bubbles: outcome.validation.bubbles,
        used_fallback: outcome.validation.used_fallback,
        warnings: outcome.validation.warnings,
        mode: outcome.mode,
        server_status: state.inference.local_server_status(),
        discarded: false,
    })
}

#[tauri::command]
pub fn reset_conversation(state: State<'_, AppState>) -> Result<AppStatePayload, String> {
    {
        let mut gen_val = state
            .session_generation
            .lock()
            .map_err(|_| "セッション世代の更新に失敗しました".to_string())?;
        *gen_val = gen_val.saturating_add(1);
    }

    {
        let mut conv = state
            .conversation
            .lock()
            .map_err(|_| "会話状態の取得に失敗しました".to_string())?;
        conv.reset();
        conv.save_to_file(&state.storage.conversation_file)?;
    }

    get_app_state(state)
}

#[tauri::command]
pub fn update_settings(
    payload: UpdateSettingsPayload,
    state: State<'_, AppState>,
) -> Result<AppStatePayload, String> {
    let should_stop_server = {
        let mut cfg = state
            .config
            .lock()
            .map_err(|_| "設定状態の更新に失敗しました".to_string())?;

        let new_model = normalize_optional_path(payload.model_path);
        let new_binary = normalize_optional_path(payload.server_binary_path);

        let inference_changed = cfg.mode != payload.mode
            || cfg.model_path != new_model
            || cfg.server_binary_path != new_binary;

        cfg.mode = payload.mode;
        cfg.model_path = new_model;
        cfg.server_binary_path = new_binary;
        if let Some(theme) = payload.theme {
            cfg.theme = theme;
        }
        if let Some(bubble_size) = payload.bubble_size {
            cfg.bubble_size = bubble_size;
        }
        state.storage.save_config(&cfg)?;

        inference_changed || cfg.mode == InferenceMode::Dummy
    };

    // 推論モード切替・モデル変更時のみ古い llama-server 子プロセスを停止する（UI設定変更では止めない）
    if should_stop_server {
        state.inference.shutdown_blocking();
    }

    get_app_state(state)
}

#[tauri::command]
pub fn update_ui_preferences(
    payload: UpdateUiPreferencesPayload,
    state: State<'_, AppState>,
) -> Result<AppStatePayload, String> {
    {
        let mut cfg = state
            .config
            .lock()
            .map_err(|_| "UI設定の更新に失敗しました".to_string())?;
        cfg.theme = payload.theme;
        cfg.bubble_size = payload.bubble_size;
        state.storage.save_config(&cfg)?;
    }
    get_app_state(state)
}

#[tauri::command]
pub async fn pick_local_file(
    kind: String,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Option<String>, String> {
    let mut dialog = app.dialog().file();

    match kind.as_str() {
        "model" => {
            dialog = dialog
                .set_title("ローカルの GGUF モデルファイルを選択")
                .add_filter("GGUF Model", &["gguf"]);
            if state.storage.models_dir.is_dir() {
                dialog = dialog.set_directory(&state.storage.models_dir);
            }
        }
        "server" => {
            dialog = dialog.set_title("llama-server 実行ファイルを選択");
            if state.storage.bin_dir.is_dir() {
                dialog = dialog.set_directory(&state.storage.bin_dir);
            }
        }
        _ => {
            return Err("不正なファイル種別が指定されました".to_string());
        }
    }

    let (tx, rx) = tokio::sync::oneshot::channel();
    dialog.pick_file(move |file_path| {
        let resolved = file_path.and_then(|fp| fp.into_path().ok()).map(|p| p.display().to_string());
        let _ = tx.send(resolved);
    });

    rx.await
        .map_err(|_| "ファイル選択ダイアログの結果取得に失敗しました".to_string())
}

/// OS標準ユーザーデータ領域の固定サブフォルダ（models / bin / data）を OS のファイラーで開く
/// 外部通信なし・固定パス限定のため安全にローカル配置の導線を提供できる
#[tauri::command]
pub fn open_data_folder(kind: String, state: State<'_, AppState>) -> Result<(), String> {
    let target = match kind.as_str() {
        "models" => &state.storage.models_dir,
        "bin" => &state.storage.bin_dir,
        "data" => &state.storage.data_dir,
        _ => return Err("開けるフォルダ種別は models / bin / data のみです".to_string()),
    };

    fs::create_dir_all(target)
        .map_err(|e| format!("フォルダの準備に失敗しました ({}): {e}", target.display()))?;

    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = Command::new("open");
        c.arg(target);
        c
    };

    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = Command::new("explorer");
        c.arg(target);
        c
    };

    #[cfg(all(unix, not(target_os = "macos")))]
    let mut cmd = {
        let mut c = Command::new("xdg-open");
        c.arg(target);
        c
    };

    cmd.spawn()
        .map_err(|e| format!("フォルダを開けませんでした ({}): {e}", target.display()))?;
    Ok(())
}
