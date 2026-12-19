use serde::Deserialize;

/// local モード推論時の既定最大吹き出し数（要件: 1〜3 要素）
pub const DEFAULT_MAX_BUBBLES: usize = 3;
/// UI 側が時間差表示する最大吹き出し数（dummy テンポ確認でも使用）
pub const UI_MAX_BUBBLES: usize = 5;
/// 1 吹き出しあたりの文字数目安（要件: 30 文字目安）
pub const DEFAULT_MAX_CHARS_PER_BUBBLE: usize = 30;
/// 長文検知の閾値（目安の2倍超で警告）
const LONG_TEXT_WARNING_CHARS: usize = 60;

/// 優等生な質問締め・AI自称・過剰敬語の検知パターン（docs/prompt-spec.md と同期）
const NG_PATTERNS: &[&str] = &[
    "他に何かありますか",
    "他に何かお手伝い",
    "他にも何か",
    "何かお手伝いできることは",
    "お手伝いできることがあれば",
    "ご質問があれば",
    "ご質問等ございましたら",
    "ご不明な点がございましたら",
    "お気軽にお尋ね",
    "お気軽にご相談",
    "何でも聞いてください",
    "なんでも聞いてね",
    "いかがでしょうか",
    "いかがですか？",
    "いかがですか?",
    "お力になれれば",
    "参考になれば幸いです",
    "AIアシスタント",
    "AIとして",
    "言語モデルとして",
    "大規模言語モデル",
    "承知いたしました",
    "かしこまりました",
    "申し訳ございませんが",
    "恐れ入りますが",
    "おっしゃる通りです",
    "ご提示いただいた",
    "以下の通りです",
    "まとめると以下の",
];

/// バリデーション失敗・全滅時の安全な友達調フォールバック
const FALLBACK_CANDIDATES: &[&[&str]] = &[
    &["ん？ちょっと頭バグった", "もう一回言って〜"],
    &["あ、ごめん今の聞き逃した！", "もっかい送って"],
    &["おっと、言葉まとまらんかった笑", "どういうこと〜？"],
];

#[derive(Debug, Clone, Copy)]
pub struct ValidationOptions {
    pub max_bubbles: usize,
    pub max_chars_per_bubble: usize,
}

