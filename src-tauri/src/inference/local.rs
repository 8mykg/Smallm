use crate::config::InferenceMode;
use crate::inference::process::{resolve_server_binary, LlamaServerProcess};
use crate::inference::{InferenceBackend, InferenceRequest, RawInferenceOutput};
use crate::prompt::bubbles_json_schema;
use crate::validator::DEFAULT_MAX_BUBBLES;
use serde::Deserialize;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const HEALTH_TIMEOUT_SECS: u64 = 45;
const REQUEST_TIMEOUT_SECS: u64 = 90;

/// ローカル GGUF モデル + llama-server (127.0.0.1 限定) による推論バックエンド
pub struct LocalBackend {
    bin_dir: PathBuf,
    http: reqwest::Client,
    process: Arc<Mutex<Option<LlamaServerProcess>>>,
}

#[derive(Debug, Deserialize)]
struct ChatCompletionResponse {
    choices: Vec<ChatChoice>,
}

#[derive(Debug, Deserialize)]
struct ChatChoice {
    message: ChatChoiceMessage,
}

#[derive(Debug, Deserialize)]
struct ChatChoiceMessage {
    content: Option<String>,
}

impl LocalBackend {
    pub fn new(bin_dir: PathBuf) -> Result<Self, String> {
        // 外部通信ゼロ保証:
        // - Cargo.toml で reqwest の TLS を無効化済み（HTTPS 不可）
        // - no_proxy() でシステムプロキシ経由の外部転送を遮断
        // - 接続先URLはこのモジュール内で 127.0.0.1 固定で生成
        let http = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS))
            .build()
            .map_err(|e| format!("ローカルHTTPクライアントの初期化に失敗しました: {e}"))?;

        Ok(Self {
            bin_dir,
            http,
            process: Arc::new(Mutex::new(None)),
        })
    }

    pub fn status_summary(&self) -> String {
        if let Ok(mut guard) = self.process.lock() {
            if let Some(proc) = guard.as_mut() {
                if proc.try_exit_status().is_none() {
                    return format!("稼働中 (127.0.0.1:{})", proc.port());
                }
                *guard = None;
            }
        }
        "停止中".to_string()
    }

    /// 必要に応じて llama-server を起動・再利用し、割り当てられた 127.0.0.1 ポートを返す
    async fn ensure_server_ready(
        &self,
        binary_path: &Path,
        model_path: &Path,
        context_size: u32,
        gpu_layers: Option<i32>,
    ) -> Result<u16, String> {
        let (port, needs_health_wait) = {
            let mut guard = self
                .process
                .lock()
                .map_err(|_| "推論プロセス状態のロック取得に失敗しました".to_string())?;

            if let Some(existing) = guard.as_mut() {
                if existing.matches(binary_path, model_path) && existing.try_exit_status().is_none()
                {
                    (existing.port(), false)
                } else {
                    existing.stop();
                    *guard = None;
                    let spawned = LlamaServerProcess::spawn(
                        binary_path.to_path_buf(),
                        model_path.to_path_buf(),
                        context_size,
                        gpu_layers,
                    )?;
                    let port = spawned.port();
                    *guard = Some(spawned);
                    (port, true)
                }
            } else {
                let spawned = LlamaServerProcess::spawn(
                    binary_path.to_path_buf(),
                    model_path.to_path_buf(),
                    context_size,
                    gpu_layers,
                )?;
                let port = spawned.port();
                *guard = Some(spawned);
                (port, true)
            }
        };

        if needs_health_wait {
            if let Err(err) = self.wait_for_health(port).await {
                // 起動失敗時は必ず子プロセスを掃除する（絶対条件 4）
                self.shutdown_blocking();
                return Err(err);
            }
        }

        Ok(port)
    }

    async fn wait_for_health(&self, port: u16) -> Result<(), String> {
        let health_url = format!("http://127.0.0.1:{port}/health");
        let deadline = Instant::now() + Duration::from_secs(HEALTH_TIMEOUT_SECS);

        while Instant::now() < deadline {
            // 待機中に子プロセスが落ちていないか確認
            if let Ok(mut guard) = self.process.lock() {
                if let Some(proc) = guard.as_mut() {
                    if let Some(exit_info) = proc.try_exit_status() {
                        let tail = proc.recent_stderr();
                        let detail = if tail.is_empty() {
                            String::new()
                        } else {
                            format!("\n--- llama-server ログ ---\n{tail}")
                        };
                        return Err(format!(
                            "llama-server が起動中に終了しました ({exit_info})。モデルファイルやバイナリを確認してください。{detail}"
                        ));
                    }
                }
            }

            if let Ok(resp) = self
                .http
                .get(&health_url)
                .timeout(Duration::from_secs(2))
                .send()
                .await
            {
                if resp.status().is_success() {
                    return Ok(());
                }
            }

            tokio::time::sleep(Duration::from_millis(250)).await;
        }

        Err("llama-server の起動がタイムアウトしました。モデルのサイズやメモリ空き容量を確認してください。".to_string())
    }

    async fn post_completion(
        &self,
        port: u16,
        req: &InferenceRequest,
        use_json_schema: bool,
    ) -> Result<reqwest::Response, String> {
        // 127.0.0.1 固定のローカルエンドポイント
        let url = format!("http://127.0.0.1:{port}/v1/chat/completions");
        let mut body = json!({
            "messages": req.messages,
            "temperature": 0.7,
            "top_p": 0.9,
            "max_tokens": 180,
            "stream": false
        });

        if use_json_schema {
            body["response_format"] = bubbles_json_schema(DEFAULT_MAX_BUBBLES);
        }

        self.http
            .post(&url)
            .json(&body)
            .send()
            .await
            .map_err(|e| format!("ローカル推論サーバーとの通信に失敗しました: {e}"))
    }
}

