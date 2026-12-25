(() => {
  "use strict";

  // 1.5秒の連投デバウンス（Phase 1 必須要件）
  const DEBOUNCE_MS = 1500;
  // 時間差表示の基本ウェイト（吹き出し間に自然な「打ってる感」を作る）
  const MIN_BUBBLE_DELAY_MS = 450;
  const MAX_BUBBLE_DELAY_MS = 1150;

  const invoke = window.__TAURI__?.core?.invoke;
  const listenEvent = window.__TAURI__?.event?.listen;
  const darkMediaQuery = window.matchMedia
    ? window.matchMedia("(prefers-color-scheme: dark)")
    : null;

  // DOM 要素
  const el = {
    root: document.documentElement,
    modeBadge: document.getElementById("mode-badge"),
    statusLine: document.getElementById("status-line"),
    themeQuickBtn: document.getElementById("theme-quick-btn"),
    themeIconSun: document.getElementById("theme-icon-sun"),
    themeIconMoon: document.getElementById("theme-icon-moon"),
    resetBtn: document.getElementById("reset-btn"),
    settingsToggleBtn: document.getElementById("settings-toggle-btn"),
    settingsPanel: document.getElementById("settings-panel"),
    settingsCloseBtn: document.getElementById("settings-close-btn"),
    settingsSaveBtn: document.getElementById("settings-save-btn"),
    themeRadios: document.querySelectorAll('input[name="theme-mode"]'),
    sizeRadios: document.querySelectorAll('input[name="bubble-size"]'),
    modeRadios: document.querySelectorAll('input[name="inference-mode"]'),
    localFields: document.getElementById("local-settings-fields"),
    modelPathInput: document.getElementById("model-path-input"),
    serverPathInput: document.getElementById("server-path-input"),
    pickModelBtn: document.getElementById("pick-model-btn"),
    openModelsDirBtn: document.getElementById("open-models-dir-btn"),
    pickServerBtn: document.getElementById("pick-server-btn"),
    openBinDirBtn: document.getElementById("open-bin-dir-btn"),
    serverStatusText: document.getElementById("server-status-text"),
    dataDirText: document.getElementById("data-dir-text"),
    openDataDirBtn: document.getElementById("open-data-dir-btn"),
    noticeBanner: document.getElementById("notice-banner"),
    noticeText: document.getElementById("notice-text"),
    noticeCloseBtn: document.getElementById("notice-close-btn"),
    chatScroll: document.getElementById("chat-scroll"),
    emptyState: document.getElementById("empty-state"),
    chatList: document.getElementById("chat-list"),
    typingRow: document.getElementById("typing-row"),
    typingBubble: document.getElementById("typing-bubble"),
    typingLabel: document.getElementById("typing-label"),
    debounceHint: document.getElementById("debounce-hint"),
    chatForm: document.getElementById("chat-form"),
    messageInput: document.getElementById("message-input"),
    sendBtn: document.getElementById("send-btn"),
  };

  // フロントエンド状態
  const state = {
    config: {
      mode: "dummy",
      model_path: null,
      server_binary_path: null,
      theme: "system",
      bubble_size: "medium",
    },
    windowLimit: 12,
    pendingUserBubbles: [],
    debounceTimerId: null,
    isProcessingTurn: false,
    sessionToken: 1,
    activeUserGroupStack: null,
  };

  function sleep(ms) {
    return new Promise((resolve) => window.setTimeout(resolve, ms));
  }

  function resolveEffectiveTheme(themeMode) {
    if (themeMode === "dark" || themeMode === "light") {
      return themeMode;
    }
    return darkMediaQuery && darkMediaQuery.matches ? "dark" : "light";
  }

  function applyVisualPreferences(themeMode, bubbleSize) {
    const effectiveTheme = resolveEffectiveTheme(themeMode);
    el.root.setAttribute("data-theme", effectiveTheme);
    el.root.setAttribute("data-size", bubbleSize || "medium");

    const isDark = effectiveTheme === "dark";
    el.themeIconSun.hidden = !isDark;
    el.themeIconMoon.hidden = isDark;
    el.themeQuickBtn.title = isDark ? "ライトモードに切替" : "ダークモードに切替";

    for (const radio of el.themeRadios) {
      radio.checked = radio.value === (themeMode || "system");
    }
    for (const radio of el.sizeRadios) {
      radio.checked = radio.value === (bubbleSize || "medium");
    }
  }

  function showNotice(message) {
    el.noticeText.textContent = message;
    el.noticeBanner.hidden = false;
  }

  function hideNotice() {
    el.noticeBanner.hidden = true;
    el.noticeText.textContent = "";
  }

  function scrollToBottom() {
    el.chatScroll.scrollTop = el.chatScroll.scrollHeight;
  }

  function updateEmptyState() {
    el.emptyState.hidden = el.chatList.childElementCount > 0;
  }

  function setTypingStage(stage) {
    const isLoading = stage === "loading_model";
    el.typingLabel.textContent = isLoading ? "モデル読み込み中" : "入力中";
    el.typingBubble.classList.toggle("is-loading", isLoading);
  }

  function setTypingVisible(visible, stage = "thinking") {
    if (visible) {
      setTypingStage(stage);
    }
    el.typingRow.hidden = !visible;
    if (visible) {
      scrollToBottom();
    }
  }

  function setDebounceHint(text) {
    el.debounceHint.textContent = text;
  }

  function createMessageGroup(role) {
    const group = document.createElement("div");
    group.className = `message-group ${role}`;

    const stack = document.createElement("div");
    stack.className = "bubble-stack";
    group.appendChild(stack);

    el.chatList.appendChild(group);
    updateEmptyState();
    return stack;
  }

  function appendBubble(stack, role, text) {
    const bubble = document.createElement("div");
    bubble.className = `bubble ${role}`;
    // XSS対策: 常に textContent のみを使用
    bubble.textContent = text;
    stack.appendChild(bubble);
    scrollToBottom();
  }

  function renderFullHistory(messages) {
    el.chatList.replaceChildren();
    state.activeUserGroupStack = null;

    for (const msg of messages) {
      const stack = createMessageGroup(msg.role);
      const bubbles = Array.isArray(msg.bubbles) && msg.bubbles.length > 0
        ? msg.bubbles
        : [msg.text];
      for (const text of bubbles) {
        appendBubble(stack, msg.role, text);
      }
    }

    updateEmptyState();
    scrollToBottom();
  }

  function applyAppState(payload) {
    state.config = {
      ...state.config,
      ...payload.config,
    };
    state.windowLimit = payload.window_limit ?? 12;

    const isLocal = state.config.mode === "local";
    el.modeBadge.textContent = state.config.mode;
    el.modeBadge.className = `mode-badge ${isLocal ? "mode-local" : "mode-dummy"}`;
    el.statusLine.textContent = isLocal
      ? `ローカルGGUF推論・直近${state.windowLimit}発言まで記憶`
      : `ダミーモード（テンポ確認用）・直近${state.windowLimit}発言まで記憶`;

    for (const radio of el.modeRadios) {
      radio.checked = radio.value === state.config.mode;
    }
    el.localFields.hidden = !isLocal;
    el.modelPathInput.value = state.config.model_path ?? "";
    el.serverPathInput.value = state.config.server_binary_path ?? "";
    el.serverStatusText.textContent = `推論プロセス: ${payload.server_status}`;
    el.dataDirText.textContent = `データ保存先: ${payload.data_dir}`;

    applyVisualPreferences(state.config.theme, state.config.bubble_size);
  }

  function autoResizeTextarea() {
    el.messageInput.style.height = "auto";
    el.messageInput.style.height = `${Math.min(el.messageInput.scrollHeight, 120)}px`;
  }

  // 吹き出し間の自然な時間差を文字数から計算
  function calcBubbleDelayMs(text) {
    const base = MIN_BUBBLE_DELAY_MS + text.length * 24;
    const jitter = Math.floor(Math.random() * 140);
    return Math.min(base + jitter, MAX_BUBBLE_DELAY_MS);
  }

  function scheduleDebouncedFlush() {
    if (state.debounceTimerId !== null) {
      window.clearTimeout(state.debounceTimerId);
      state.debounceTimerId = null;
    }

    if (state.pendingUserBubbles.length === 0) {
      setDebounceHint("");
      return;
    }

    setDebounceHint("連投まとめ中…（1.5秒後に返答）");

    const scheduledToken = state.sessionToken;
    state.debounceTimerId = window.setTimeout(() => {
      state.debounceTimerId = null;
      if (scheduledToken !== state.sessionToken) {
        return;
      }
      if (!state.isProcessingTurn) {
        void flushPendingTurn();
      }
    }, DEBOUNCE_MS);
  }

  async function flushPendingTurn() {
    if (state.isProcessingTurn || state.pendingUserBubbles.length === 0) {
      return;
    }
    if (!invoke) {
      showNotice("Tauri IPC が利用できません。`npm run dev` でアプリとして起動してください。");
      return;
    }

    const turnToken = state.sessionToken;
    const batch = state.pendingUserBubbles.splice(0, state.pendingUserBubbles.length);
    state.activeUserGroupStack = null;
    state.isProcessingTurn = true;
    setDebounceHint("");
    hideNotice();
    setTypingVisible(true);

    try {
      const response = await invoke("send_user_turn", { messages: batch });

      // 応答待ちの間に会話リセットが押されていた場合は破棄
      if (turnToken !== state.sessionToken || response.discarded) {
        return;
      }

      el.serverStatusText.textContent = `推論プロセス: ${response.server_status}`;

      const bubbles = Array.isArray(response.bubbles) ? response.bubbles : [];
      if (bubbles.length > 0) {
        const aiStack = createMessageGroup("assistant");

        for (let i = 0; i < bubbles.length; i += 1) {
          if (turnToken !== state.sessionToken) {
            return;
          }

          if (i > 0) {
            setTypingVisible(true);
            await sleep(calcBubbleDelayMs(bubbles[i]));
            if (turnToken !== state.sessionToken) {
              return;
            }
          }

          setTypingVisible(false);
          appendBubble(aiStack, "assistant", bubbles[i]);
        }
      }
    } catch (err) {
      if (turnToken === state.sessionToken) {
        setTypingVisible(false);
        showNotice(typeof err === "string" ? err : String(err));
      }
    } finally {
      if (turnToken === state.sessionToken) {
        setTypingVisible(false);
      }
      state.isProcessingTurn = false;

      if (turnToken === state.sessionToken && state.pendingUserBubbles.length > 0) {
        scheduleDebouncedFlush();
      }
    }
  }

  function handleUserSubmit() {
    const raw = el.messageInput.value;
    const text = raw.trim();
    if (!text) {
      return;
    }

    el.messageInput.value = "";
    autoResizeTextarea();
    hideNotice();

    if (!state.activeUserGroupStack) {
      state.activeUserGroupStack = createMessageGroup("user");
    }
    appendBubble(state.activeUserGroupStack, "user", text);

    state.pendingUserBubbles.push(text);
    scheduleDebouncedFlush();
  }

  async function handleResetConversation() {
    if (!invoke) {
      return;
    }

    state.sessionToken += 1;
    if (state.debounceTimerId !== null) {
      window.clearTimeout(state.debounceTimerId);
      state.debounceTimerId = null;
    }
    state.pendingUserBubbles = [];
    state.activeUserGroupStack = null;
    setDebounceHint("");
    setTypingVisible(false);
    hideNotice();

    try {
      const payload = await invoke("reset_conversation");
      applyAppState(payload);
      renderFullHistory(payload.messages);
    } catch (err) {
      showNotice(`会話リセットに失敗しました: ${err}`);
    }
  }

  function toggleSettingsPanel(forceOpen) {
    const nextOpen = typeof forceOpen === "boolean" ? forceOpen : el.settingsPanel.hidden;
    el.settingsPanel.hidden = !nextOpen;
    el.settingsToggleBtn.setAttribute("aria-expanded", String(nextOpen));
  }

  async function saveUiPreferences(nextTheme, nextSize) {
    state.config.theme = nextTheme;
    state.config.bubble_size = nextSize;
    applyVisualPreferences(nextTheme, nextSize);

    if (!invoke) {
      return;
    }

    try {
      const payload = await invoke("update_ui_preferences", {
        payload: {
          theme: nextTheme,
          bubble_size: nextSize,
        },
      });
      applyAppState(payload);
    } catch (err) {
      showNotice(`表示設定の保存に失敗しました: ${err}`);
    }
  }

  async function handleSaveSettings() {
    if (!invoke) {
      return;
    }

    let selectedMode = "dummy";
    for (const radio of el.modeRadios) {
      if (radio.checked) {
        selectedMode = radio.value;
        break;
      }
    }

    try {
      hideNotice();
      const payload = await invoke("update_settings", {
        payload: {
          mode: selectedMode,
          model_path: el.modelPathInput.value,
          server_binary_path: el.serverPathInput.value,
          theme: state.config.theme,
          bubble_size: state.config.bubble_size,
        },
      });
      applyAppState(payload);
      toggleSettingsPanel(false);
    } catch (err) {
      showNotice(`設定の保存に失敗しました: ${err}`);
    }
  }

  async function handlePickFile(kind, targetInput) {
    if (!invoke) {
      return;
    }
    try {
      const picked = await invoke("pick_local_file", { kind });
      if (picked) {
        targetInput.value = picked;
      }
    } catch (err) {
      showNotice(`ファイル選択に失敗しました: ${err}`);
    }
  }

  async function handleOpenDataFolder(kind) {
    if (!invoke) {
      return;
    }
    try {
      await invoke("open_data_folder", { kind });
    } catch (err) {
      showNotice(`フォルダを開けませんでした: ${err}`);
    }
  }

  function bindEvents() {
    el.chatForm.addEventListener("submit", (event) => {
      event.preventDefault();
      handleUserSubmit();
    });

    el.messageInput.addEventListener("input", autoResizeTextarea);

    el.messageInput.addEventListener("keydown", (event) => {
      // 日本語IME変換中の Enter 誤送信を防止
      if (event.isComposing || event.keyCode === 229) {
        return;
      }
      if (event.key === "Enter" && !event.shiftKey) {
        event.preventDefault();
        handleUserSubmit();
      }
    });

    el.themeQuickBtn.addEventListener("click", () => {
      const currentEffective = resolveEffectiveTheme(state.config.theme);
      const nextTheme = currentEffective === "dark" ? "light" : "dark";
      void saveUiPreferences(nextTheme, state.config.bubble_size);
    });

    for (const radio of el.themeRadios) {
      radio.addEventListener("change", () => {
        if (radio.checked) {
          void saveUiPreferences(radio.value, state.config.bubble_size);
        }
      });
    }

    for (const radio of el.sizeRadios) {
      radio.addEventListener("change", () => {
        if (radio.checked) {
          void saveUiPreferences(state.config.theme, radio.value);
        }
      });
    }

    if (darkMediaQuery && darkMediaQuery.addEventListener) {
      darkMediaQuery.addEventListener("change", () => {
        if (state.config.theme === "system") {
          applyVisualPreferences(state.config.theme, state.config.bubble_size);
        }
      });
    }

    el.resetBtn.addEventListener("click", () => {
      void handleResetConversation();
    });

    el.settingsToggleBtn.addEventListener("click", () => {
      toggleSettingsPanel();
    });

    el.settingsCloseBtn.addEventListener("click", () => {
      toggleSettingsPanel(false);
    });

    el.settingsSaveBtn.addEventListener("click", () => {
      void handleSaveSettings();
    });

    for (const radio of el.modeRadios) {
      radio.addEventListener("change", () => {
        el.localFields.hidden = radio.value !== "local";
      });
    }

    el.pickModelBtn.addEventListener("click", () => {
      void handlePickFile("model", el.modelPathInput);
    });

    el.openModelsDirBtn.addEventListener("click", () => {
      void handleOpenDataFolder("models");
    });

    el.pickServerBtn.addEventListener("click", () => {
      void handlePickFile("server", el.serverPathInput);
    });

    el.openBinDirBtn.addEventListener("click", () => {
      void handleOpenDataFolder("bin");
    });

    el.openDataDirBtn.addEventListener("click", () => {
      void handleOpenDataFolder("data");
    });

    el.noticeCloseBtn.addEventListener("click", hideNotice);
  }

  async function init() {
    applyVisualPreferences(state.config.theme, state.config.bubble_size);
    bindEvents();

    if (!invoke) {
      showNotice("Tauri ランタイム外で開かれています。`npm run dev` から起動してください。");
      return;
    }

    try {
      if (listenEvent) {
        await listenEvent("inference-stage", (event) => {
          const stage = event?.payload?.stage;
          if (state.isProcessingTurn && (stage === "loading_model" || stage === "thinking")) {
            setTypingVisible(true, stage);
          }
        });
      }

      const payload = await invoke("get_app_state");
      applyAppState(payload);
      renderFullHistory(payload.messages);
      el.messageInput.focus();
    } catch (err) {
      showNotice(`初期状態の読み込みに失敗しました: ${err}`);
    }
  }

  window.addEventListener("DOMContentLoaded", () => {
    void init();
  });
})();