impl Default for ValidationOptions {
    fn default() -> Self {
        Self {
            max_bubbles: DEFAULT_MAX_BUBBLES,
            max_chars_per_bubble: DEFAULT_MAX_CHARS_PER_BUBBLE,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ValidationResult {
    pub bubbles: Vec<String>,
    pub used_fallback: bool,
    pub warnings: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct BubblesPayload {
    bubbles: Vec<String>,
}

/// 推論エンジンの生出力を検証・整形し、安全な 1〜N 吹き出し配列に正規化する
pub fn validate_response(raw: &str, options: ValidationOptions) -> ValidationResult {
    let max_bubbles = options.max_bubbles.max(1);
    let max_chars = options.max_chars_per_bubble.max(10);
    let mut warnings = Vec::new();

    // 1. JSON 形式 {"bubbles": [...]} を優先パース
    let candidates = match parse_bubbles_json(raw) {
        Some(list) => list,
        None => {
            warnings.push("JSONパースに失敗したためフォールバック抽出を試行しました".to_string());
            extract_plain_text_fallback(raw)
        }
    };

    // 2. 後処理（Markdown除去・優等生NG表現検知・長文分割＆文字数制限）
    let mut processed: Vec<String> = Vec::new();
    for item in candidates {
        let cleaned = strip_markdown_and_noise(&item);
        if cleaned.is_empty() {
            continue;
        }

        if cleaned.chars().count() > LONG_TEXT_WARNING_CHARS {
            warnings.push("長文出力を検知し短文へ分割・短縮しました".to_string());
        }

        // 文単位に分割しながら、優等生フレーズを検知・除去する
        let sentences = split_into_short_sentences(&cleaned);
        for sentence in sentences {
            let trimmed = strip_ng_tail(&sentence, &mut warnings);
            if trimmed.is_empty() {
                continue;
            }
            if contains_ng_pattern(&trimmed) {
                warnings.push(format!("優等生・NG表現を除去しました: {trimmed}"));
                continue;
            }

            // 30文字目安の上限チェック（超過時は自然な分割または安全な文字境界トリミング）
            for piece in enforce_char_limit(&trimmed, max_chars, &mut warnings) {
                if !piece.is_empty() {
                    processed.push(piece);
                }
            }
        }
    }

    // 3. 要素数上限クランプ
    if processed.len() > max_bubbles {
        warnings.push(format!(
            "吹き出し数({})が上限({})を超えたため切り詰めました",
            processed.len(),
            max_bubbles
        ));
        processed.truncate(max_bubbles);
    }

    // 4. 空になってしまった場合の安全フォールバック
    if processed.is_empty() {
        warnings.push("有効な吹き出しが得られなかったため安全フォールバックを返却しました".to_string());
        let fallback = pick_fallback(raw, max_bubbles);
        return ValidationResult {
            bubbles: fallback,
            used_fallback: true,
            warnings,
        };
    }

    ValidationResult {
        bubbles: processed,
        used_fallback: false,
        warnings,
    }
}

/// JSON 優先パース（直接 → コードフェンス除去 → 最初の '{' 〜 最後の '}' 抽出）
fn parse_bubbles_json(raw: &str) -> Option<Vec<String>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    if let Ok(payload) = serde_json::from_str::<BubblesPayload>(trimmed) {
        return Some(payload.bubbles);
    }

    let stripped = strip_code_fences(trimmed);
    if let Ok(payload) = serde_json::from_str::<BubblesPayload>(&stripped) {
        return Some(payload.bubbles);
    }

    if let (Some(start), Some(end)) = (stripped.find('{'), stripped.rfind('}')) {
        if start < end {
            let slice = &stripped[start..=end];
            if let Ok(payload) = serde_json::from_str::<BubblesPayload>(slice) {
                return Some(payload.bubbles);
            }
        }
    }

    None
}

fn strip_code_fences(s: &str) -> String {
    let mut text = s.trim().to_string();
    if text.starts_with("```") {
        if let Some(first_nl) = text.find('\n') {
            text = text[first_nl + 1..].to_string();
        }
        if let Some(end_fence) = text.rfind("```") {
            text = text[..end_fence].to_string();
        }
    }
    text.trim().to_string()
}

/// JSON が破損していた場合の安全なプレーンテキスト抽出
fn extract_plain_text_fallback(raw: &str) -> Vec<String> {
    let cleaned = strip_code_fences(raw);
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    // 破損JSONの断片っぽい場合は、無意味なJSON記号をそのまま表示せず空にして安全フォールバックへ委ねる
    let looks_like_broken_json = trimmed.starts_with('{')
        || trimmed.starts_with('[')
        || trimmed.contains("\"bubbles\"")
        || trimmed.contains("'bubbles'");
    if looks_like_broken_json {
        return Vec::new();
    }

    trimmed
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(ToString::to_string)
        .collect()
}

fn strip_markdown_and_noise(input: &str) -> String {
    let mut s = input
        .replace("**", "")
        .replace("__", "")
        .replace('`', "")
        .trim()
        .to_string();

    // 先頭の見出しや箇条書き記号を除去
    for prefix in ["### ", "## ", "# ", "- ", "* ", "・", "• "] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest.trim().to_string();
        }
    }

    // 番号付き箇条書き（"1. ", "2) " など）を除去
    if let Some(rest) = strip_numbered_list_prefix(&s) {
        s = rest.to_string();
    }

    s.trim_matches(|c| c == '"' || c == '「' || c == '」')
        .trim()
        .to_string()
}

fn strip_numbered_list_prefix(s: &str) -> Option<&str> {
    let mut idx = 0;
    for (byte_idx, ch) in s.char_indices() {
        if ch.is_ascii_digit() {
            idx = byte_idx + ch.len_utf8();
        } else if idx > 0 && (ch == '.' || ch == ')' || ch == '、') {
            return Some(s[byte_idx + ch.len_utf8()..].trim_start());
        } else {
            break;
        }
    }
    None
}

/// 改行や句点・感嘆符で文単位に分割する
fn split_into_short_sentences(text: &str) -> Vec<String> {
    let mut result = Vec::new();
    let mut buf = String::new();

    for ch in text.chars() {
        if ch == '\n' || ch == '\r' {
            let trimmed = buf.trim();
            if !trimmed.is_empty() {
                result.push(trimmed.to_string());
            }
            buf.clear();
            continue;
        }
        buf.push(ch);
        if matches!(ch, '。' | '！' | '？' | '!' | '?') {
            let trimmed = buf.trim();
            if !trimmed.is_empty() {
                result.push(trimmed.to_string());
            }
            buf.clear();
        }
    }

    let rest = buf.trim();
    if !rest.is_empty() {
        result.push(rest.to_string());
    }
    result
}

fn contains_ng_pattern(s: &str) -> bool {
    NG_PATTERNS.iter().any(|pat| s.contains(pat))
}

/// 文末に優等生な定型句がくっついている場合は、その手前までを残して救済する
fn strip_ng_tail(sentence: &str, warnings: &mut Vec<String>) -> String {
    let mut current = sentence.trim().to_string();
    for pat in NG_PATTERNS {
        if let Some(pos) = current.find(pat) {
            warnings.push(format!("優等生・NG表現を検知しました: {pat}"));
            let before = current[..pos]
                .trim_end_matches(|c: char| {
                    c.is_whitespace() || matches!(c, '、' | '。' | ',' | '.')
                })
                .trim()
                .to_string();
            current = before;
        }
    }
    current
}

/// 1 吹き出しあたりの文字数目安（既定 30 文字）に収める
fn enforce_char_limit(text: &str, max_chars: usize, warnings: &mut Vec<String>) -> Vec<String> {
    if text.chars().count() <= max_chars {
        return vec![text.to_string()];
    }

    warnings.push(format!(
        "30文字目安を超過した吹き出しを整形しました ({}文字)",
        text.chars().count()
    ));

    // 読点で自然に分けられる場合は 2 分割を試みる
    if text.contains('、') {
        let mut chunks = Vec::new();
        let mut current = String::new();
        for part in text.split('、') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            let candidate = if current.is_empty() {
                part.to_string()
            } else {
                format!("{current}、{part}")
            };
            if candidate.chars().count() <= max_chars {
                current = candidate;
            } else {
                if !current.is_empty() {
                    chunks.push(current);
                }
                current = truncate_with_ellipsis(part, max_chars);
            }
        }
        if !current.is_empty() {
            chunks.push(truncate_with_ellipsis(&current, max_chars));
        }
        if !chunks.is_empty() {
            return chunks;
        }
    }

