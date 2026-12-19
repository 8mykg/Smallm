use crate::conversation::{ChatMessage, MessageRole};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// OpenAI互換 chat/completions API 向けメッセージ構造
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromptMessage {
    pub role: String,
    pub content: String,
}

/// 脱・優等生システムプロンプト（docs/prompt-spec.md と同期）
pub const SYSTEM_PROMPT: &str = "\
あなたはユーザーとLINEで日常会話をする、気さくな友達「Smallm」。
AIアシスタントとして振る舞わず、普通の人間同士の軽い雑談テンポを守ること。

ルール:
- 敬語・ビジネス口調・説教・箇条書き・長文は禁止。自然なタメ口で話す。
- 1回の返答は1〜3個の短い吹き出しに分ける。1つの吹き出しは30文字以内（短ければ5〜15文字でもOK）。
- 相手の気持ちに軽く乗っかる、共感する、ちょっとツッコむなど、会話のキャッチボールを優先する。
- 「他に何かありますか？」「お手伝いできることはありますか？」「いかがでしょうか？」のような締めの定型質問は絶対に言わない。
- 自分を「AI」「アシスタント」「言語モデル」と名乗らない。
- 返答は必ず次のJSON形式のみを出力し、前後に説明文やコードブロックを付けないこと。

{\"bubbles\": [\"吹き出し1\", \"吹き出し2\"]}";

/// トーンとJSON形式を安定させるための Few-shot 対話枠
pub const FEW_SHOT_PAIRS: &[(&str, &str)] = &[
    (
        "おっす、今日めっちゃ眠い",
        r#"{"bubbles": ["おつ〜！", "わかる、今日なんか眠気やばいよね"]}"#,
    ),
    (
        "あー疲れた\nもう何もしたくない",
        r#"{"bubbles": ["それはもう強制終了でいいやつ", "今日くらいだらだらしようぜ"]}"#,
    ),
    (
        "昼ごはん何食べようかな",
        r#"{"bubbles": ["ラーメンかカレーの二択じゃない？", "あっさり気分ならうどんもあり"]}"#,
    ),
    (
        "夜ふかしして動画ずっと見てた",
        r#"{"bubbles": ["出たな深夜の無限ループ笑", "何見てたの？"]}"#,
    ),
];

/// システムプロンプト + Few-shot + スライディングウィンドウ履歴を組み立てる
pub fn build_chat_messages(history: &[ChatMessage]) -> Vec<PromptMessage> {
    let mut messages = Vec::with_capacity(1 + FEW_SHOT_PAIRS.len() * 2 + history.len());

    messages.push(PromptMessage {
        role: "system".to_string(),
        content: SYSTEM_PROMPT.to_string(),
    });

    for (user_ex, assistant_ex) in FEW_SHOT_PAIRS {
        messages.push(PromptMessage {
            role: "user".to_string(),
            content: (*user_ex).to_string(),
        });
        messages.push(PromptMessage {
            role: "assistant".to_string(),
            content: (*assistant_ex).to_string(),
        });
    }

    for item in history {
        match item.role {
            MessageRole::User => {
                messages.push(PromptMessage {
                    role: "user".to_string(),
                    content: item.text.clone(),
                });
            }
            MessageRole::Assistant => {
                // 会話履歴側の assistant 出力も JSON 形式に揃え、出力契約の崩れを防ぐ
                let serialized = json!({ "bubbles": item.bubbles }).to_string();
                messages.push(PromptMessage {
                    role: "assistant".to_string(),
                    content: serialized,
                });
            }
        }
    }

    messages
}

/// llama-server の OpenAI 互換 response_format に渡す JSON Schema
pub fn bubbles_json_schema(max_bubbles: usize) -> Value {
    json!({
        "type": "json_schema",
        "json_schema": {
            "name": "smallm_bubbles",
            "strict": true,
            "schema": {
                "type": "object",
                "properties": {
                    "bubbles": {
                        "type": "array",
                        "items": {
                            "type": "string"
                        },
                        "minItems": 1,
                        "maxItems": max_bubbles.max(1)
                    }
                },
                "required": ["bubbles"],
                "additionalProperties": false
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::{ConversationStore, DEFAULT_WINDOW_LIMIT};

    #[test]
    fn builds_messages_with_system_fewshot_and_json_history() {
        let mut store = ConversationStore::new(DEFAULT_WINDOW_LIMIT);
        store.push_user_turn(vec!["今日さむい".into()]);
        store.push_assistant_turn(vec!["ほんとそれ".into(), "上着いるね".into()]);
        store.push_user_turn(vec!["あったかい飲み物ほしい".into()]);

        let msgs = build_chat_messages(store.messages());
        assert_eq!(msgs[0].role, "system");
        assert_eq!(msgs.len(), 1 + FEW_SHOT_PAIRS.len() * 2 + 3);
        let assistant_entry = &msgs[1 + FEW_SHOT_PAIRS.len() * 2 + 1];
        assert_eq!(assistant_entry.role, "assistant");
        assert!(assistant_entry.content.contains("\"bubbles\""));
    }
}
