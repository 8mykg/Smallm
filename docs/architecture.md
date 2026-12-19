# Smallm アーキテクチャ設計書

本書は「Smallm」Phase 1 のシステム構成、プロセス管理、OS差分吸収、セキュリティ方針、および採用オープンソース技術のライセンス上の注意点を定義します。

---

## 1. 全体構成図

Smallm は「OS標準WebView上の軽量フロントエンド」「Tauri v2 (Rust) オーケストレータ」「ローカル子プロセスとしての `llama-server`」の3層で構成します。WebView は `llama-server` と直接通信せず、すべての推論・ファイルアクセス・状態管理を Rust バックエンド経由（Tauri IPC）に集約します。

```mermaid
flowchart LR
    subgraph UI["Frontend (OS標準WebView / 素のHTML・CSS・JS)"]
        ChatUI["チャット画面\n1.5秒連投デバウンス\n入力中…・時間差表示"]
    end

    subgraph Core["Backend (Tauri v2 / Rust)"]
        IPC["commands.rs\nTauri IPC ハンドラ"]
        Conv["conversation.rs\n直近12発言ウィンドウ"]
        Prompt["prompt.rs\n脱優等生プロンプト・Few-shot"]
        Val["validator.rs\nJSONパース・文字数/NG検知"]
        Cfg["config.rs\nOS標準ユーザーデータ領域"]
        InfMgr["inference/mod.rs\nInferenceBackend 抽象層"]
        Dummy["inference/dummy.rs\ndummyモード"]
        Local["inference/local.rs\nlocalモード (TLSなしHTTP)"]
        Proc["inference/process.rs\n子プロセス管理・確実終了"]
    end

    subgraph Engine["Local Subprocess (localモード時のみ)"]
        Llama["llama-server\n127.0.0.1:<空きポート>"]
        GGUF[("ローカルGGUFモデル\n(4bit量子化)")]
    end

    ChatUI <-->|"Tauri IPC\n(外部通信ゼロ)"| IPC
    IPC --> Conv
    IPC --> Cfg
    IPC --> Prompt
    IPC --> InfMgr
    InfMgr --> Dummy
    InfMgr --> Local
    InfMgr --> Val
    Local --> Proc
    Local <-->|"HTTP (127.0.0.1固定\nTLS無効・プロキシ無効)"| Llama
    Proc -.->|"起動・監視・強制終了"| Llama
    Llama --> GGUF
```

### 1ターン処理シーケンス

```mermaid
sequenceDiagram
    participant U as ユーザー
    participant F as Frontend (app.js)
    participant C as Rust commands.rs
    participant B as InferenceBackend
    participant V as validator.rs

    U->>F: メッセージ送信 (1通目)
    F->>F: 自分の吹き出しを即時描画・1.5秒タイマー開始
    U->>F: 1.5秒以内に連投 (2通目)
    F->>F: 自分の吹き出しを即時描画・1.5秒タイマーリセット
    Note over F: 1.5秒経過（連投確定）
    F->>F: 「入力中…」表示
    F->>C: invoke("send_user_turn", { messages: [1通目, 2通目] })
    C->>C: スライディングウィンドウに1発言として追加
    C->>B: generate(prompt_messages)
    B-->>C: raw_text (JSON文字列)
    C->>V: validate_response(raw_text, options)
    V-->>C: bubbles (検証済み1〜3個 / dummyは1〜5個)
    C->>C: AI発言を履歴に追加・ユーザーデータ領域へ保存
    C-->>F: TurnResponse { bubbles }
    loop bubbles の各要素
        F->>F: 「入力中…」→ 短時間ウェイト → 吹き出しを1つ描画
    end
    F->>F: 「入力中…」非表示
```

---

## 2. IPC と推論子プロセス管理

### 2.1 Tauri IPC 契約

フロントエンドは `withGlobalTauri: true` により `window.__TAURI__.core.invoke` のみを利用します。提供コマンドは最小限に限定します。