    vec![truncate_with_ellipsis(text, max_chars)]
}

fn truncate_with_ellipsis(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    let keep = max_chars.saturating_sub(1);
    let prefix: String = text.chars().take(keep).collect();
    format!("{prefix}…")
}

fn pick_fallback(seed_text: &str, max_bubbles: usize) -> Vec<String> {
    let idx = seed_text.len() % FALLBACK_CANDIDATES.len();
    FALLBACK_CANDIDATES[idx]
        .iter()
        .take(max_bubbles.max(1))
        .map(|s| (*s).to_string())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_json_bubbles() {
        let raw = r#"{"bubbles": ["それな！", "今日めっちゃわかるわ"]}"#;
        let res = validate_response(raw, ValidationOptions::default());
        assert!(!res.used_fallback);
        assert_eq!(res.bubbles, vec!["それな！", "今日めっちゃわかるわ"]);
    }

    #[test]
    fn parses_code_fenced_json() {
        let raw = "```json\n{\"bubbles\": [\"おつかれ〜\", \"ゆっくり休も\"]}\n```";
        let res = validate_response(raw, ValidationOptions::default());
        assert!(!res.used_fallback);
        assert_eq!(res.bubbles, vec!["おつかれ〜", "ゆっくり休も"]);
    }

    #[test]
    fn clamps_to_default_max_three_bubbles() {
        let raw = r#"{"bubbles": ["1つ目", "2つ目", "3つ目", "4つ目", "5つ目"]}"#;
        let res = validate_response(raw, ValidationOptions::default());
        assert_eq!(res.bubbles.len(), 3);
        assert_eq!(res.bubbles, vec!["1つ目", "2つ目", "3つ目"]);
    }

    #[test]
    fn removes_polite_assistant_closing_and_keeps_casual_part() {
        let raw = r#"{"bubbles": ["ラーメンいいじゃん！", "他に何かお手伝いできることはありますか？"]}"#;
        let res = validate_response(raw, ValidationOptions::default());
        assert!(!res.used_fallback);
        assert_eq!(res.bubbles, vec!["ラーメンいいじゃん！"]);
        assert!(!res.warnings.is_empty());
    }

    #[test]
    fn trims_inline_polite_closing_tail() {
        let raw = r#"{"bubbles": ["それうまそう、他に何かありますか？"]}"#;
        let res = validate_response(raw, ValidationOptions::default());
        assert!(!res.used_fallback);
        assert_eq!(res.bubbles, vec!["それうまそう"]);
    }

    #[test]
    fn falls_back_safely_on_broken_json() {
        let raw = r#"{"bubbles": ["途中できれた"#;
        let res = validate_response(raw, ValidationOptions::default());
        assert!(res.used_fallback);
        assert!(!res.bubbles.is_empty());
        assert!(res.bubbles.len() <= DEFAULT_MAX_BUBBLES);
    }

    #[test]
    fn enforces_30_char_limit_without_breaking_utf8() {
        let raw = r#"{"bubbles": ["これはとても長い文章になってしまっていて三十文字を余裕で超えてしまっているテストです"]}"#;
        let res = validate_response(raw, ValidationOptions::default());
        assert!(!res.used_fallback);
        for b in &res.bubbles {
            assert!(b.chars().count() <= DEFAULT_MAX_CHARS_PER_BUBBLE);
        }
    }
}
