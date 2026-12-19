use crate::config::InferenceMode;
use crate::inference::{InferenceBackend, InferenceRequest, RawInferenceOutput};
use crate::validator::UI_MAX_BUBBLES;
use rand::Rng;
use serde_json::json;
use std::time::Duration;

/// UI・会話テンポ確認用のダミー推論バックエンド
/// 15〜30文字前後の短い日常相槌や軽口を 1〜5 個の吹き出し（JSON形式）で返す
pub struct DummyBackend;

impl DummyBackend {
    pub fn new() -> Self {
        Self
    }

    pub fn pick_reply_bubbles(&self, latest_user_text: &str) -> Vec<String> {
        let mut rng = rand::thread_rng();
        let lower = latest_user_text.to_lowercase();

        let pool: &[&[&str]] = if contains_any(&lower, &["おはよう", "おっす", "やっほ", "こんにちは", "こんちは", "こんばんは", "ハロー"]) {
            GREETING_REPLIES
        } else if contains_any(&lower, &["眠い", "ねむ", "寝不足", "徹夜", "ねたい", "寝たい"]) {
            SLEEPY_REPLIES
        } else if contains_any(&lower, &["疲れた", "つかれ", "しんど", "だる", "無理", "むり"]) {
            TIRED_REPLIES
        } else if contains_any(&lower, &["腹減", "はらへ", "ごはん", "ご飯", "昼", "夕飯", "晩飯", "ラーメン", "カレー", "食"]) {
            FOOD_REPLIES
        } else if contains_any(&lower, &["?", "？", "どう思う", "どっち", "なに", "何"]) {
            QUESTION_REPLIES
        } else {
            CASUAL_REPLIES
        };

        let idx = rng.gen_range(0..pool.len());
        pool[idx].iter().map(|s| (*s).to_string()).collect()
    }
}

impl InferenceBackend for DummyBackend {
    fn mode(&self) -> InferenceMode {
        InferenceMode::Dummy
    }

    async fn generate(&self, req: &InferenceRequest) -> Result<RawInferenceOutput, String> {
        // 「入力中…」表示のテンポを確認しやすいように短い待ち時間を入れる
        let delay_ms = {
            let mut rng = rand::thread_rng();
            rng.gen_range(380..=680)
        };
        tokio::time::sleep(Duration::from_millis(delay_ms)).await;

        let bubbles = self.pick_reply_bubbles(&req.latest_user_text);
        let raw_text = json!({ "bubbles": bubbles }).to_string();

        Ok(RawInferenceOutput {
            raw_text,
            max_bubbles: UI_MAX_BUBBLES,
        })
    }

    fn shutdown_blocking(&self) {
        // dummy モードは子プロセスを持たないため処理不要
    }
}

fn contains_any(text: &str, keywords: &[&str]) -> bool {
    keywords.iter().any(|kw| text.contains(kw))
}

const GREETING_REPLIES: &[&[&str]] = &[
    &["おっす〜！", "今日もゆるっと生きよ"],
    &["やっほー！元気してる？"],
    &["おつ〜！", "ちょうど暇してたところ笑", "なんか面白いことあった？"],
    &["あ、きたきた！", "今日どんな感じ〜？"],
];

const SLEEPY_REPLIES: &[&[&str]] = &[
    &["うわめっちゃわかる", "今日なんか重力重くない？"],
    &["それもう15分だけ寝よ？", "いや30分いっちゃうやつか笑"],
    &["わかる〜眠気やばいよね", "コーヒー入れる？", "それとも布団と和解する？"],
    &["ねむいの伝染してきたんだが笑"],
];

const TIRED_REPLIES: &[&[&str]] = &[
    &["おつかれさま〜！", "今日はもう強制終了でいいやつ"],
    &["うわそれはしんどいな", "とりあえず深呼吸してだらだらしようぜ"],
    &["毎日えらいよほんと", "甘いものでも買って帰ろ？", "自分へのご褒美だいじ"],
    &[
        "おつかれ〜！",
        "わかる、電池切れる日あるよね",
        "今日はもう何もしない権利を発動しよ",
        "あったかいもん飲んで休も〜",
    ],
];

const FOOD_REPLIES: &[&[&str]] = &[
    &["飯の話すると一気に腹減る笑", "今なに食べたい気分？"],
    &["ラーメンかカレーの二択じゃない？", "あっさり気分ならうどんもあり"],
    &["コンビニの新作チェックしに行くのもアリ", "結局いつもの買っちゃうんだけどね笑"],
    &[
        "お、めしタイムだ！",
        "がっつり系いく？",
        "それとも軽めにする？",
        "なんか聞いてたらこっちまで腹減ってきた笑",
    ],
];

const QUESTION_REPLIES: &[&[&str]] = &[
    &["んー、直感でいい方いっちゃお！", "迷うときってだいたい最初の方なんだよね"],
    &["それちょっと気になるな", "もうちょい詳しく聞かせて〜"],
    &["あーわかる悩むやつだ", "コスパ重視かテンション重視かだな", "今日はテンション優先でよくない？"],
];

const CASUAL_REPLIES: &[&[&str]] = &[
    &["それな〜！"],
    &["わかりみ深すぎる笑", "ほんとそれだよね"],
    &["え、めっちゃいいじゃん！", "なんか聞いてて楽しくなってきた"],
    &["あーそれあるあるだわ", "ついやっちゃうやつね笑"],
    &["ほほう、なるほどね〜", "で、そのあとどうなったの？"],
    &["わかる、めっちゃわかる", "ちょうど同じようなこと考えてたわ"],
    &[
        "おっ、いいね〜！",
        "そういう何気ない話すきだわ",
        "テンポよく雑談できるのやっぱ楽だよね",
    ],
    &[
        "わかる〜！",
        "それ今日いちばん共感したかも",
        "なんか急に気楽になったわ笑",
        "たまにはこういう息抜きいるよね",
        "またいつでも適当に投げて〜",
    ],
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::validator::{validate_response, ValidationOptions, DEFAULT_MAX_CHARS_PER_BUBBLE};

    #[test]
    fn dummy_replies_pass_validation_without_fallback() {
        let backend = DummyBackend::new();
        for sample in ["おはよう", "眠い", "疲れた", "腹減った", "どう思う？", "なんか暇"] {
            let bubbles = backend.pick_reply_bubbles(sample);
            let raw = json!({ "bubbles": bubbles }).to_string();
            let res = validate_response(
                &raw,
                ValidationOptions {
                    max_bubbles: UI_MAX_BUBBLES,
                    max_chars_per_bubble: DEFAULT_MAX_CHARS_PER_BUBBLE,
                },
            );
            assert!(!res.used_fallback);
            assert!(!res.bubbles.is_empty());
            assert!(res.bubbles.len() <= UI_MAX_BUBBLES);
        }
    }
}
