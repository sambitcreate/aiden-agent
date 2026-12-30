//! `api/anthropic-messages.js`: the Anthropic Messages API (API keys, Claude OAuth tokens and
//! GitHub Copilot).
//!
//! Not ported (v0.1): message threads (`thread` continuation and its beta), strict JSON-schema
//! tools and their fallback, workload identity federation, OpenRouter reported cost,
//! mid-output model fallback accounting beyond the cost lookup.

use std::collections::HashMap;

use aiden_json::{Object, Value};

use super::{
    Headers, HttpRequest, ProtocolStream, body_text, default_user_agent, has_option_header, resolve_cache_retention,
    set_copilot_headers,
};
use crate::error::{RequestFailure, anthropic_sdk_error, connection_error};
use crate::event::AssistantMessageEvent;
use crate::json_parse::parse_json_with_repair;
use crate::models::calculate_cost;
use crate::options::{adjust_max_tokens_for_thinking, clamp_max_tokens_to_context};
use crate::sse::SseFrame;
use crate::streaming_json::ToolCallArgumentsStream;
use crate::transcript::{
    current_tools, initial_system_message, normalize_context, render_system_message_update, resolve_transcript,
    system_message_text,
};
use crate::transform::{split_error_tool_result_images, transform_messages};
use crate::types::{
    AssistantMessage, CacheRetention, Content, Context, ImageContent, Message, MessageContent, Model,
    SimpleStreamOptions, StopReason, TextContent, ThinkingContent, Tool, ToolCall, ToolResultMessage,
};

/// Claude Code's version in OAuth requests.
pub const CLAUDE_CODE_VERSION: &str = "2.1.322";
const CLAUDE_CODE_TOOLS: [&str; 17] = [
    "Read",
    "Write",
    "Edit",
    "Bash",
    "Grep",
    "Glob",
    "AskUserQuestion",
    "EnterPlanMode",
    "ExitPlanMode",
    "KillShell",
    "NotebookEdit",
    "Skill",
    "Task",
    "TaskOutput",
    "TodoWrite",
    "WebFetch",
    "WebSearch",
];
const FINE_GRAINED_TOOL_STREAMING_BETA: &str = "fine-grained-tool-streaming-2025-05-14";
const INTERLEAVED_THINKING_BETA: &str = "interleaved-thinking-2025-05-14";
const SERVER_SIDE_FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";
const MID_CONVERSATION_OUTPUT_CONFIG_BETA: &str = "mid-conversation-output-config-2026-07-01";
const THINKING_BINDING_CONTROLS_BETA: &str = "thinking-binding-controls-2026-08-01";
const INLINE_TOOLS_BETA: &str = "inline-tools-2026-09-15";

fn to_claude_code_name(name: &str) -> String {
    CLAUDE_CODE_TOOLS.iter().find(|t| t.eq_ignore_ascii_case(name)).map_or_else(|| name.to_owned(), |t| (*t).to_owned())
}

fn from_claude_code_name(name: &str, tools: &[Tool]) -> String {
    tools.iter().find(|t| t.name.eq_ignore_ascii_case(name)).map_or_else(|| name.to_owned(), |t| t.name.clone())
}

/// `isOAuthToken(apiKey)`.
pub fn is_oauth_token(api_key: &str) -> bool {
    api_key.contains("sk-ant-oat")
}

/// Resolved `getAnthropicCompat(model)` (threads excluded).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Compat {
    pub supports_eager_tool_input_streaming: bool,
    pub supports_long_cache_retention: bool,
    pub send_session_affinity_headers: bool,
    pub session_affinity_format: Option<String>,
    pub supports_cache_control_on_tools: bool,
    pub supports_temperature: bool,
    pub allow_empty_signature: bool,
    pub supports_mid_convo_system_messages: bool,
    pub supports_mid_convo_tool_changes: bool,
}

/// `getAnthropicCompat(model)`.
pub fn compat(model: &Model) -> Compat {
    let is_openrouter = model.provider == "openrouter" || model.base_url.contains("openrouter.ai");
    let b = |key: &str, default: bool| model.compat_bool(key).unwrap_or(default);
    Compat {
        supports_eager_tool_input_streaming: b("supportsEagerToolInputStreaming", true),
        supports_long_cache_retention: b("supportsLongCacheRetention", true),
        send_session_affinity_headers: b("sendSessionAffinityHeaders", is_openrouter),
        session_affinity_format: model
            .compat("sessionAffinityFormat")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| is_openrouter.then(|| "openrouter".to_owned())),
        supports_cache_control_on_tools: b("supportsCacheControlOnTools", true),
        supports_temperature: b("supportsTemperature", true),
        allow_empty_signature: b("allowEmptySignature", false),
        supports_mid_convo_system_messages: b("supportsMidConvoSystemMessages", false),
        supports_mid_convo_tool_changes: b("supportsMidConvoToolChanges", false),
    }
}

/// The options `stream()` receives from `streamSimple()`.
#[derive(Debug, Clone, Default)]
struct StreamOptions {
    max_tokens: f64,
    temperature: Option<f64>,
    cache_retention: CacheRetention,
    session_id: Option<String>,
    thinking_enabled: bool,
    effort: Option<String>,
    thinking_budget_tokens: Option<f64>,
    metadata: Option<Object>,
    tool_choice: Option<String>,
    headers: Vec<(String, Option<String>)>,
}

