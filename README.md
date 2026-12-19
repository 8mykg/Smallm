# Smallm

日常会話専用・1〜5行の短い吹き出しでテンポよく返す、完全ローカル動作の軽量デスクトップチャットAIです。  
LINEで友達とやり取りするような「短文・連投・脱優等生」な会話体験を、外部クラウドAIやAPIキーなしで実現することを目指しています。

## 特徴（Phase 1）

- **完全ローカル・外部通信ゼロ**: クラウドAI・外部APIキー・自動モデルダウンロードを一切使わず動作します。
- **軽量デスクトップ構成**: **Tauri v2**（OS標準の WKWebView / WebView2）+ **素の HTML / CSS / JavaScript**（フロントエンドのビルドツール不要）。
- **LINE風の会話テンポ**:
  - **1.5秒の連投デバウンス**: 短時間に連続送信したメッセージを1ターンにまとめて返答します。
  - **「入力中…」表示 & 時間差吹き出し表示**: 1〜5個の短い吹き出しをテンポよく順番に表示します。
- **2つの推論モード**:
  - `dummy` モード: モデル不要・即起動。短い日常の相槌や軽口を返し、UIとテンポを確認できます。
  - `local` モード: ユーザーがローカルに配置した **4bit量子化GGUFモデル** と `llama.cpp`（`llama-server`）を用いてローカル推論します。
- **出力制約バリデーション**: `{"bubbles": ["...", "..."]}` の優先JSONパース、要素数・文字数上限チェック、「他に何かありますか？」等の優等生な質問締め検知、破損時の安全なフォールバックを備えています。
- **軽量な文脈管理**: 直近12発言（10〜15発言の範囲）のみを保持するスライディングウィンドウと、ワンクリックの会話リセット機能。

## 設計ドキュメント

- [アーキテクチャ設計書 (`docs/architecture.md`)](docs/architecture.md): 構成図、IPC・子プロセス管理、macOS/Windows差分吸収、セキュリティ方針、OSSライセンス確認事項
- [プロンプト仕様書 (`docs/prompt-spec.md`)](docs/prompt-spec.md): 脱・優等生システムプロンプト案、Few-shot設計枠、JSON出力契約、NG表現リスト

---

## 動作要件とセットアップ

> **注意**: Phase 1 では有料コード署名・EV証明書を使わない**ローカル開発ビルド**を前提としています。また、モデル自動ダウンロード機能は実装していません。

### 共通の前提ツール

- **Rust** (`rustup`, stable)
- **Node.js**（`@tauri-apps/cli` ランナー用途のみ。フロントエンドのバンドルには使用しません）
- `local` モードを使う場合のみ: **`llama-server`**（`llama.cpp`）と **ローカルの `.gguf` モデルファイル**

---

### macOS でのセットアップ・起動手順

1. **Xcode Command Line Tools の導入**
   ```bash
   xcode-select --install
   ```
2. **Rust (`rustup`) の導入**
   ```bash
   curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
   source "$HOME/.cargo/env"
   ```
3. **Node.js の導入**（未導入の場合）
   ```bash
   brew install node
   ```
4. **依存パッケージの取得（初回のみ）と起動**
   ```bash
   npm install
   npm run dev
   ```
   - 起動直後は `dummy` モードになっているため、モデルを用意しなくてもすぐ会話テンポを確認できます。
5. **`local` モードを使う場合（任意）**
   - `llama.cpp` をローカル導入して `llama-server` を利用可能にします（例: `brew install llama.cpp`、または `llama.cpp` を手元でビルド）。
   - 手元で用意した GGUF ファイル（例: 4bit量子化 `Q4_K_M` の日本語対応小型モデル）を任意のローカルフォルダ、または以下のユーザーデータ領域の `models/` フォルダに配置します。
     - `~/Library/Application Support/com.smallm.app/models/`
   - アプリ右上の「設定」からモードを `local` に切り替え、GGUFモデルファイルを選択して保存します（`llama-server` が `PATH` や Homebrew 標準パスにあれば自動検出されます。任意のパスを直接指定することも可能です）。

---

### Windows でのセットアップ・起動手順

1. **ビルド前提ツールの導入**
   - **Visual Studio Build Tools 2022**（「C++ によるデスクトップ開発」ワークロードを選択）
   - **WebView2 Runtime**（Windows 11 は標準搭載。Windows 10 の場合は Microsoft 公式の Evergreen Runtime を導入）
2. **Rust (`rustup`) の導入**
   - [rustup.rs](https://rustup.rs/) から `rustup-init.exe` を実行し、インストール後に新しい PowerShell を開きます。
3. **Node.js (LTS) の導入**
   - [nodejs.org](https://nodejs.org/) または `winget install OpenJS.NodeJS.LTS` で導入します。
4. **依存パッケージの取得（初回のみ）と起動**
   ```powershell
   npm install
   npm run dev
   ```
5. **`local` モードを使う場合（任意）**
   - `llama.cpp` の Windows 向け `llama-server.exe`（CPU / Vulkan / CUDA 版のいずれか）を手元でビルドまたはローカル配置します。
   - GGUFモデルファイルをローカルの任意の場所、または以下のユーザーデータ領域配下に配置します。
     - `%APPDATA%\com.smallm.app\models\`
   - アプリ右上の「設定」から `local` モードを選び、GGUFモデルと（必要なら）`llama-server.exe` のパスを指定して保存します。

---

## テスト・ローカルビルドコマンド

```bash
# Rust バックエンドの単体テスト（バリデータ・スライディングウィンドウ・ダミー推論）
npm run test

# Rust のコンパイルチェック
npm run check

# 開発モード起動
npm run dev

# 署名なしローカル開発ビルド
npm run build
```

## ユーザーデータ保存先（OS標準領域）

設定ファイル・会話ログ・モデル配置用ディレクトリはリポジトリ内ではなくOS標準のユーザーデータ領域に保存されます。

- **macOS**: `~/Library/Application Support/com.smallm.app/`
- **Windows**: `%APPDATA%\com.smallm.app\`

```text
<app_data_dir>/
├── config.json          # 推論モード・選択済みモデルパス等の設定
├── models/              # ローカルGGUFモデル配置用ディレクトリ（空で作成）
├── bin/                 # ローカル配置 llama-server 探索先の一つ（任意）
└── logs/
    └── conversation.json # 直近スライディングウィンドウの会話履歴
```

---

## フェーズ計画

| Phase | 目的・主な内容 | 状態 |
| :--- | :--- | :--- |
| **Phase 1（現在）** | 基礎アーキテクチャと最小動作の確立：Tauri v2 + 素のHTML/CSS/JSチャット画面、1.5秒連投デバウンス、時間差吹き出し表示、`dummy`/`local` 抽象バックエンド、`llama-server` 子プロセス安全管理、JSON出力バリデーション・脱優等生フィルタ、直近12発言スライディングウィンドウ＆リセット | 実装中 |
| **Phase 2** | ローカル体験の磨き込み：推奨小型GGUFモデルの比較検証・プロンプト＆Few-shot調整、会話テンポ（文字数・待機時間）チューニング、モデル導入体験（明示操作による取得導線・チェックサム検証の検討） | 予定 |
| **Phase 3** | キャラクター性・配布品質向上：口調プリセット、会話ログの安全なエクスポート/クリア改善、サードパーティライセンス自動集約、配布パッケージ整備（必要に応じてコード署名方針を再評価） | 予定 |
