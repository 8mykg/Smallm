use crate::config::write_json_pretty;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// Phase 1 のスライディングウィンドウ保持件数（要件: 直近 10〜15 発言）
pub const DEFAULT_WINDOW_LIMIT: usize = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MessageRole {
    User,
    Assistant,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub id: u64,
    pub role: MessageRole,
    pub bubbles: Vec<String>,
    pub text: String,
    pub timestamp_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedConversation {
    next_id: u64,
    messages: Vec<ChatMessage>,
}

/// 直近 N 発言のみを保持するスライディングウィンドウ会話管理
#[derive(Debug, Clone)]
pub struct ConversationStore {
    window_limit: usize,
    next_id: u64,
    messages: Vec<ChatMessage>,
}

impl ConversationStore {
    pub fn new(window_limit: usize) -> Self {
        Self {
            window_limit: window_limit.max(1),
            next_id: 1,
            messages: Vec::new(),
        }
    }

    pub fn load_or_new(path: &Path, window_limit: usize) -> Self {
        let mut store = Self::new(window_limit);
        if let Ok(content) = fs::read_to_string(path) {
            if let Ok(persisted) = serde_json::from_str::<PersistedConversation>(&content) {
                store.next_id = persisted.next_id.max(1);
                store.messages = persisted.messages;
                store.trim_to_window();
            }
        }
        store
    }

    pub fn save_to_file(&self, path: &Path) -> Result<(), String> {
        let persisted = PersistedConversation {
            next_id: self.next_id,
            messages: self.messages.clone(),
        };
        write_json_pretty(path, &persisted)
    }

    pub fn window_limit(&self) -> usize {
        self.window_limit
    }

    pub fn messages(&self) -> &[ChatMessage] {
        &self.messages
    }

    /// 連投デバウンスでまとまったユーザー入力を 1 発言として追加する
    pub fn push_user_turn(&mut self, parts: Vec<String>) -> Option<ChatMessage> {
        let cleaned: Vec<String> = parts
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if cleaned.is_empty() {
            return None;
        }
        let text = cleaned.join("\n");
        let msg = ChatMessage {
            id: self.allocate_id(),
            role: MessageRole::User,
            bubbles: cleaned,
            text,
            timestamp_ms: now_epoch_ms(),
        };
        self.messages.push(msg.clone());
        self.trim_to_window();
        Some(msg)
    }

    /// バリデーション済みの吹き出し配列を AI の 1 発言として追加する
    pub fn push_assistant_turn(&mut self, bubbles: Vec<String>) -> ChatMessage {
        let text = bubbles.join("\n");
        let msg = ChatMessage {
            id: self.allocate_id(),
            role: MessageRole::Assistant,
            bubbles,
            text,
            timestamp_ms: now_epoch_ms(),
        };
        self.messages.push(msg.clone());
        self.trim_to_window();
        msg
    }

    /// 会話履歴を全消去する
    pub fn reset(&mut self) {
        self.messages.clear();
    }

    fn allocate_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        id
    }

    fn trim_to_window(&mut self) {
        if self.messages.len() > self.window_limit {
            let overflow = self.messages.len() - self.window_limit;
            self.messages.drain(0..overflow);
        }
    }
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_sliding_window_limit() {
        let mut store = ConversationStore::new(12);
        for i in 1..=20 {
            if i % 2 == 1 {
                store.push_user_turn(vec![format!("user-{i}")]);
            } else {
                store.push_assistant_turn(vec![format!("bot-{i}")]);
            }
        }
        assert_eq!(store.messages().len(), 12);
        assert_eq!(store.messages().first().unwrap().text, "user-9");
        assert_eq!(store.messages().last().unwrap().text, "bot-20");
    }

    #[test]
    fn merges_debounced_user_parts_into_single_message() {
        let mut store = ConversationStore::new(DEFAULT_WINDOW_LIMIT);
        let msg = store
            .push_user_turn(vec!["おつ".into(), "  ".into(), "今日ねむい".into()])
            .unwrap();
        assert_eq!(msg.bubbles, vec!["おつ", "今日ねむい"]);
        assert_eq!(msg.text, "おつ\n今日ねむい");
        assert_eq!(store.messages().len(), 1);
    }

    #[test]
    fn resets_conversation_history() {
        let mut store = ConversationStore::new(DEFAULT_WINDOW_LIMIT);
        store.push_user_turn(vec!["やっほー".into()]);
        store.push_assistant_turn(vec!["おっす！".into()]);
        assert_eq!(store.messages().len(), 2);

        store.reset();
        assert!(store.messages().is_empty());
    }
}
