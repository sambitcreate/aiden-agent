//! `main/services/prompt-cache-breakpoints.ts`: cache breakpoints Pi does not place, added
//! through the provider payload hook.
//!
//! - Anthropic Messages: the fourth `cache_control` goes at the end of the stable head, so a
//!   change in the frozen-state tail (memory and canvas) leaves the tools and the stable system
//!   prompt cached.
//! - Bedrock Converse: a `cachePoint` after the tools, only for a model whose id or name says
//!   Claude.
//!
//! Both are pure payload rewrites over raw JSON. The stable head is registered per chat (the
//! request's `sessionId`) in a [`StableHeadRegistry`] the runtime owns, instead of the TS
//! module-level map.

use aiden_json::{Object, Value};
use indexmap::IndexMap;

/// Anthropic allows four `cache_control` markers per request.
pub const MAX_ANTHROPIC_CACHE_BREAKPOINTS: usize = 4;
/// Bedrock Converse allows four `cachePoint`s per request.
pub const MAX_BEDROCK_CACHE_POINTS: usize = 4;
const MAX_REGISTERED_CHATS: usize = 256;

/// The stable heads of the most recent chats (`rememberStableHead` / `stableHeadFor`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StableHeadRegistry {
    heads: IndexMap<String, String>,
}

impl StableHeadRegistry {
    /// An empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// `rememberStableHead`: an empty or missing head forgets the chat. Holds the most recent
    /// 256 chats only.
    pub fn remember(&mut self, chat_id: &str, stable_head: Option<&str>) {
        self.heads.shift_remove(chat_id);
        let Some(head) = stable_head.filter(|head| !head.is_empty()) else { return };
        self.heads.insert(chat_id.to_owned(), head.to_owned());
        while self.heads.len() > MAX_REGISTERED_CHATS {
            self.heads.shift_remove_index(0);
        }
    }

    /// `stableHeadFor`.
    pub fn head_for(&self, chat_id: Option<&str>) -> Option<&str> {
        self.heads.get(chat_id?).map(String::as_str)
    }

    /// Pi's session-resource cleanup: `None` forgets every chat.
    pub fn cleanup(&mut self, session_id: Option<&str>) {
        match session_id {
            None => self.heads.clear(),
            Some(id) => {
                self.heads.shift_remove(id);
            }
        }
    }

    /// Registered chats.
    pub fn len(&self) -> usize {
        self.heads.len()
    }

    /// Whether no chat is registered.
    pub fn is_empty(&self) -> bool {
        self.heads.is_empty()
    }
}

/// `stableHeadOf`: the part of a composed system prompt before its frozen-state tail, or `None`
/// when the prompt has no tail or does not end with it.
pub fn stable_head_of(system_prompt: &str, frozen_state_tail: &str) -> Option<String> {
    if frozen_state_tail.is_empty() || !system_prompt.ends_with(&format!("\n\n{frozen_state_tail}")) {
        return None;
    }
    let head = &system_prompt[..system_prompt.len() - frozen_state_tail.len() - 2];
    (!aiden_shared::js::trim(head).is_empty()).then(|| head.to_owned())
}

fn count_key(value: &Value, key: &str) -> usize {
    match value {
        Value::Array(items) => items.iter().map(|item| count_key(item, key)).sum(),
        Value::Object(object) => {
            let own = usize::from(object.contains_key(key));
            own + object
                .iter()
                .filter(|(name, _)| name.as_str() != key)
                .map(|(_, child)| count_key(child, key))
                .sum::<usize>()
        }
        _ => 0,
    }
}

/// Every `cache_control` marker in an Anthropic Messages payload.
pub fn anthropic_cache_breakpoints(payload: &Value) -> usize {
    count_key(payload, "cache_control")
}

/// Every `cachePoint` block in a Bedrock Converse payload.
pub fn bedrock_cache_points(payload: &Value) -> usize {
    count_key(payload, "cachePoint")
}

/// `withStableHeadBreakpoint`: the payload with the stable head in its own cached system
/// block, or `None` when nothing changes. The two blocks concatenate to the original system
/// text byte for byte.
pub fn with_stable_head_breakpoint(payload: &Value, stable_head: Option<&str>) -> Option<Value> {
    let stable_head = stable_head.filter(|head| !head.is_empty())?;
    let object = payload.as_object()?;
    let system = object.get("system")?.as_array().filter(|system| system.len() == 1)?;
    let block = system.first()?.as_object()?;
    let text = block.get("text")?.as_str()?;
    let cache_control = block.get("cache_control")?.as_object()?;
    if block.get("type").and_then(Value::as_str) != Some("text")
        || anthropic_cache_breakpoints(payload) >= MAX_ANTHROPIC_CACHE_BREAKPOINTS
    {
        return None;
    }
    let boundary = format!("{stable_head}\n\n");
    if !text.starts_with(&boundary) || text.len() == boundary.len() {
        return None;
    }
    let mut head = Object::new();
    head.insert("type", Value::from("text"));
    head.insert("text", Value::from(boundary.as_str()));
    head.insert("cache_control", Value::Object(cache_control.clone()));
    let mut tail = block.clone();
    tail.insert("text", Value::from(&text[boundary.len()..]));
    let mut out = object.clone();
    out.insert("system", Value::Array(vec![Value::Object(head), Value::Object(tail)]));
    Some(Value::Object(out))
}

