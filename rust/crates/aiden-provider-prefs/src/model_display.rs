//! Port of `renderer/lib/model-display.ts`: a readable label for a model id plus its local
//! quantization/format tag. The TS lookahead patterns are matched by hand with the same
//! semantics (ASCII `\b` and `\d`, case-insensitive families, global non-overlapping scans).

use std::sync::LazyLock;

use regex::Regex;

use crate::types::ModelInfo;

#[allow(clippy::expect_used, reason = "constant patterns")]
static FORMAT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)[\s._:-](MLX|GGUF|GGML|FP16|BF16|F16|INT8|AWQ|GPTQ|Q[0-9](?:_[A-Z0-9]+)*)$").expect("valid")
});
#[allow(clippy::expect_used, reason = "constant patterns")]
static SIZE_TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^[0-9]+(?:\.[0-9]+)?[bkm]$").expect("valid"));
#[allow(clippy::expect_used, reason = "constant patterns")]
static ACTIVE_SIZE_TOKEN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^[a-z][0-9]+(?:\.[0-9]+)?[bm]$").expect("valid"));
#[allow(clippy::expect_used, reason = "constant patterns")]
static VERSION_TOKEN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^[vkmq][0-9]+(?:\.[0-9]+)?$").expect("valid"));

const SPLIT_VERSION_FAMILIES: [&str; 6] = ["claude", "gemini", "gpt", "llama", "mistral", "qwen"];
const JOINED_VERSION_FAMILIES: [&str; 5] = ["gemma", "llama", "mixtral", "phi", "qwen"];

fn canonical_token(lower: &str) -> Option<&'static str> {
    Some(match lower {
        "ai" => "AI",
        "claude" => "Claude",
        "deepseek" => "DeepSeek",
        "gemini" => "Gemini",
        "gemma" => "Gemma",
        "glm" => "GLM",
        "gpt" => "GPT",
        "kimi" => "Kimi",
        "llama" => "Llama",
        "minimax" => "MiniMax",
        "mistral" => "Mistral",
        "mtp" => "MTP",
        "moonshot" => "Moonshot",
        "qat" => "QAT",
        "qwen" => "Qwen",
        "ud" => "UD",
        "vl" => "VL",
        _ => return None,
    })
}

fn upper_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