| コマンド | 役割 |
| :--- | :--- |
| `get_app_state` | 初期設定・会話履歴・データ領域パス・バックエンド状態の取得 |
| `send_user_turn` | 1.5秒デバウンス済みの連投配列を1ターンとして推論・検証・保存し、吹き出し配列を返却 |
| `reset_conversation` | スライディングウィンドウと保存済み会話履歴のクリア |
| `update_settings` | 推論モード（`dummy` / `local`）・モデルパス・`llama-server` パスの更新（必要時は子プロセス停止） |
| `pick_local_file` | Rust側からOS標準のファイル選択ダイアログを開きローカルパスを返却 |

### 2.2 空きポート自動割り当てとローカル通信

- `inference/process.rs` は起動前に `std::net::TcpListener::bind("127.0.0.1:0")` を実行し、OS から未使用のローカルポート番号を取得して即座にリスナーを解放します。
- `llama-server` には `--host 127.0.0.1 --port <割り当てポート>` を必ず指定し、LANや外部インターフェース（`0.0.0.0`）には一切バインドしません。
- Rust 側の通信クライアント（`reqwest`）は **`default-features = false`**（TLS ライブラリなし）＋ **`.no_proxy()`** で構築し、接続先 URL はコード上で `format!("http://127.0.0.1:{}/...", port)` に固定しています。

### 2.3 アプリ終了時・エラー時の確実な子プロセス終了

推論子プロセス（`llama-server`）の残留（ゾンビ・孤児プロセス化）を防ぐため、多層のクリーンアップを実装します。

1. **通常終了・ウィンドウクローズ時**:
   - `lib.rs` の Tauri イベントループ（`RunEvent::ExitRequested`, `RunEvent::Exit`）およびウィンドウ破棄時に `InferenceManager::shutdown_blocking()` を呼び出し、子プロセスを同期的に終了・回収します。
2. **モード切替・モデル変更・エラー時**:
   - `local` → `dummy` 切替時、モデルパス変更時、起動ヘルスチェック失敗・タイムアウト時、通信異常によるプロセス死亡検知時に即時 `stop()` を実行します。
3. **RAII (`Drop`) による最終保証**:
   - `LlamaServerProcess` の `Drop` 実装内で終了処理を呼び出し、パニックによる巻き戻し時にも子プロセスを停止します。
4. **OS 固有の孤児プロセス対策（後述）**:
   - Windows では Job Object により親プロセス強制終了時も道連れ終了します。
   - macOS では独立プロセスグループを作成し、グループ単位で `SIGTERM` → タイムアウト後 `SIGKILL` を送ります。

---

## 3. macOS / Windows の OS 差分吸収

| 項目 | macOS | Windows | 吸収箇所 |
| :--- | :--- | :--- | :--- |
| **WebView** | WKWebView（OS標準） | WebView2 Runtime（OS標準） | Tauri v2 が抽象化 |
| **ユーザーデータ領域** | `~/Library/Application Support/com.smallm.app/` | `%APPDATA%\com.smallm.app\` | `config.rs`（`app.path().app_data_dir()`） |
| **実行ファイル名** | `llama-server` | `llama-server.exe` | `inference/process.rs`（`cfg!(windows)`） |
| **既定バイナリ探索** | `app_data_dir/bin/`, `PATH`, `/opt/homebrew/bin/`, `/usr/local/bin/` | `app_data_dir\bin\`, `PATH` | `inference/process.rs` |
| **子プロセス終了保護** | `setpgid(0, 0)` によるプロセスグループ化 + `SIGTERM`→`SIGKILL` | Win32 **Job Object** (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) で親死亡時にOSカーネルが自動終了 | `inference/process.rs`（`#[cfg(unix)]` / `#[cfg(windows)]`） |
| **コンソール窓抑止** | 不要 | `CREATE_NO_WINDOW` (`0x08000000`) フラグで黒いウィンドウ出現を防止 | `inference/process.rs`, `main.rs` (`windows_subsystem`) |
| **改行コード** | LF | LF（`.bat`/`.cmd`/`.ps1` のみ CRLF） | `.gitattributes` |
| **コード署名** | 署名なしローカル開発ビルド (`signingIdentity: null`) | 署名なしローカル開発ビルド（EV証明書なし） | `tauri.conf.json` |

---

## 4. セキュリティ方針

