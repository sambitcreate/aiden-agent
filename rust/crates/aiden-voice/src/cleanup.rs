//! Dictation transcript cleanup prompt, sanitization, and one-off request builder
//! (`main/services/dictation-cleanup-core.ts`).

use aiden_json::{Object, Value, json};

/// System prompt for LLM dictation cleanup.
pub const DICTATION_CLEANUP_SYSTEM_PROMPT: &str = "You clean dictated text. Fix punctuation and casing, remove filler such as um and uh, and keep the speaker's meaning and language. Return only the cleaned transcript.";

/// Timeout in milliseconds for a single cleanup request.
pub const DICTATION_CLEANUP_TIMEOUT_MS: u64 = 12_000;
/// Maximum UTF-16 code units kept from cleanup output.
pub const DICTATION_CLEANUP_MAX_CHARS: usize = 100_000;

/// Build the user prompt for cleaning `transcript`.
#[must_use]
pub fn build_dictation_cleanup_user_prompt(transcript: &str) -> String {
    format!("Clean this dictation:\n\n{transcript}")
}

/// Keep the original transcript when the model returns empty or runaway text; unwrap fenced blocks.
#[must_use]
pub fn sanitize_dictation_cleanup_output(raw: Option<&str>, original: &str) -> String {
    let Some(raw) = raw else {
        return original.to_owned();
    };
    let mut text = raw.trim();
    if text.is_empty() {
        return original.to_owned();
    }
    if let Some(unwrapped) = unwrap_markdown_fence(text) {
        text = unwrapped.trim();
    }
    if text.is_empty() {
        return original.to_owned();
    }
    let max_allowed = (original.encode_utf16().count().saturating_mul(4)).max(8_000);
    if text.encode_utf16().count() > max_allowed {
        return original.to_owned();
    }
    truncate_utf16(text, DICTATION_CLEANUP_MAX_CHARS)
}

fn unwrap_markdown_fence(text: &str) -> Option<&str> {
    let rest = text.strip_prefix("```")?;
    let nl = rest.find('\n')?;
    let lang = rest[..nl].trim_end_matches('\r');
    if !lang.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    let body_and_close = &rest[nl + 1..];
    let body = body_and_close.strip_suffix("```")?;
    let body = body.strip_suffix('\n')?;
    Some(body.strip_suffix('\r').unwrap_or(body))
}

fn truncate_utf16(text: &str, max_units: usize) -> String {
    let mut units = 0usize;
    let mut end = 0usize;
    for (idx, ch) in text.char_indices() {
        let len = ch.len_utf16();
        if units + len > max_units {
            break;
        }
        units += len;
        end = idx + ch.len_utf8();
    }
    text[..end].to_owned()
}

/// Minimal provider descriptor for determining whether cleanup usage is local.
#[derive(Clone, Debug, Default)]
pub struct CleanupProviderInfo {
    /// Provider id.
    pub id: String,
    /// Provider base URL.
    pub base_url: Option<String>,
    /// Explicit deployment (`"local"` or `"cloud"`).
    pub deployment: Option<String>,
}

fn has_numeric_sibling_suffix(rest: &str) -> bool {
    match rest.as_bytes() {
        [b'2'..=b'9'] => true,
        [b'1'..=b'9', tail @ ..] if !tail.is_empty() => tail.iter().all(u8::is_ascii_digit),
        _ => false,
    }
}

fn is_local_preset_id(provider_id: &str) -> bool {
    matches!(provider_id, "ollama" | "custom:ollama" | "lmstudio" | "custom:lmstudio")
        || provider_id.strip_prefix("custom:ollama-").is_some_and(has_numeric_sibling_suffix)
        || provider_id.strip_prefix("custom:lmstudio-").is_some_and(has_numeric_sibling_suffix)
}

fn is_127_dotted(host: &str) -> bool {
    let mut parts = host.split('.');
    let Some("127") = parts.next() else { return false };
    let rest: Vec<&str> = parts.collect();
    rest.len() == 3 && rest.iter().all(|p| (1..=3).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()))
}

fn is_loopback_base_url(base_url: Option<&str>) -> bool {
    let Some(base_url) = base_url.filter(|u| !u.is_empty()) else { return false };
    let Ok(parsed) = url::Url::parse(base_url) else { return false };
    let Some(host) = parsed.host_str() else { return false };
    let lower = host.to_ascii_lowercase();
    let host = lower.strip_prefix('[').unwrap_or(&lower);
    let host = host.strip_suffix(']').unwrap_or(host);
    let host = host.strip_suffix('.').unwrap_or(host);
    host == "localhost" || host == "::1" || is_127_dotted(host)
}

/// Determine whether cleanup usage should be accounted as a local model provider.
#[must_use]
pub fn dictation_cleanup_usage_is_local(provider: Option<&CleanupProviderInfo>, provider_id: &str) -> bool {
    if let Some(p) = provider {
        return match p.deployment.as_deref() {
            Some("local") => true,
            Some("hosted") => false,
            _ => is_loopback_base_url(p.base_url.as_deref()),
        };
    }
    is_local_preset_id(provider_id)
}

/// One-off cleanup request context and options (never writes prompt cache).
#[derive(Clone, Debug, PartialEq)]
pub struct DictationCleanupRequest {
    /// Context payload (`systemPrompt`, `messages`).
    pub context: Value,
    /// Call options (`cacheRetention: "none"`, `apiKey`, `temperature`, `maxTokens`, `timeoutMs`, `maxRetries`).
    pub options: Object,
}

/// Build the one-off cleanup request with `cacheRetention: "none"`.
#[must_use]
pub fn build_dictation_cleanup_request(original: &str, api_key: Option<&str>, now_ms: u64) -> DictationCleanupRequest {
    let context = json!({
        "systemPrompt": DICTATION_CLEANUP_SYSTEM_PROMPT,
        "messages": [
            {
                "role": "user",
                "content": [{ "type": "text", "text": build_dictation_cleanup_user_prompt(original) }],
                "timestamp": now_ms,
            }
        ],
    });
    let mut options = Object::new();
    options.insert("cacheRetention", Value::from("none"));
    if let Some(key) = api_key {
        options.insert("apiKey", Value::from(key));
    }
    options.insert("temperature", Value::Number(0.1));
    options.insert("maxTokens", Value::from(1_024));
    options.insert("timeoutMs", Value::from(12_000i64));
    options.insert("maxRetries", Value::from(0));
    DictationCleanupRequest { context, options }
}