/// The model fields the Bedrock gate reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheModel<'a> {
    /// `model.id`.
    pub id: Option<&'a str>,
    /// `model.name`.
    pub name: Option<&'a str>,
}

/// `isBedrockClaudeModel`: whether a Bedrock model's id or name says Claude, matched the way Pi
/// matches it.
pub fn is_bedrock_claude_model(model: CacheModel<'_>) -> bool {
    [model.id, model.name].into_iter().any(|value| {
        let lower = value.unwrap_or("").to_lowercase();
        if lower.contains("claude") {
            return true;
        }
        let mut dashed = String::with_capacity(lower.len());
        let mut in_run = false;
        for character in lower.chars() {
            if aiden_shared::js::is_js_whitespace(character) || matches!(character, '_' | '.' | ':') {
                if !in_run {
                    dashed.push('-');
                }
                in_run = true;
            } else {
                dashed.push(character);
                in_run = false;
            }
        }
        dashed.contains("claude")
    })
}

/// `withBedrockToolsCachePoint`: the payload with a `cachePoint` after the declared tools, or
/// `None` when nothing changes. Shaped like the system `cachePoint`, so both share a TTL.
pub fn with_bedrock_tools_cache_point(payload: &Value, model: CacheModel<'_>) -> Option<Value> {
    if !is_bedrock_claude_model(model) {
        return None;
    }
    let object = payload.as_object()?;
    let tool_config = object.get("toolConfig")?.as_object()?;
    let tools = tool_config.get("tools")?.as_array()?;
    let has_key = |tool: &Value, key: &str| tool.as_object().is_some_and(|tool| tool.contains_key(key));
    if !tools.iter().any(|tool| has_key(tool, "toolSpec")) || tools.iter().any(|tool| has_key(tool, "cachePoint")) {
        return None;
    }
    let system_point = object
        .get("system")
        .and_then(Value::as_array)
        .and_then(|system| system.iter().find_map(|block| block.get("cachePoint").and_then(Value::as_object)));
    let points = bedrock_cache_points(payload);
    if points == 0 || points >= MAX_BEDROCK_CACHE_POINTS {
        return None;
    }
    let cache_point = match system_point {
        Some(point) => Value::Object(point.clone()),
        None => aiden_json::json!({ "type": "default" }),
    };
    let mut point_block = Object::new();
    point_block.insert("cachePoint", cache_point);
    let mut new_tools = tools.clone();
    new_tools.push(Value::Object(point_block));
    let mut new_config = tool_config.clone();
    new_config.insert("tools", Value::Array(new_tools));
    let mut out = object.clone();
    out.insert("toolConfig", Value::Object(new_config));
    Some(Value::Object(out))
}

/// `withPromptCacheBreakpointsPayload`: the rewrite for one request, or `None`.
pub fn with_prompt_cache_breakpoints_payload(
    payload: &Value,
    api: &str,
    stable_head: Option<&str>,
    model: CacheModel<'_>,
) -> Option<Value> {
    match api {
        "anthropic-messages" => with_stable_head_breakpoint(payload, stable_head),
        "bedrock-converse-stream" => with_bedrock_tools_cache_point(payload, model),
        _ => None,
    }
}

/// The model a payload hook receives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PayloadModel {
    /// `model.api`.
    pub api: String,
    /// `model.id`.
    pub id: String,
    /// `model.name`.
    pub name: Option<String>,
}

/// A provider payload hook: returns a replacement payload or `None` to keep it.
pub type PayloadHook = Box<dyn Fn(&Value, &PayloadModel) -> Option<Value> + Send + Sync>;

/// `withPromptCacheBreakpoints`, as the payload hook to install for one request. Returns `None`
/// for APIs without breakpoints (the caller passes its own options through unchanged).
/// Otherwise the hook rewrites first; the caller's hook then sees the final payload and its
/// replacement wins.
pub fn prompt_cache_payload_hook(
    api: &str,
    stable_head: Option<String>,
    host_on_payload: Option<PayloadHook>,
) -> Option<PayloadHook> {
    if api != "anthropic-messages" && api != "bedrock-converse-stream" {
        return None;
    }
    Some(Box::new(move |payload: &Value, model: &PayloadModel| {
        let cache_model = CacheModel { id: Some(model.id.as_str()), name: model.name.as_deref() };
        let rewritten = with_prompt_cache_breakpoints_payload(payload, &model.api, stable_head.as_deref(), cache_model);
        let current = rewritten.as_ref().unwrap_or(payload);
        let host = host_on_payload.as_ref().and_then(|hook| hook(current, model));
        host.or(rewritten)
    }))
}