fn obj(pairs: impl IntoIterator<Item = (&'static str, Value)>) -> Value {
    Value::Object(pairs.into_iter().collect())
}

fn cache_control(model: &Model, retention: CacheRetention) -> Option<Value> {
    if retention == CacheRetention::None {
        return None;
    }
    let mut cc = Object::new();
    cc.insert("type", Value::from("ephemeral"));
    if retention == CacheRetention::Long && compat(model).supports_long_cache_retention {
        cc.insert("ttl", Value::from("1h"));
    }
    Some(Value::Object(cc))
}

/// An image or a PDF of a message, or an image of a tool result.
fn file_block(kind: &str, image: &ImageContent) -> Value {
    obj([
        ("type", Value::from(kind)),
        (
            "source",
            obj([
                ("type", Value::from("base64")),
                ("media_type", Value::from(image.mime_type.as_str())),
                ("data", Value::from(image.data.as_str())),
            ]),
        ),
    ])
}

/// `transformNativePdfPayload`: a PDF of a message is a `document`.
fn message_file_block(image: &ImageContent) -> Value {
    file_block(if image.is_pdf() { "document" } else { "image" }, image)
}

fn text_block(text: &str) -> Value {
    obj([("type", Value::from("text")), ("text", Value::from(text))])
}

/// `convertContentBlocks(content)`.
fn convert_content_blocks(content: &[Content]) -> Value {
    if !content.iter().any(|c| matches!(c, Content::Image(_))) {
        let text: Vec<&str> = content
            .iter()
            .map(|c| match c {
                Content::Text(t) => t.text.as_str(),
                _ => "",
            })
            .collect();
        return Value::from(text.join("\n"));
    }
    let mut blocks: Vec<Value> = content
        .iter()
        .filter_map(|b| match b {
            Content::Text(t) => Some(text_block(&t.text)),
            Content::Image(i) => Some(file_block("image", i)),
            _ => None,
        })
        .collect();
    if !content.iter().any(|b| matches!(b, Content::Text(_))) {
        blocks.insert(0, text_block("(see attached image)"));
    }
    Value::Array(blocks)
}

fn convert_tool_result(msg: &ToolResultMessage, content: &[Content]) -> Value {
    obj([
        ("type", Value::from("tool_result")),
        ("tool_use_id", Value::from(msg.tool_call_id.as_str())),
        ("content", convert_content_blocks(content)),
        ("is_error", Value::Bool(msg.is_error)),
    ])
}

/// `normalizeToolCallId(id)`: `[^a-zA-Z0-9_-]` to `_`, at most 64 code units.
pub fn normalize_tool_call_id(id: &str) -> String {
    let replaced: Vec<u16> = id
        .encode_utf16()
        .map(|u| {
            let c = char::from_u32(u32::from(u)).unwrap_or('_');
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' { u } else { u16::from(b'_') }
        })
        .collect();
    String::from_utf16_lossy(&replaced[..replaced.len().min(64)])
}

/// `convertTools(tools, ...)` for JSON-schema tools without strict sampling.
fn convert_tools(tools: &[Tool], oauth: bool, compat: &Compat, cache_control: Option<&Value>) -> Vec<Value> {
    tools
        .iter()
        .enumerate()
        .map(|(index, tool)| {
            let schema = &tool.parameters;
            let mut input = Object::new();
            input.insert("type", Value::from("object"));
            input.insert("properties", schema.get("properties").cloned().unwrap_or(Value::Object(Object::new())));
            input.insert("required", schema.get("required").cloned().unwrap_or(Value::Array(Vec::new())));
            for key in ["additionalProperties", "$schema", "$defs", "definitions"] {
                if let Some(v) = schema.get(key) {
                    input.insert(key, v.clone());
                }
            }
            let mut out = Object::new();
            out.insert("name", Value::from(if oauth { to_claude_code_name(&tool.name) } else { tool.name.clone() }));
            out.insert("description", Value::from(tool.description.as_str()));
            if compat.supports_eager_tool_input_streaming {
                out.insert("eager_input_streaming", Value::Bool(true));
            }
            out.insert("input_schema", Value::Object(input));
            if let Some(cc) = cache_control.filter(|_| index == tools.len() - 1) {
                out.insert("cache_control", cc.clone());
            }
            Value::Object(out)
        })
        .collect()
}

fn is_anthropic_effort(value: &str) -> bool {
    matches!(value, "low" | "medium" | "high" | "xhigh" | "max")
}

/// Converts tool definitions for native `tool_addition` blocks.
type DefineTools<'a> = &'a dyn Fn(&[Tool]) -> Vec<Value>;

struct Converted {
    messages: Vec<Value>,
    assistant_levels: HashMap<usize, String>,
}

fn convert_messages(
    messages: &[Message],
    oauth: bool,
    cache_control: Option<&Value>,
    compat: &Compat,
    managed_provider: Option<&str>,
    tool_definitions: Option<DefineTools<'_>>,
) -> Converted {
    let mut params: Vec<Value> = Vec::new();
    let mut levels = HashMap::new();
    let mut pending_system: Vec<Value> = Vec::new();
    let mut i = 0;
    while i < messages.len() {
        match &messages[i] {
            Message::System(system) => {
                let text = render_system_message_update(system);
                let mut blocks = Vec::new();
                if !text.is_empty() {
                    blocks.push(text_block(&text));
                }
                if let Some(define) = tool_definitions {
                    let added = system.tools_added.clone().unwrap_or_default();
                    for removed in system.tools_removed.iter().flatten() {
                        if added.iter().any(|t| t.name == removed.name) {
                            continue;
                        }
                        let name = if oauth { to_claude_code_name(&removed.name) } else { removed.name.clone() };
                        blocks.push(obj([
                            ("type", Value::from("tool_removal")),
                            ("tool", obj([("type", Value::from("tool_reference")), ("name", Value::from(name))])),
                        ]));
                    }
                    for definition in define(&added) {
                        blocks.push(obj([
                            ("type", Value::from("tool_addition")),
                            ("tool", obj([("type", Value::from("tool_definition")), ("definition", definition)])),
                        ]));
                    }
                }
                if !blocks.is_empty() {
                    pending_system.push(obj([("role", Value::from("system")), ("content", Value::Array(blocks))]));
                }
            }
            Message::User(user) => match &user.content {
                MessageContent::Text(text) => {
                    if !text.trim().is_empty() {
                        params.push(obj([("role", Value::from("user")), ("content", Value::from(text.as_str()))]));
                    }
                }
                MessageContent::Blocks(blocks) => {
                    let filtered: Vec<Value> = blocks
                        .iter()
                        .filter_map(|b| match b {
                            Content::Text(t) if t.text.trim().is_empty() => None,
                            Content::Text(t) => Some(text_block(&t.text)),
                            Content::Image(img) => Some(message_file_block(img)),
                            _ => None,
                        })
                        .collect();
                    if !filtered.is_empty() {
                        params.push(obj([("role", Value::from("user")), ("content", Value::Array(filtered))]));
                    }
                }
            },
            Message::Assistant(assistant) => {
                let mut blocks = Vec::new();
                for block in &assistant.content {
                    match block {
                        Content::Text(t) => {
                            if !t.text.trim().is_empty() {
                                blocks.push(text_block(&t.text));
                            }
                        }
                        Content::Thinking(t) => {
                            let signature = t.thinking_signature.clone().unwrap_or_default();
                            if t.redacted.unwrap_or(false) {
                                blocks.push(obj([
                                    ("type", Value::from("redacted_thinking")),
                                    ("data", Value::from(signature)),
                                ]));
                                continue;
                            }
                            let has_signature = !signature.trim().is_empty();
                            if t.thinking.trim().is_empty() && !has_signature {
                                continue;
                            }
                            if !has_signature {
                                blocks.push(if compat.allow_empty_signature {
                                    obj([
                                        ("type", Value::from("thinking")),
                                        ("thinking", Value::from(t.thinking.as_str())),
                                        ("signature", Value::from("")),
                                    ])
                                } else {
                                    text_block(&t.thinking)
                                });
                            } else {
                                blocks.push(obj([
                                    ("type", Value::from("thinking")),
                                    ("thinking", Value::from(t.thinking.as_str())),
                                    ("signature", Value::from(signature)),
                                ]));
                            }
                        }
                        Content::ToolCall(c) => {
                            blocks.push(obj([
                                ("type", Value::from("tool_use")),
                                ("id", Value::from(c.id.as_str())),
                                (
                                    "name",
                                    Value::from(if oauth { to_claude_code_name(&c.name) } else { c.name.clone() }),
                                ),
                                ("input", Value::Object(c.arguments.clone())),
                            ]));
                        }
                        Content::Image(_) => {}
                    }
                }
                if !blocks.is_empty() {
                    params.append(&mut pending_system);
                    let index = params.len();
                    params.push(obj([("role", Value::from("assistant")), ("content", Value::Array(blocks))]));
                    if let (Some(provider), Some(level)) =
                        (managed_provider, assistant.provider_thinking_level.as_deref())
                        && assistant.api == crate::types::API_ANTHROPIC_MESSAGES
                        && assistant.provider == provider
                        && is_anthropic_effort(level)
                    {
                        levels.insert(index, level.to_owned());
                    }
                }
            }
            Message::ToolResult(_) => {
                let mut results = Vec::new();
                let mut error_images = Vec::new();
                let mut j = i;
                while let Some(Message::ToolResult(tool)) = messages.get(j) {
                    match split_error_tool_result_images(tool) {
                        Some((content, caption, images)) => {
                            results.push(convert_tool_result(tool, &content));
                            error_images.push(text_block(&caption));
                            error_images.extend(images.iter().filter_map(|b| match b {
                                Content::Image(img) => Some(message_file_block(img)),
                                _ => None,
                            }));
                        }
                        None => results.push(convert_tool_result(tool, &tool.content)),
                    }
                    j += 1;
                }
                i = j - 1;
                results.extend(error_images);
                params.push(obj([("role", Value::from("user")), ("content", Value::Array(results))]));
            }
        }
        i += 1;
    }
    params.append(&mut pending_system);
    if let (Some(cc), Some(last)) = (cache_control, params.last_mut()) {
        let role = last.get("role").and_then(Value::as_str).map(str::to_owned);
        if matches!(role.as_deref(), Some("user" | "system"))
            && let Some(o) = last.as_object_mut()
        {
            match o.get_mut("content") {
                Some(Value::Array(blocks)) => {
                    if let Some(Value::Object(block)) = blocks.last_mut() {
                        let kind = block.get("type").and_then(Value::as_str).unwrap_or("");
                        if matches!(
                            kind,
                            "text" | "image" | "document" | "tool_result" | "tool_addition" | "tool_removal"
                        ) {
                            block.insert("cache_control", cc.clone());
                        }
                    }
                }
                Some(Value::String(text)) => {
                    let text = text.to_string();
                    o.insert(
                        "content",
                        Value::Array(vec![obj([
                            ("type", Value::from("text")),
                            ("text", Value::from(text)),
                            ("cache_control", cc.clone()),
                        ])]),
                    );
                }
                _ => {}
            }
        }
    }
    Converted { messages: params, assistant_levels: levels }
}

fn insert_thinking_level_messages(converted: Converted, active: &str) -> Vec<Value> {
    let mut out = Vec::new();
    for (index, message) in converted.messages.into_iter().enumerate() {
        if let Some(level) = converted.assistant_levels.get(&index) {
            out.push(effort_marker(level));
        }
        out.push(message);
    }
    out.push(effort_marker(active));
    out
}

fn effort_marker(level: &str) -> Value {
    obj([
        ("role", Value::from("system")),
        ("content", Value::Array(Vec::new())),
        ("output_config", obj([("effort", Value::from(level))])),
    ])
}

fn beta_features(
    model: &Model,
    messages: &[Message],
    options: &StreamOptions,
    oauth: bool,
    native_tool_changes: bool,
) -> Vec<String> {
    let mut configured: Option<Option<String>> = None;
    for (name, value) in model.headers.iter().flat_map(Object::iter) {
        if name.eq_ignore_ascii_case("anthropic-beta") {
            configured = Some(value.as_str().map(str::to_owned));
        }
    }
    for (name, value) in &options.headers {
        if name.eq_ignore_ascii_case("anthropic-beta") {
            configured = Some(value.clone());
        }
    }
    let mut features: Vec<String> = Vec::new();
    let mut add = |f: &str| {
        if !features.iter().any(|x| x == f) {
            features.push(f.to_owned());
        }
    };
    match configured {
        Some(None) => return Vec::new(),
        Some(Some(list)) => {
            for f in list.split(',').map(str::trim).filter(|f| !f.is_empty()) {
                add(f);
            }
            return features;
        }
        None => {}
    }
    let c = compat(model);
    if oauth {
        add("claude-code-20250219");
        add("oauth-2025-04-20");
    }
    if !current_tools(messages).is_empty() && !c.supports_eager_tool_input_streaming {
        add(FINE_GRAINED_TOOL_STREAMING_BETA);
    }
    if model.reasoning && options.thinking_enabled && model.compat_bool("forceAdaptiveThinking") != Some(true) {
        add(INTERLEAVED_THINKING_BETA);
    }
    if model.compat("allowedFallbackModels").and_then(Value::as_array).is_some_and(|a| !a.is_empty()) {
        add(SERVER_SIDE_FALLBACK_BETA);
    }
    if model.compat_bool("supportsMidConvoEffort") == Some(true) {
        add(MID_CONVERSATION_OUTPUT_CONFIG_BETA);
        add(THINKING_BINDING_CONTROLS_BETA);
    }
    if native_tool_changes {
        add(INLINE_TOOLS_BETA);
    }
    features
}

fn deferred_tool_placeholder() -> Value {
    obj([
        ("name", Value::from("__pi_deferred_placeholder__")),
        ("description", Value::from("Reserved placeholder. Never available. Never call this.")),
        (
            "input_schema",
            obj([
                ("type", Value::from("object")),
                ("properties", Value::Object(Object::new())),
                ("required", Value::Array(Vec::new())),
            ]),
        ),
        ("defer_loading", Value::Bool(true)),
    ])
}

/// `(params, betas, providerThinkingLevel)` from `buildParams`.
fn build_params(model: &Model, messages: &[Message], oauth: bool, options: &StreamOptions) -> (Object, Option<String>) {
    let cc = cache_control(model, options.cache_retention);
    let c = compat(model);
    let initial = initial_system_message(messages);
    let initial_text = initial.map(system_message_text).unwrap_or_default();
    let transformed =
        transform_messages(messages, model, Some(&|id: &str, _: &AssistantMessage| normalize_tool_call_id(id)), 0.0);
    let conversation = if initial.is_some() { &transformed[1..] } else { &transformed[..] };
    let tool_cc = if c.supports_cache_control_on_tools { cc.clone() } else { None };
    let initial_tools = initial.and_then(|m| m.tools_added.clone()).unwrap_or_default();
    let native = c.supports_mid_convo_system_messages && c.supports_mid_convo_tool_changes && !initial_tools.is_empty();
    let thinking_disabled =
        model.reasoning && !options.thinking_enabled && !model.thinking_map("off").is_some_and(Value::is_null);
    let effort_messages = model.compat_bool("supportsMidConvoEffort") == Some(true) && !thinking_disabled;
    let define = |tools: &[Tool]| convert_tools(tools, oauth, &c, None);
    let converted = convert_messages(
        conversation,
        oauth,
        cc.as_ref(),
        &c,
        effort_messages.then_some(model.provider.as_str()),
        native.then_some(&define as DefineTools<'_>),
    );
    let active_effort = options.effort.clone().unwrap_or_else(|| "high".to_owned());
    let betas = beta_features(model, messages, options, oauth, native);
    let mut params = Object::new();
    params.insert("model", Value::from(model.id.as_str()));
    params.insert(
        "messages",
        Value::Array(if effort_messages {
            insert_thinking_level_messages(converted, &active_effort)
        } else {
            converted.messages
        }),
    );
    params.insert("max_tokens", Value::Number(options.max_tokens));
    params.insert("stream", Value::Bool(true));
    if !betas.is_empty() {
        params.insert("betas", Value::Array(betas.into_iter().map(Value::from).collect()));
    }
    let system_block = |text: &str| {
        let mut b = Object::new();
        b.insert("type", Value::from("text"));
        b.insert("text", Value::from(text));
        if let Some(cc) = &cc {
            b.insert("cache_control", cc.clone());
        }
        Value::Object(b)
    };
    if oauth {
        let mut system = vec![system_block("You are Claude Code, Anthropic's official CLI for Claude.")];
        if !initial_text.is_empty() {
            system.push(system_block(&initial_text));
        }
        params.insert("system", Value::Array(system));
    } else if !initial_text.is_empty() {
        params.insert("system", Value::Array(vec![system_block(&initial_text)]));
    }
    if let Some(t) = options.temperature
        && !options.thinking_enabled
        && model.compat_bool("supportsMidConvoEffort") != Some(true)
        && c.supports_temperature
    {
        params.insert("temperature", Value::Number(t));
    }
    if native {
        let mut tools = convert_tools(&initial_tools, oauth, &c, tool_cc.as_ref());
        tools.push(deferred_tool_placeholder());
        params.insert("tools", Value::Array(tools));
    } else {
        let tools = current_tools(messages);
        if !tools.is_empty() {
            params.insert("tools", Value::Array(convert_tools(&tools, oauth, &c, tool_cc.as_ref())));
        }
    }
    if thinking_disabled {
        params.insert("thinking", obj([("type", Value::from("disabled"))]));
    } else if effort_messages {
        params.insert(
            "thinking",
            obj([
                ("type", Value::from("adaptive")),
                ("display", Value::from("summarized")),
                ("block_binding", obj([("prefix_mismatch_behavior", Value::from("drop_block"))])),
            ]),
        );
        params.insert("output_config", obj([("effort", Value::from("low"))]));
    } else if model.reasoning && options.thinking_enabled {
        if model.compat_bool("forceAdaptiveThinking") == Some(true) {
            params.insert("thinking", obj([("type", Value::from("adaptive")), ("display", Value::from("summarized"))]));
            if let Some(effort) = &options.effort {
                params.insert("output_config", obj([("effort", Value::from(effort.as_str()))]));
            }
        } else {
            let budget = options.thinking_budget_tokens.filter(|b| *b != 0.0 && !b.is_nan()).unwrap_or(1024.0);
            params.insert(
                "thinking",
                obj([
                    ("type", Value::from("enabled")),
                    ("budget_tokens", Value::Number(budget)),
                    ("display", Value::from("summarized")),
                ]),
            );
        }
    }
    if let Some(user_id) = options.metadata.as_ref().and_then(|m| m.get("user_id")).and_then(Value::as_str) {
        params.insert("metadata", obj([("user_id", Value::from(user_id))]));
    }
    if let Some(choice) = &options.tool_choice {
        params.insert("tool_choice", obj([("type", Value::from(choice.as_str()))]));
    }
    if let Some(fallbacks) = model.compat("allowedFallbackModels").and_then(Value::as_array).filter(|a| !a.is_empty()) {
        let list = fallbacks.iter().map(|f| obj([("model", f.get("model").cloned().unwrap_or(Value::Null))])).collect();
        params.insert("fallbacks", Value::Array(list));
    }
    (params, effort_messages.then_some(active_effort))
}

fn map_thinking_level_to_effort(model: &Model, level: &str) -> String {
    if let Some(Value::String(s)) = model.thinking_map(level) {
        return s.to_string();
    }
    match level {
        "minimal" | "low" => "low",
        "medium" => "medium",
        _ => "high",
    }
    .to_owned()
}

fn has_request_auth(options: &SimpleStreamOptions) -> bool {
    options.api_key.as_deref().is_some_and(|k| !k.is_empty())
        || has_option_header(&options.headers, "authorization")
        || has_option_header(&options.headers, "x-api-key")
        || has_option_header(&options.headers, "cf-aig-authorization")
}

fn stream_options(model: &Model, messages: &[Message], options: &SimpleStreamOptions) -> StreamOptions {
    let base_max = clamp_max_tokens_to_context(model, messages, options.max_tokens.unwrap_or(model.max_tokens));
    let mut out = StreamOptions {
        max_tokens: base_max,
        temperature: options.temperature,
        cache_retention: resolve_cache_retention(options),
        session_id: options.session_id.clone(),
        thinking_enabled: false,
        effort: None,
        thinking_budget_tokens: None,
        metadata: options.metadata.clone(),
        tool_choice: options.tool_choice.clone(),
        headers: options.headers.clone(),
    };
    let Some(reasoning) = options.reasoning.as_deref() else { return out };
    out.thinking_enabled = true;
    if model.compat_bool("forceAdaptiveThinking") == Some(true) {
        out.effort = Some(map_thinking_level_to_effort(model, reasoning));
        return out;
    }
    let (adjusted_max, budget) =
        adjust_max_tokens_for_thinking(Some(base_max), model.max_tokens, reasoning, options.thinking_budgets.as_ref());
    let max_tokens = clamp_max_tokens_to_context(model, messages, adjusted_max);
    out.max_tokens = max_tokens;
    out.thinking_budget_tokens = Some(budget.min(0.0_f64.max(max_tokens - 1024.0)));
    out
}

/// GitHub Copilot has a token of its own, also for Claude models: never Anthropic's account rules.
fn is_copilot(model: &Model) -> bool {
    model.provider == "github-copilot"
}

fn uses_claude_account(model: &Model, api_key: Option<&str>) -> bool {
    !is_copilot(model) && api_key.is_some_and(is_oauth_token)
}

/// `streamSimple` up to the request.
pub fn build_request(model: &Model, context: &Context, options: &SimpleStreamOptions) -> Result<HttpRequest, String> {
    if !has_request_auth(options) {
        return Err(format!("No API key for provider: {}", model.provider));
    }
    let messages = normalize_context(context);
    let resolved = stream_options(model, &messages, options);
    let c = compat(model);
    let normalized = resolve_transcript(&messages, c.supports_mid_convo_system_messages);
    let api_key = options.api_key.clone().filter(|k| !k.is_empty());
    let oauth = uses_claude_account(model, api_key.as_deref());
    let (mut params, _) = build_params(model, &normalized, oauth, &resolved);
    let betas = params.remove("betas");
    let mut headers = Headers::default();
    headers.set("accept", Some("application/json"));
    headers.set("content-type", Some("application/json"));
    headers.set("anthropic-version", Some("2023-06-01"));
    let user_agent = options.user_agent.clone().unwrap_or_else(default_user_agent);
    if let Some(key) = &api_key {
        if oauth || is_copilot(model) {
            headers.set("authorization", Some(&format!("Bearer {key}")));
        } else {
            headers.set("x-api-key", Some(key));
        }
    }
    if is_copilot(model) {
        headers.set("user-agent", Some(&user_agent));
        headers.set("anthropic-dangerous-direct-browser-access", Some("true"));
    } else if oauth {
        headers.set("anthropic-dangerous-direct-browser-access", Some("true"));
        headers.set("user-agent", Some(&format!("claude-cli/{CLAUDE_CODE_VERSION}")));
        headers.set("x-app", Some("cli"));
    } else {
        headers.set("user-agent", Some(&user_agent));
        headers.set("anthropic-dangerous-direct-browser-access", Some("true"));
        let session =
            if resolved.cache_retention == CacheRetention::None { None } else { resolved.session_id.as_deref() };
        if let Some(session) = session.filter(|_| c.send_session_affinity_headers) {
            let name = if c.session_affinity_format.as_deref() == Some("openrouter") {
                "x-session-id"
            } else {
                "x-session-affinity"
            };
            headers.set(name, Some(session));
        }
    }
    headers.merge_object(model.headers.as_ref());
    set_copilot_headers(&mut headers, model, &messages);
    if let Some(Value::Array(list)) = betas {
        let joined = list.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(",");
        headers.set("anthropic-beta", Some(&joined));
    }
    headers.merge_options(&options.headers);
    Ok(HttpRequest {
        url: format!("{}/v1/messages?beta=true", model.base_url.trim_end_matches('/')),
        headers: headers.into_vec(),
        body: body_text(&params),
    })
}

/// `mapStopReason(reason, stopDetails)`.
fn map_stop_reason(reason: &str, details: Option<&Value>) -> Result<(StopReason, Option<String>), String> {
    Ok(match reason {
        "end_turn" | "pause_turn" | "stop_sequence" => (StopReason::Stop, None),
        "max_tokens" => (StopReason::Length, None),
        "tool_use" => (StopReason::ToolUse, None),
        "refusal" => (
            StopReason::Error,
            Some(
                details
                    .and_then(|d| d.get("explanation"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("The model refused to complete the request")
                    .to_owned(),
            ),
        ),
        "sensitive" => (StopReason::Error, Some("Provider stopped with: sensitive".to_owned())),
        other => return Err(format!("Unhandled stop reason: {other}")),
    })
}

const MESSAGE_EVENTS: [&str; 6] = [
    "message_start",
    "message_delta",
    "message_stop",
    "content_block_start",
    "content_block_delta",
    "content_block_stop",
];

/// The stream parser.
#[derive(Debug)]
pub struct Parser {
    model: Model,
    usage_model: Model,
    oauth: bool,
    tools: Vec<Tool>,
    output: AssistantMessage,
    open: HashMap<i64, (usize, Option<ToolCallArgumentsStream>)>,
    saw_start: bool,
    saw_stop: bool,
}

impl Parser {
    /// A parser for `model`. `context` and `options` give the OAuth tool-name mapping.
    pub fn new(model: &Model, context: &Context, options: &SimpleStreamOptions, timestamp: f64) -> Self {
        let messages = normalize_context(context);
        let normalized = resolve_transcript(&messages, compat(model).supports_mid_convo_system_messages);
        let mut output = AssistantMessage::pending(model, timestamp);
        let resolved = stream_options(model, &messages, options);
        let oauth = uses_claude_account(model, options.api_key.as_deref());
        let (_, level) = build_params(model, &normalized, oauth, &resolved);
        output.provider_thinking_level = level;
        Self {
            model: model.clone(),
            usage_model: model.clone(),
            oauth,
            tools: current_tools(&normalized),
            output,
            open: HashMap::new(),
            saw_start: false,
            saw_stop: false,
        }
    }

    fn total(&mut self) {
        let u = &mut self.output.usage;
        u.total_tokens = u.input + u.output + u.cache_read + u.cache_write;
        calculate_cost(&self.usage_model, &mut self.output.usage);
    }

    fn event(&mut self, event: &Value, events: &mut Vec<AssistantMessageEvent>) -> Result<(), String> {
        let num = |v: Option<&Value>| v.and_then(Value::as_f64);
        match event.get("type").and_then(Value::as_str).unwrap_or("") {
            "message_start" => {
                self.saw_start = true;
                let message = event.get("message").cloned().unwrap_or(Value::Null);
                if let Some(id) = message.get("id").and_then(Value::as_str) {
                    self.output.response_id = Some(id.to_owned());
                }
                let response_model = message.get("model").and_then(Value::as_str).unwrap_or("").to_owned();
                if response_model != self.model.id {
                    self.output.response_model = Some(response_model.clone());
                    let fallback =
                        self.model.compat("allowedFallbackModels").and_then(Value::as_array).and_then(|list| {
                            list.iter().find(|f| {
                                f.get("provider").and_then(Value::as_str) == Some(self.model.provider.as_str())
                                    && f.get("model").and_then(Value::as_str) == Some(response_model.as_str())
                            })
                        });
                    if let Some(cost) =
                        fallback.and_then(|f| f.get("cost")).and_then(|c| aiden_json::from_value(c.clone()).ok())
                    {
                        self.usage_model = Model { id: response_model, cost, ..self.model.clone() };
                    }
                }
                let usage = message.get("usage");
                let field = |k: &str| num(usage.and_then(|u| u.get(k))).filter(|n| !n.is_nan()).unwrap_or(0.0);
                self.output.usage.input = field("input_tokens");
                self.output.usage.output = field("output_tokens");
                self.output.usage.cache_read = field("cache_read_input_tokens");
                self.output.usage.cache_write = field("cache_creation_input_tokens");
                self.output.usage.cache_write_1h = Some(
                    num(usage.and_then(|u| u.get("cache_creation")).and_then(|c| c.get("ephemeral_1h_input_tokens")))
                        .unwrap_or(0.0),
                );
                self.total();
            }
            "message_stop" => self.saw_stop = true,
            "content_block_start" => {
                let index = num(event.get("index")).unwrap_or(0.0) as i64;
                let block = event.get("content_block").cloned().unwrap_or(Value::Null);
                let s = |k: &str| block.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
                match block.get("type").and_then(Value::as_str).unwrap_or("") {
                    "fallback" => {
                        if !self.output.content.is_empty() {
                            return Err("Anthropic performed an unsupported mid-output model fallback".to_owned());
                        }
                    }
                    "text" => {
                        self.output.content.push(Content::Text(TextContent { text: s("text"), text_signature: None }));
                        let i = self.output.content.len() - 1;
                        self.open.insert(index, (i, None));
                        events.push(AssistantMessageEvent::TextStart { content_index: i });
                    }
                    "thinking" => {
                        self.output.content.push(Content::Thinking(ThinkingContent {
                            thinking: s("thinking"),
                            thinking_signature: Some(s("signature")),
                            redacted: None,
                        }));
                        let i = self.output.content.len() - 1;
                        self.open.insert(index, (i, None));
                        events.push(AssistantMessageEvent::ThinkingStart { content_index: i });
                    }
                    "redacted_thinking" => {
                        self.output.content.push(Content::Thinking(ThinkingContent {
                            thinking: "[Reasoning redacted]".to_owned(),
                            thinking_signature: Some(s("data")),
                            redacted: Some(true),
                        }));
                        let i = self.output.content.len() - 1;
                        self.open.insert(index, (i, None));
                        events.push(AssistantMessageEvent::ThinkingStart { content_index: i });
                    }
                    "tool_use" => {
                        let name = s("name");
                        self.output.content.push(Content::ToolCall(ToolCall {
                            id: s("id"),
                            name: if self.oauth { from_claude_code_name(&name, &self.tools) } else { name },
                            arguments: block.get("input").and_then(Value::as_object).cloned().unwrap_or_default(),
                            thought_signature: None,
                            namespace: None,
                            arguments_error: None,
                        }));
                        let i = self.output.content.len() - 1;
                        self.open.insert(index, (i, Some(ToolCallArgumentsStream::default())));
                        events.push(AssistantMessageEvent::ToolcallStart {
                            content_index: i,
                            partial: crate::event::tool_call_block(&self.output.content, i),
                        });
                    }
                    _ => {}
                }
            }
            "content_block_delta" => {
                let index = num(event.get("index")).unwrap_or(0.0) as i64;
                let delta = event.get("delta").cloned().unwrap_or(Value::Null);
                let text = |k: &str| delta.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
                let Some((i, args)) = self.open.get_mut(&index) else { return Ok(()) };
                let i = *i;
                match (delta.get("type").and_then(Value::as_str).unwrap_or(""), &mut self.output.content[i]) {
                    ("text_delta", Content::Text(block)) => {
                        let piece = text("text");
                        block.text.push_str(&piece);
                        events.push(AssistantMessageEvent::TextDelta { content_index: i, delta: piece });
                    }
                    ("thinking_delta", Content::Thinking(block)) => {
                        let piece = text("thinking");
                        block.thinking.push_str(&piece);
                        events.push(AssistantMessageEvent::ThinkingDelta { content_index: i, delta: piece });
                    }
                    ("input_json_delta", Content::ToolCall(block)) => {
                        if let Some(args) = args {
                            let piece = text("partial_json");
                            block.arguments = args.append(&piece);
                            events.push(AssistantMessageEvent::ToolcallDelta {
                                content_index: i,
                                delta: piece,
                                partial: block.clone(),
                            });
                        }
                    }
                    ("signature_delta", Content::Thinking(block)) => {
                        block.thinking_signature.get_or_insert_with(String::new).push_str(&text("signature"));
                    }
                    _ => {}
                }
            }
            "content_block_stop" => {
                let index = num(event.get("index")).unwrap_or(0.0) as i64;
                let Some((i, args)) = self.open.remove(&index) else { return Ok(()) };
                match &mut self.output.content[i] {
                    Content::Text(t) => {
                        events.push(AssistantMessageEvent::TextEnd { content_index: i, content: t.text.clone() })
                    }
                    Content::Thinking(t) => events
                        .push(AssistantMessageEvent::ThinkingEnd { content_index: i, content: t.thinking.clone() }),
                    Content::ToolCall(c) => {
                        if let Some(args) = args {
                            let (arguments, error) = args.finish();
                            c.arguments = arguments;
                            if error.is_some() {
                                c.arguments_error = error;
                            }
                            events.push(AssistantMessageEvent::ToolcallEnd { content_index: i, tool_call: c.clone() });
                        }
                    }
                    Content::Image(_) => {}
                }
            }
            "message_delta" => {
                let delta = event.get("delta");
                if let Some(reason) =
                    delta.and_then(|d| d.get("stop_reason")).and_then(Value::as_str).filter(|s| !s.is_empty())
                {
                    self.output.raw_stop_reason = Some(reason.to_owned());
                    let (stop, message) = map_stop_reason(reason, delta.and_then(|d| d.get("stop_details")))?;
                    self.output.stop_reason = stop;
                    if let Some(m) = message {
                        self.output.error_message = Some(m);
                    }
                }
                if let Some(usage) = event.get("usage").filter(|u| u.is_object()) {
                    let present = |k: &str| num(usage.get(k));
                    if let Some(n) = present("input_tokens") {
                        self.output.usage.input = n;
                    }
                    if let Some(n) = present("output_tokens") {
                        self.output.usage.output = n;
                    }
                    if let Some(n) = present("cache_read_input_tokens") {
                        self.output.usage.cache_read = n;
                    }
                    if let Some(n) = present("cache_creation_input_tokens") {
                        self.output.usage.cache_write = n;
                    }
                    if let Some(n) = num(usage.get("cache_creation").and_then(|c| c.get("ephemeral_1h_input_tokens"))) {
                        self.output.usage.cache_write_1h = Some(n);
                    }
                    if let Some(n) = num(usage.get("output_tokens_details").and_then(|d| d.get("thinking_tokens"))) {
                        self.output.usage.reasoning = Some(n);
                    }
                }
                self.total();
            }
            _ => {}
        }
        Ok(())
    }
}

impl ProtocolStream for Parser {
    fn output(&self) -> &AssistantMessage {
        &self.output
    }

    fn output_mut(&mut self) -> &mut AssistantMessage {
        &mut self.output
    }

    fn flush_trailing_event(&self) -> bool {
        true
    }

    fn frame(&mut self, frame: &SseFrame, events: &mut Vec<AssistantMessageEvent>) -> Result<(), String> {
        let name = frame.event.as_deref().unwrap_or("");
        if name == "error" {
            return Err(frame.data.clone());
        }
        if !MESSAGE_EVENTS.contains(&name) {
            return Ok(());
        }
        let event = parse_json_with_repair(&frame.data).map_err(|e| {
            format!(
                "Could not parse Anthropic SSE event {name}: {e}; data={}; raw={}",
                frame.data,
                frame.raw.join("\\n")
            )
        })?;
        self.event(&event, events)
    }

    fn end(&mut self, events: &mut Vec<AssistantMessageEvent>) -> Result<(), String> {
        if self.saw_start && !self.saw_stop {
            return Err("Anthropic stream ended before message_stop".to_owned());
        }
        if self.output.stop_reason == StopReason::Pending {
            return Err("Anthropic stream ended without a stop reason".to_owned());
        }
        if matches!(self.output.stop_reason, StopReason::Aborted | StopReason::Error) {
            return Err(self.output.error_message.clone().unwrap_or_else(|| "An unknown error occurred".to_owned()));
        }
        events.push(AssistantMessageEvent::Done { reason: self.output.stop_reason, message: self.output.clone() });
        Ok(())
    }

    fn failure_message(&mut self, failure: &RequestFailure) -> String {
        match failure {
            RequestFailure::Http { status, body } => anthropic_sdk_error(*status, body),
            RequestFailure::Connection(detail) => connection_error(detail),
            RequestFailure::Body(detail) | RequestFailure::Local(detail) => detail.clone(),
        }
    }
}
