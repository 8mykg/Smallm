use crate::config::InferenceMode;
use crate::inference::process::{resolve_server_binary, LlamaServerProcess};
use crate::inference::{InferenceBackend, InferenceRequest, InferenceStage, RawInferenceOutput};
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

    /// ステージ通知コールバック付きで推論を実行する
    pub async fn generate_with_stage<F>(
        &self,
        req: &InferenceRequest,
        on_stage: &F,
    ) -> Result<RawInferenceOutput, String>
    where
        F: Fn(InferenceStage) + Send + Sync,
    {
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
                on_stage,
            )
            .await?;

        on_stage(InferenceStage::Thinking);
        self.request_completion_on_port(port, req).await
    }

    /// 必要に応じて llama-server を起動・再利用し、割り当てられた 127.0.0.1 ポートを返す
    async fn ensure_server_ready<F>(
        &self,
        binary_path: &Path,
        model_path: &Path,
        context_size: u32,
        gpu_layers: Option<i32>,
        on_stage: &F,
    ) -> Result<u16, String>
    where
        F: Fn(InferenceStage) + Send + Sync,
    {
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
            on_stage(InferenceStage::LoadingModel);
            if let Err(err) = self
                .wait_for_health(port, Duration::from_secs(HEALTH_TIMEOUT_SECS))
                .await
            {
                // 起動失敗時は必ず子プロセスを掃除する（絶対条件 4）
                self.shutdown_blocking();
                return Err(err);
            }
        }

        Ok(port)
    }

    async fn wait_for_health(&self, port: u16, timeout: Duration) -> Result<(), String> {
        let health_url = format!("http://127.0.0.1:{port}/health");
        let deadline = Instant::now() + timeout;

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

            tokio::time::sleep(Duration::from_millis(200)).await;
        }

        Err("llama-server の起動がタイムアウトしました。モデルのサイズやメモリ空き容量を確認してください。".to_string())
    }

    /// 起動済みの 127.0.0.1 ローカルポートに対して chat/completions を呼び出す
    async fn request_completion_on_port(
        &self,
        port: u16,
        req: &InferenceRequest,
    ) -> Result<RawInferenceOutput, String> {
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

impl InferenceBackend for LocalBackend {
    fn mode(&self) -> InferenceMode {
        InferenceMode::Local
    }

    async fn generate(&self, req: &InferenceRequest) -> Result<RawInferenceOutput, String> {
        self.generate_with_stage(req, &|_| {}).await
    }

    fn shutdown_blocking(&self) {
        if let Ok(mut guard) = self.process.lock() {
            if let Some(mut proc) = guard.take() {
                proc.stop();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use crate::prompt::PromptMessage;
    use crate::validator::{validate_response, ValidationOptions, DEFAULT_MAX_CHARS_PER_BUBBLE};
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread;

    /// 127.0.0.1 空きポートに最小モック HTTP/1.1 サーバーを立ててリクエストを処理する
    fn spawn_mock_http_server<F>(expected_requests: usize, handler: F) -> (u16, thread::JoinHandle<()>)
    where
        F: Fn(usize, &str, &str) -> (u16, String) + Send + 'static,
    {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("mock bind failed");
        let port = listener.local_addr().unwrap().port();
        let counter = AtomicUsize::new(0);

        let handle = thread::spawn(move || {
            for _ in 0..expected_requests {
                let (mut stream, _) = listener.accept().expect("mock accept failed");
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .expect("set timeout failed");

                let (header_text, body_text) = read_http_request(&mut stream);
                let idx = counter.fetch_add(1, Ordering::SeqCst);
                let (status, resp_body) = handler(idx, &header_text, &body_text);
                let reason = match status {
                    200 => "OK",
                    400 => "Bad Request",
                    503 => "Service Unavailable",
                    _ => "Error",
                };
                let response = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                    resp_body.len()
                );
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.flush();
            }
        });

        (port, handle)
    }

    fn read_http_request(stream: &mut std::net::TcpStream) -> (String, String) {
        let mut raw = Vec::new();
        let mut buf = [0u8; 4096];
        let mut header_end = None;
        let mut content_length = 0usize;

        loop {
            let n = stream.read(&mut buf).unwrap_or(0);
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&buf[..n]);

            if header_end.is_none() {
                if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                    header_end = Some(pos + 4);
                    let headers = String::from_utf8_lossy(&raw[..pos]);
                    for line in headers.lines() {
                        if let Some((k, v)) = line.split_once(':') {
                            if k.eq_ignore_ascii_case("content-length") {
                                content_length = v.trim().parse().unwrap_or(0);
                            }
                        }
                    }
                }
            }

            if let Some(end) = header_end {
                if raw.len() >= end + content_length {
                    break;
                }
            }
        }

        match header_end {
            Some(end) => {
                let header = String::from_utf8_lossy(&raw[..end]).to_string();
                let body = String::from_utf8_lossy(&raw[end..raw.len().min(end + content_length)])
                    .to_string();
                (header, body)
            }
            None => (String::from_utf8_lossy(&raw).to_string(), String::new()),
        }
    }

    fn sample_request() -> InferenceRequest {
        InferenceRequest {
            messages: vec![PromptMessage {
                role: "user".to_string(),
                content: "今日めっちゃ眠い".to_string(),
            }],
            latest_user_text: "今日めっちゃ眠い".to_string(),
            config: AppConfig {
                mode: InferenceMode::Local,
                ..AppConfig::default()
            },
        }
    }

    #[tokio::test]
    async fn mock_local_completion_parses_json_and_validates() {
        let (port, handle) = spawn_mock_http_server(1, |_idx, _header, body| {
            // response_format が付与されていること
            assert!(body.contains("response_format"));
            let payload = json!({
                "choices": [{
                    "message": {
                        "content": r#"{"bubbles": ["それな！", "今日めっちゃ眠いよね"]}"#
                    }
                }]
            });
            (200, payload.to_string())
        });

        let backend = LocalBackend::new(PathBuf::from(".")).unwrap();
        let raw = backend
            .request_completion_on_port(port, &sample_request())
            .await
            .unwrap();
        let validated = validate_response(
            &raw.raw_text,
            ValidationOptions {
                max_bubbles: raw.max_bubbles,
                max_chars_per_bubble: DEFAULT_MAX_CHARS_PER_BUBBLE,
            },
        );

        handle.join().unwrap();
        assert!(!validated.used_fallback);
        assert_eq!(validated.bubbles, vec!["それな！", "今日めっちゃ眠いよね"]);
    }

    #[tokio::test]
    async fn mock_local_retries_without_schema_on_400_and_filters_polite_closing() {
        let (port, handle) = spawn_mock_http_server(2, |idx, _header, body| {
            if idx == 0 {
                assert!(body.contains("response_format"));
                (400, r#"{"error":"unsupported response_format"}"#.to_string())
            } else {
                assert!(!body.contains("response_format"));
                let payload = json!({
                    "choices": [{
                        "message": {
                            "content": r#"{"bubbles": ["ラーメン最高じゃん！", "他に何かお手伝いできることはありますか？"]}"#
                        }
                    }]
                });
                (200, payload.to_string())
            }
        });

        let backend = LocalBackend::new(PathBuf::from(".")).unwrap();
        let raw = backend
            .request_completion_on_port(port, &sample_request())
            .await
            .unwrap();
        let validated = validate_response(
            &raw.raw_text,
            ValidationOptions {
                max_bubbles: raw.max_bubbles,
                max_chars_per_bubble: DEFAULT_MAX_CHARS_PER_BUBBLE,
            },
        );

        handle.join().unwrap();
        assert!(!validated.used_fallback);
        assert_eq!(validated.bubbles, vec!["ラーメン最高じゃん！"]);
        assert!(!validated.warnings.is_empty());
    }

    #[tokio::test]
    async fn mock_local_broken_json_triggers_safe_fallback() {
        let (port, handle) = spawn_mock_http_server(1, |_idx, _header, _body| {
            let payload = json!({
                "choices": [{
                    "message": {
                        "content": r#"{"bubbles": ["途中で切れたJSON"#
                    }
                }]
            });
            (200, payload.to_string())
        });

        let backend = LocalBackend::new(PathBuf::from(".")).unwrap();
        let raw = backend
            .request_completion_on_port(port, &sample_request())
            .await
            .unwrap();
        let validated = validate_response(
            &raw.raw_text,
            ValidationOptions {
                max_bubbles: raw.max_bubbles,
                max_chars_per_bubble: DEFAULT_MAX_CHARS_PER_BUBBLE,
            },
        );

        handle.join().unwrap();
        assert!(validated.used_fallback);
        assert!(!validated.bubbles.is_empty());
        assert!(validated.bubbles.len() <= DEFAULT_MAX_BUBBLES);
    }

    #[tokio::test]
    async fn mock_health_check_waits_through_503_until_200() {
        let (port, handle) = spawn_mock_http_server(2, |idx, header, _body| {
            assert!(header.starts_with("GET /health "));
            if idx == 0 {
                (503, r#"{"status":"loading model"}"#.to_string())
            } else {
                (200, r#"{"status":"ok"}"#.to_string())
            }
        });

        let backend = LocalBackend::new(PathBuf::from(".")).unwrap();
        let res = backend.wait_for_health(port, Duration::from_secs(5)).await;

        handle.join().unwrap();
        assert!(res.is_ok());
    }
}