1. **外部通信ゼロの構造的保証**:
   - モデル自動ダウンロード・テレメトリ・更新チェック・外部CDN読み込みを一切実装しません。
   - WebView の CSP（`tauri.conf.json`）で `default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; object-src 'none'; form-action 'none'; connect-src 'self' ipc: http://ipc.localhost` を適用し、Tauri 内部 IPC 以外の通信をすべて遮断します。
   - Rust HTTP クライアントは TLS 機能をコンパイル時に外し、`.no_proxy()` を指定したうえで `127.0.0.1` のみに接続を限定します。
2. **最小権限ケイパビリティ**:
   - `src-tauri/capabilities/default.json` には `core:default` のみを付与し、フロントエンドへファイルシステム権限やシェル実行権限を開放しません。ファイル選択も Rust 側コマンド経由に限定します。
3. **XSS 対策**:
   - フロントエンド（`frontend/app.js`）ではユーザー入力およびAI応答の描画に `innerHTML` を使わず、`textContent` のみでDOM挿入します。
4. **ローカルデータ保護**:
   - 会話履歴は直近12発言のスライディングウィンドウのみを OS 標準ユーザーデータ領域に保存し、会話リセットで即座に破棄できます。
   - 将来 Phase での拡張案として、`llama-server` 起動ごとに一時ランダムトークンを生成して同一マシン上の他プロセスからの誤アクセスを防ぐ強化も検討可能です。

---

## 5. 採用 OSS の選定理由とライセンス上の注意点

Phase 1 で採用する主要なオープンソース技術と、将来バイナリ再配布を行う際の注意点を以下に整理します。

| 技術・クレート | ライセンス | 選定理由 | 再配布時などの注意点 |
| :--- | :--- | :--- | :--- |
| **Tauri v2** (`tauri`, `tauri-build`, `tauri-plugin-dialog`, `@tauri-apps/cli`) | MIT OR Apache-2.0 | OS標準WebViewを活用する最軽量クラスのクロスプラットフォーム枠。セキュリティモデル・プロセス管理・ネイティブAPI統合が優秀。 | バイナリ再配布時は著作権表示とライセンス全文（MIT または Apache-2.0、Apache-2.0 の場合は NOTICE 等）を同梱すること。Windows 10 向けに WebView2 Bootstrapper/Runtime を同梱する場合は Microsoft WebView2 ライセンス条項を確認すること。 |
| **llama.cpp** (`llama-server`) | MIT License | 外部常駐サービス不要で動作する C/C++ ローカル推論エンジン。4bit量子化 GGUF の事実上の標準であり、macOS (Metal) / Windows (CPU・Vulkan・CUDA) に広く対応。 | Phase 1 ではリポジトリに同梱せずローカル導入前提。将来アプリへ同梱・再配布する場合は、llama.cpp の著作権表示および MIT ライセンス文の同梱が必須。また、CUDA 等のプロプライエタリ GPU ランタイム DLL を同梱する場合は各ベンダーの EULA / 再配布条件を別途確認すること。 |
| **Rust クレート群** (`serde`, `serde_json`, `tokio`, `reqwest`, `rand`, `libc`, `windows-sys`) | MIT OR Apache-2.0（デュアルライセンス） | Rust エコシステムの標準的・安定的な依存のみを最小限採用。`reqwest` は TLS 機能を外して軽量化と外部HTTPS遮断を両立。 | 配布ビルドを行う前段階で `cargo-about` や `cargo-deny` を導入し、推移的依存を含む全クレートの `THIRD_PARTY_LICENSES` を自動生成して同梱する運用を推奨。 |
| **GGUF モデル本体（ユーザー配置）** | モデルごとに異なる（例: Apache-2.0, Gemma Terms of Use, Llama Community License 等） | アプリ本体から分離し、用途やハードウェアに応じてユーザーがローカルモデルを選べるようにするため。 | アプリはモデルを同梱・自動DLしない。利用する GGUF モデルのライセンス（商用利用可否、帰属表記義務、利用制限）はモデル取得元で確認すること。将来推奨モデルを案内する際も個別ライセンスを明記する。 |
