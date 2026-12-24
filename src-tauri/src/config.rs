use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

/// 推論モード（dummy / local の2モードを切替可能）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum InferenceMode {
    #[default]
    Dummy,
    Local,
}

/// UI テーマ設定（OS追従 / ライト / ダーク）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

/// 吹き出し・トーク列の表示サイズ設定
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum BubbleSize {
    Compact,
    #[default]
    Medium,
    Large,
}

/// ユーザーデータ領域に保存するアプリ設定
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub mode: InferenceMode,
    pub model_path: Option<String>,
    pub server_binary_path: Option<String>,
    pub context_size: u32,
    pub gpu_layers: Option<i32>,
    pub theme: ThemeMode,
    pub bubble_size: BubbleSize,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            mode: InferenceMode::Dummy,
            model_path: None,
            server_binary_path: None,
            context_size: 2048,
            gpu_layers: None,
            theme: ThemeMode::System,
            bubble_size: BubbleSize::Medium,
        }
    }
}

/// OS標準ユーザーデータ領域配下のパス一覧
/// - macOS: ~/Library/Application Support/com.smallm.app/
/// - Windows: %APPDATA%\com.smallm.app\
#[derive(Debug, Clone)]
pub struct StoragePaths {
    pub data_dir: PathBuf,
    pub config_file: PathBuf,
    pub models_dir: PathBuf,
    pub bin_dir: PathBuf,
    pub conversation_file: PathBuf,
}

impl StoragePaths {
    pub fn init(data_dir: PathBuf) -> Result<Self, String> {
        let models_dir = data_dir.join("models");
        let bin_dir = data_dir.join("bin");
        let logs_dir = data_dir.join("logs");
        let config_file = data_dir.join("config.json");
        let conversation_file = logs_dir.join("conversation.json");

        for dir in [&data_dir, &models_dir, &bin_dir, &logs_dir] {
            fs::create_dir_all(dir).map_err(|e| {
                format!("ユーザーデータ領域の作成に失敗しました ({}): {e}", dir.display())
            })?;
        }

        Ok(Self {
            data_dir,
            config_file,
            models_dir,
            bin_dir,
            conversation_file,
        })
    }

    pub fn load_config(&self) -> AppConfig {
        match fs::read_to_string(&self.config_file) {
            Ok(content) => serde_json::from_str::<AppConfig>(&content).unwrap_or_default(),
            Err(_) => AppConfig::default(),
        }
    }

    pub fn save_config(&self, config: &AppConfig) -> Result<(), String> {
        write_json_pretty(&self.config_file, config)
    }
}

pub fn normalize_optional_path(input: Option<String>) -> Option<String> {
    input.and_then(|s| {
        let trimmed = s.trim().trim_matches('"').to_string();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        }
    })
}

pub fn write_json_pretty<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("ディレクトリの作成に失敗しました ({}): {e}", parent.display()))?;
    }
    let json = serde_json::to_string_pretty(value)
        .map_err(|e| format!("JSONシリアライズに失敗しました: {e}"))?;
    let tmp_path = path.with_extension("json.tmp");
    fs::write(&tmp_path, json)
        .map_err(|e| format!("一時ファイルの書き込みに失敗しました: {e}"))?;
    if let Err(rename_err) = fs::rename(&tmp_path, path) {
        // Windows 等で既存ファイルへのリネームが失敗する場合のフォールバック
        fs::copy(&tmp_path, path).map_err(|e| {
            format!("設定ファイルの更新に失敗しました (rename: {rename_err}, copy: {e})")
        })?;
        let _ = fs::remove_file(&tmp_path);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_empty_and_quoted_paths() {
        assert_eq!(normalize_optional_path(None), None);
        assert_eq!(normalize_optional_path(Some("   ".into())), None);
        assert_eq!(
            normalize_optional_path(Some(" \"/tmp/model.gguf\" ".into())),
            Some("/tmp/model.gguf".into())
        );
    }

    #[test]
    fn legacy_config_defaults_new_ui_fields() {
        let legacy_json = r#"{"mode":"local","model_path":"/models/qwen.gguf"}"#;
        let cfg: AppConfig = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(cfg.mode, InferenceMode::Local);
        assert_eq!(cfg.theme, ThemeMode::System);
        assert_eq!(cfg.bubble_size, BubbleSize::Medium);
    }
}