fn format_token(value: &str) -> String {
    let lower = value.to_lowercase();
    if let Some(canonical) = canonical_token(&lower) {
        return canonical.to_owned();
    }
    let chars: Vec<char> = value.chars().collect();
    if SIZE_TOKEN.is_match(value) && !chars.is_empty() {
        let (head, last) = chars.split_at(chars.len() - 1);
        return head.iter().collect::<String>() + &last.iter().collect::<String>().to_uppercase();
    }
    if ACTIVE_SIZE_TOKEN.is_match(value) && chars.len() >= 2 {
        let middle: String = chars[1..chars.len() - 1].iter().collect();
        let first = chars[0].to_uppercase().collect::<String>();
        let last = chars[chars.len() - 1].to_uppercase().collect::<String>();
        return format!("{first}{middle}{last}");
    }
    if VERSION_TOKEN.is_match(value) {
        return value.to_uppercase();
    }
    upper_first(&lower)
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn digits_at(bytes: &[u8], at: usize) -> usize {
    bytes[at..].iter().take_while(|b| b.is_ascii_digit()).count()
}

/// The family at `at` (case-insensitive) after an ASCII word boundary.
fn family_at(s: &str, at: usize, families: &[&str]) -> Option<usize> {
    let bytes = s.as_bytes();
    if at > 0 && is_word_byte(bytes[at - 1]) {
        return None;
    }
    families.iter().find(|f| s.get(at..at + f.len()).is_some_and(|w| w.eq_ignore_ascii_case(f))).map(|f| f.len())
}

/// `.replace(/(?:^|[-_])20\d{6}(?=$|[-_])/gu, "-")`.
fn replace_date_segments(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::new();
    let mut copied = 0;
    let mut i = 0;
    while i <= bytes.len() {
        let date_at = |start: usize| {
            start + 8 <= bytes.len()
                && &bytes[start..start + 2] == b"20"
                && bytes[start + 2..start + 8].iter().all(u8::is_ascii_digit)
                && (start + 8 == bytes.len() || matches!(bytes[start + 8], b'-' | b'_'))
        };
        let matched = if i == 0 && date_at(0) {
            Some(8)
        } else if i < bytes.len() && matches!(bytes[i], b'-' | b'_') && date_at(i + 1) {
            Some(9)
        } else {
            None
        };
        match matched {
            Some(len) => {
                out.push_str(&s[copied..i]);
                out.push('-');
                i += len;
                copied = i;
            }
            None => i += 1,
        }
    }
    out.push_str(&s[copied..]);
    out
}

/// `.replace(/\b(claude|...)-(\d+)-(\d+)(?=-|$)/giu, "$1-$2.$3")`.
fn replace_split_versions(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::new();
    let mut copied = 0;
    let mut i = 0;
    while i < bytes.len() {
        if let Some(len) = family_at(s, i, &SPLIT_VERSION_FAMILIES) {
            let mut j = i + len;
            if bytes.get(j) == Some(&b'-') {
                let major = digits_at(bytes, j + 1);
                if major > 0 && bytes.get(j + 1 + major) == Some(&b'-') {
                    let minor_at = j + 2 + major;
                    let minor = digits_at(bytes, minor_at);
                    let end = minor_at + minor;
                    if minor > 0 && (end == bytes.len() || bytes[end] == b'-') {
                        out.push_str(&s[copied..i]);
                        j += 1;
                        out.push_str(&format!("{}-{}.{}", &s[i..i + len], &s[j..j + major], &s[minor_at..end]));
                        i = end;
                        copied = end;
                        continue;
                    }
                }
            }
        }
        i += 1;
    }
    out.push_str(&s[copied..]);
    out
}

/// `.replace(/\b(gemma|llama|mixtral|phi|qwen)(\d)/giu, "$1-$2")`.
fn replace_joined_versions(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::new();
    let mut copied = 0;
    let mut i = 0;
    while i < bytes.len() {
        if let Some(len) = family_at(s, i, &JOINED_VERSION_FAMILIES)
            && bytes.get(i + len).is_some_and(u8::is_ascii_digit)
        {
            out.push_str(&s[copied..i + len]);
            out.push('-');
            out.push(char::from(bytes[i + len]));
            i += len + 1;
            copied = i;
            continue;
        }
        i += 1;
    }
    out.push_str(&s[copied..]);
    out
}

/// `humanizeModelId`: a readable fallback for local or newly released ids.
pub fn humanize_model_id(model_id: &str) -> String {
    let leaf = model_id.rsplit('/').next().unwrap_or(model_id);
    let without_date = replace_date_segments(leaf);
    let with_versions = replace_joined_versions(&replace_split_versions(&without_date));
    let words: Vec<String> = with_versions.split(['-', '_', ':']).filter(|w| !w.is_empty()).map(format_token).collect();
    let joined = words.join(" ");
    if joined.is_empty() { model_id.to_owned() } else { joined }
}

/// `ModelDisplay`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelDisplay {
    pub label: String,
    pub format: Option<String>,
}

/// `resolveModelDisplay`: models.dev's canonical name when known, keeping local format tags.
pub fn resolve_model_display(model_id: &str, info: Option<&ModelInfo>) -> ModelDisplay {
    let found = FORMAT_RE.captures(model_id);
    let base_id = found.as_ref().and_then(|c| c.get(0)).map_or(model_id, |m| &model_id[..m.start()]);
    let official = info.and_then(|i| i.name.as_deref()).map(aiden_shared::js::trim).filter(|n| !n.is_empty());
    ModelDisplay {
        label: official.map_or_else(|| humanize_model_id(base_id), str::to_owned),
        format: found.and_then(|c| c.get(1)).map(|m| m.as_str().to_uppercase()),
    }
}
