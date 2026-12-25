pub mod dummy;
pub mod local;
pub mod process;

use crate::config::{AppConfig, InferenceMode};
use crate::prompt::PromptMessage;
use crate::validator::{
    validate_response, ValidationOptions, ValidationResult, DEFAULT_MAX_CHARS_PER_BUBBLE,
    UI_MAX_BUBBLES,
};
use dummy::DummyBackend;
use local::LocalBackend;
use serde::Serialize;
use std::future::Future;
use std::path::PathBuf;

/// フロントエンドへ通知する推論進行ステージ
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InferenceStage {
    LoadingModel,
    Thinking,
}

/// 推論バックエンドへの入力リクエスト
#[derive(Debug, Clone)]
pub struct InferenceRequest {
    pub messages: Vec<PromptMessage>,
    pub latest_user_text: String,
    pub config: AppConfig,
}

/// 推論バックエンドからの生応答（この後 validator.rs で検証・整形する）
#[derive(Debug, Clone)]
pub struct RawInferenceOutput {
    pub raw_text: String,
    pub max_bubbles: usize,
}

/// 推論バックエンドの抽象化インターフェース（dummy / local 共通）
pub trait InferenceBackend: Send + Sync {
    fn mode(&self) -> InferenceMode;
    fn generate(
        &self,
        req: &InferenceRequest,
    ) -> impl Future<Output = Result<RawInferenceOutput, String>> + Send;
    fn shutdown_blocking(&self);
}

/// 推論完了後の結果（UI・履歴保存用）
#[derive(Debug, Clone)]
pub struct TurnInferenceOutcome {
    pub mode: InferenceMode,
    pub validation: ValidationResult,
}

/// dummy / local モードの切替とライフサイクルを一元管理するマネージャ
pub struct InferenceManager {
    dummy: DummyBackend,
    local: LocalBackend,
}

impl InferenceManager {
    pub fn new(bin_dir: PathBuf) -> Result<Self, String> {
        Ok(Self {
            dummy: DummyBackend::new(),
            local: LocalBackend::new(bin_dir)?,
        })
    }

    /// 現在のモードに応じて推論を実行し、出力制約バリデーションを通して返す
    pub async fn infer_turn<F>(
        &self,
        req: &InferenceRequest,
        on_stage: F,
    ) -> Result<TurnInferenceOutcome, String>
    where
        F: Fn(InferenceStage) + Send + Sync,
    {
        let (mode, raw_output) = match req.config.mode {
            InferenceMode::Dummy => {
                on_stage(InferenceStage::Thinking);
                (self.dummy.mode(), self.dummy.generate(req).await?)
            }
            InferenceMode::Local => (
                self.local.mode(),
                self.local.generate_with_stage(req, &on_stage).await?,
            ),
        };

        let options = ValidationOptions {
            max_bubbles: raw_output.max_bubbles.min(UI_MAX_BUBBLES),
            max_chars_per_bubble: DEFAULT_MAX_CHARS_PER_BUBBLE,
        };
        let validation = validate_response(&raw_output.raw_text, options);

        Ok(TurnInferenceOutcome { mode, validation })
    }

    pub fn local_server_status(&self) -> String {
        self.local.status_summary()
    }

    /// モード変更・モデル変更・アプリ終了時に推論子プロセスを確実に終了させる
    pub fn shutdown_blocking(&self) {
        self.dummy.shutdown_blocking();
        self.local.shutdown_blocking();
    }
}