impl InferenceBackend for LocalBackend {
    fn mode(&self) -> InferenceMode {
        InferenceMode::Local
    }

    async fn generate(&self, req: &InferenceRequest) -> Result<RawInferenceOutput, String> {
        let model_path_str = req
            .config
            .model_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                "local モードでは GGUF モデルファイルのパス指定が必要です。右上の「設定」からローカルの .gguf ファイルを選択してください。".to_string()
            })?;

        let model_path = PathBuf::from(model_path_str);
        if !model_path.is_file() {
            return Err(format!(
                "指定されたモデルファイルが見つかりません: {}",
                model_path.display()
            ));
        }

        let binary_path =
            resolve_server_binary(req.config.server_binary_path.as_deref(), &self.bin_dir)?;

        let port = self
            .ensure_server_ready(
                &binary_path,
                &model_path,
                req.config.context_size,
                req.config.gpu_layers,
            )
            .await?;

        let mut resp = match self.post_completion(port, req, true).await {
            Ok(r) => r,
            Err(err) => {
                // 通信失敗時に子プロセスが死んでいたら確実に掃除する
                self.cleanup_if_dead();
                return Err(err);
            }
        };

        // 古い llama-server ビルド等で response_format (json_schema) が 400 の場合のみ 1 回フォールバック
        if resp.status() == reqwest::StatusCode::BAD_REQUEST {
            resp = match self.post_completion(port, req, false).await {
                Ok(r) => r,
                Err(err) => {
                    self.cleanup_if_dead();
                    return Err(err);
                }
            };
        }

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            self.cleanup_if_dead();
            return Err(format!(
                "llama-server がエラー応答を返しました (HTTP {status}): {text}"
            ));
        }

        let parsed: ChatCompletionResponse = resp
            .json()
            .await
            .map_err(|e| format!("llama-server の応答JSONの読み取りに失敗しました: {e}"))?;

        let raw_text = parsed
            .choices
            .into_iter()
            .next()
            .and_then(|c| c.message.content)
            .unwrap_or_default();

        Ok(RawInferenceOutput {
            raw_text,
            max_bubbles: DEFAULT_MAX_BUBBLES,
        })
    }

    fn shutdown_blocking(&self) {
        if let Ok(mut guard) = self.process.lock() {
            if let Some(mut proc) = guard.take() {
                proc.stop();
            }
        }
    }
}

impl LocalBackend {
    fn cleanup_if_dead(&self) {
        if let Ok(mut guard) = self.process.lock() {
            if let Some(proc) = guard.as_mut() {
                if proc.try_exit_status().is_some() {
                    *guard = None;
                }
            }
        }
    }
}
