//! `api/openai-completions.js`: OpenAI Chat Completions and compatible servers (LM Studio,
//! llama.cpp, vLLM, OpenRouter, DeepSeek, ...).
//!
//! Not ported (v0.1): grammar (custom) tools, strict JSON-schema tools, GitHub Copilot dynamic
//! headers, OpenRouter reported cost, the `PI_CACHE_RETENTION` env fallback.

use std::collections::HashMap;

use aiden_json::{Object, Value};

use super::{
    Headers, HttpRequest, ProtocolStream, body_text, default_user_agent, has_option_header, mapped_effort,
    reasoning_effort, resolve_cache_retention,
};
use crate::error::{RequestFailure, connection_error, format_openai_http_error};
use crate::event::AssistantMessageEvent;
use crate::hash::short_hash;
use crate::models::calculate_cost;
use crate::options::{
    clamp_max_tokens_to_context, clamp_thinking_budget_to_answer_room, resolve_sampling_params,
    thinking_budget_for_level,
};
use crate::sse::SseFrame;
use crate::streaming_json::ToolCallArgumentsStream;
use crate::transcript::{
    ToolSupport, render_system_message_update, resolve_transcript, resolve_transcript_tools, system_message_text,
};
use crate::transform::transform_messages;
use crate::types::{
    AssistantMessage, CacheRetention, Content, Context, Message, MessageContent, Model, SimpleStreamOptions,
    StopReason, ThinkingBudgets, ThinkingContent, Tool, ToolCall, Usage,
};

/// Resolved `OpenAICompletionsCompat`.
#[derive(Debug, Clone, PartialEq)]
pub struct Compat {
    pub supports_store: bool,
    pub supports_developer_role: bool,
    pub supports_reasoning_effort: bool,
    pub supports_usage_in_streaming: bool,
    pub supports_finish_reason: bool,
    pub max_tokens_field: String,
    pub requires_tool_result_name: bool,
    pub requires_assistant_after_tool_result: bool,
    pub requires_non_null_assistant_content: bool,
    pub requires_tools_with_tool_history: bool,
    pub requires_thinking_as_text: bool,
    pub requires_reasoning_content_on_assistant_messages: bool,
    pub thinking_format: String,
    pub chat_template_kwargs: Object,
    pub chat_template_args: Object,
    pub zai_tool_stream: bool,
    pub supports_thinking_token_budget: bool,
    pub thinking_token_budget_field: Option<String>,
    pub supports_strict_mode: bool,
    pub supports_mid_convo_system_messages: bool,
    pub supports_mid_convo_tool_additions: bool,
    pub cache_control_format: Option<String>,
    pub send_session_affinity_headers: bool,
    pub session_affinity_format: String,
    pub supports_long_cache_retention: bool,
    pub prompt_cache_key_mode: Option<String>,
    pub vllm_priority: Option<Value>,
}

/// `detectCompat(model)` overridden by `model.compat` (`getCompat`).
pub fn compat(model: &Model) -> Compat {
    let provider = model.provider.as_str();
    let base = model.base_url.as_str();
    let is_zai = provider == "zai"
        || provider == "zai-coding-cn"
        || base.contains("api.z.ai")
        || base.contains("open.bigmodel.cn");
    let is_together = provider == "together" || base.contains("api.together.ai") || base.contains("api.together.xyz");
    let is_moonshot = provider == "moonshotai" || provider == "moonshotai-cn" || base.contains("api.moonshot.");
    let is_openrouter = provider == "openrouter" || base.contains("openrouter.ai");
    let is_cf_workers = provider == "cloudflare-workers-ai" || base.contains("api.cloudflare.com");
    let is_cf_gateway = provider == "cloudflare-ai-gateway" || base.contains("gateway.ai.cloudflare.com");
    let is_nvidia = provider == "nvidia" || base.contains("integrate.api.nvidia.com");
    let is_ant_ling = provider == "ant-ling" || base.contains("api.ant-ling.com");
    let is_cerebras = provider == "cerebras" || base.contains("cerebras.ai");
    let is_deepseek = provider == "deepseek" || base.to_lowercase().contains("deepseek.com");
    let is_grok = provider == "xai" || base.contains("api.x.ai");
    let is_non_standard = is_nvidia
        || is_cerebras
        || is_grok
        || is_together
        || base.contains("chutes.ai")
        || is_deepseek
        || is_zai
        || is_moonshot
        || provider == "opencode"
        || base.contains("opencode.ai")
        || is_cf_workers
        || is_cf_gateway
        || is_ant_ling;
    let use_max_tokens = base.contains("chutes.ai")
        || is_deepseek
        || is_moonshot
        || is_cf_gateway
        || is_together
        || is_nvidia
        || is_ant_ling
        || is_zai;
    let is_openai = provider == "openai" || base.contains("api.openai.com");
    let thinking_format = if is_deepseek {
        "deepseek"
    } else if is_zai {
        "zai"
    } else if is_together {
        "together"
    } else if is_ant_ling {
        "ant-ling"
    } else if is_openrouter {
        "openrouter"
    } else {
        "openai"
    };
    let b = |key: &str, default: bool| model.compat_bool(key).unwrap_or(default);
    let s = |key: &str, default: &str| model.compat(key).and_then(Value::as_str).unwrap_or(default).to_owned();
    let o = |key: &str| model.compat(key).and_then(Value::as_object).cloned().unwrap_or_default();
    Compat {
        supports_store: b("supportsStore", !is_non_standard),
        supports_developer_role: b("supportsDeveloperRole", is_openai),
        supports_reasoning_effort: b(
            "supportsReasoningEffort",
            !is_grok && !is_zai && !is_moonshot && !is_together && !is_cf_gateway && !is_nvidia && !is_ant_ling,
        ),
        supports_usage_in_streaming: b("supportsUsageInStreaming", true),
        supports_finish_reason: b("supportsFinishReason", true),
        max_tokens_field: s("maxTokensField", if use_max_tokens { "max_tokens" } else { "max_completion_tokens" }),
        requires_tool_result_name: b("requiresToolResultName", false),
        requires_assistant_after_tool_result: b("requiresAssistantAfterToolResult", false),
        requires_non_null_assistant_content: b("requiresNonNullAssistantContent", false),
        requires_tools_with_tool_history: b("requiresToolsWithToolHistory", false),
        requires_thinking_as_text: b("requiresThinkingAsText", false),
        requires_reasoning_content_on_assistant_messages: b("requiresReasoningContentOnAssistantMessages", is_deepseek),
        thinking_format: s("thinkingFormat", thinking_format),
        chat_template_kwargs: o("chatTemplateKwargs"),
        chat_template_args: o("chatTemplateArgs"),
        zai_tool_stream: b("zaiToolStream", false),
        supports_thinking_token_budget: b("supportsThinkingTokenBudget", false),
        thinking_token_budget_field: model
            .compat("thinkingTokenBudgetField")
            .and_then(Value::as_str)
            .map(str::to_owned),
        supports_strict_mode: b("supportsStrictMode", false),
        supports_mid_convo_system_messages: b("supportsMidConvoSystemMessages", false),
        supports_mid_convo_tool_additions: b("supportsMidConvoToolAdditions", false),
        cache_control_format: model.compat("cacheControlFormat").and_then(Value::as_str).map(str::to_owned).or_else(
            || (provider == "openrouter" && model.id.starts_with("anthropic/")).then(|| "anthropic".to_owned()),
        ),
        send_session_affinity_headers: b("sendSessionAffinityHeaders", is_openrouter),
        session_affinity_format: s("sessionAffinityFormat", if is_openrouter { "openrouter" } else { "openai" }),
        supports_long_cache_retention: b(
            "supportsLongCacheRetention",
            !(is_together || is_cf_workers || is_cf_gateway || is_nvidia || is_ant_ling),
        ),
        prompt_cache_key_mode: model.compat("promptCacheKeyMode").and_then(Value::as_str).map(str::to_owned),
        vllm_priority: model.compat("vllmPriority").cloned(),
    }
}

/// `getClientApiKey(provider, apiKey, headers)`.
pub fn client_api_key(model: &Model, options: &SimpleStreamOptions) -> Result<String, String> {
    match options.api_key.as_deref() {
        Some(key) if !key.is_empty() => Ok(key.to_owned()),
        _ if has_option_header(&options.headers, "authorization")
            || has_option_header(&options.headers, "cf-aig-authorization") =>
        {
            Ok("unused".to_owned())
        }
        _ => Err(format!("No API key for provider: {}", model.provider)),
    }
}

/// The resolved `streamSimple` options this protocol reads.
#[derive(Debug, Clone, Default)]
struct StreamOptions {
    max_tokens: f64,
    temperature: Option<f64>,
    sampling_params: Option<Object>,
    reasoning_effort: Option<String>,
    thinking_budgets: Option<ThinkingBudgets>,
    tool_choice: Option<String>,
    session_id: Option<String>,
    cache_retention: CacheRetention,
}

fn obj(pairs: impl IntoIterator<Item = (&'static str, Value)>) -> Value {
    Value::Object(pairs.into_iter().collect())
}

fn text_part(text: &str) -> Value {
    obj([("type", Value::from("text")), ("text", Value::from(text))])
}

fn image_url(mime: &str, data: &str) -> Value {
    obj([
        ("type", Value::from("image_url")),
        ("image_url", obj([("url", Value::from(format!("data:{mime};base64,{data}")))])),
    ])
}

/// `convertTools(tools, compat)` for JSON-schema function tools.
pub fn convert_tools(tools: &[Tool], compat: &Compat) -> Vec<Value> {
    tools
        .iter()
        .map(|tool| {
            let mut function = Object::new();
            function.insert("name", Value::from(tool.name.as_str()));
            function.insert("description", Value::from(tool.description.as_str()));
            function.insert("parameters", tool.parameters.clone());
            if compat.supports_strict_mode {
                function.insert("strict", Value::Bool(false));
            }
            obj([("type", Value::from("function")), ("function", Value::Object(function))])
        })
        .collect()
}

const REASONING_FIELDS: [&str; 3] = ["reasoning", "reasoning_content", "reasoning_text"];

fn is_reasoning_detail(detail: &Value) -> bool {
    let Some(o) = detail.as_object() else { return false };
    let id_ok = o.get("id").is_none_or(|v| v.is_null() || v.as_str().is_some());
    let format_ok = o.get("format").is_none_or(|v| v.as_str().is_some());
    let index_ok = o.get("index").is_none_or(|v| v.as_f64().is_some());
    if !(id_ok && format_ok && index_ok) {
        return false;
    }
    match o.get("type").and_then(Value::as_str) {
        Some("reasoning.summary") => o.get("summary").and_then(Value::as_str).is_some(),
        Some("reasoning.encrypted") => o.get("data").and_then(Value::as_str).is_some(),
        Some("reasoning.text") => {
            o.get("text").and_then(Value::as_str).is_some()
                && o.get("signature").is_none_or(|v| v.is_null() || v.as_str().is_some())
        }
        _ => false,
    }
}

fn parse_reasoning_details(signature: Option<&str>) -> Option<Vec<Value>> {
    let parsed = aiden_json::parse(signature.filter(|s| !s.is_empty())?).ok()?;
    let items = parsed.as_array()?;
    (!items.is_empty() && items.iter().all(is_reasoning_detail)).then(|| items.clone())
}

fn parse_legacy_encrypted_detail(signature: Option<&str>) -> Option<Value> {
    let parsed = aiden_json::parse(signature.filter(|s| !s.is_empty())?).ok()?;
    let ok = is_reasoning_detail(&parsed)
        && parsed.get("type").and_then(Value::as_str) == Some("reasoning.encrypted")
        && parsed.get("id").and_then(Value::as_str).is_some_and(|s| !s.is_empty())
        && parsed.get("data").and_then(Value::as_str).is_some_and(|s| !s.is_empty());
    ok.then_some(parsed)
}

fn sanitize_id_part(part: &str) -> String {
    part.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect()
}

fn js_slice(text: &str, end: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    String::from_utf16_lossy(&units[..end.min(units.len())])
}

fn normalize_tool_call_id(model: &Model, id: &str) -> String {
    if let Some((call, item)) = id.split_once('|') {
        let call_id = sanitize_id_part(call);
        let item_id = sanitize_id_part(item);
        let combined = if item_id.is_empty() { call_id.clone() } else { format!("{call_id}_{item_id}") };
        if combined.encode_utf16().count() <= 40 {
            return combined;
        }
        let hash = js_slice(&short_hash(id), 8);
        let prefix = js_slice(&call_id, 1.max(40 - hash.len() - 1));
        return format!("{prefix}_{hash}");
    }
    if model.provider == "openai" && id.encode_utf16().count() > 40 {
        return js_slice(id, 40);
    }
    id.to_owned()
}

/// `convertMessages(model, context, compat)`.
pub fn convert_messages(model: &Model, messages: &[Message], compat: &Compat) -> Vec<Value> {
    let normalized = resolve_transcript(messages, compat.supports_mid_convo_system_messages);
    let normalize = |id: &str, _source: &AssistantMessage| normalize_tool_call_id(model, id);
    let transformed = transform_messages(&normalized, model, Some(&normalize), 0.0);
    let support = if compat.supports_mid_convo_system_messages && compat.supports_mid_convo_tool_additions {
        ToolSupport::Additions
    } else {
        ToolSupport::None
    };
    let transcript_tools = resolve_transcript_tools(&normalized, support);
    let instruction_role = if model.reasoning && compat.supports_developer_role { "developer" } else { "system" };
    let mut params: Vec<Value> = Vec::new();
    let mut last_role: Option<&str> = None;
    let mut system_index = 0;
    let mut i = 0;
    while i < transformed.len() {
        let msg = &transformed[i];
        if compat.requires_assistant_after_tool_result
            && last_role == Some("toolResult")
            && matches!(msg, Message::User(_))
        {
            params.push(obj([
                ("role", Value::from("assistant")),
                ("content", Value::from("I have processed the tool results.")),
            ]));
        }
        match msg {
            Message::System(system) => {
                let added = if system_index >= transcript_tools.folded_system_messages {
                    system.tools_added.clone().unwrap_or_default()
                } else {
                    Vec::new()
                };
                system_index += 1;
                if !added.is_empty() {
                    params.push(obj([
                        ("role", Value::from("system")),
                        ("tools", Value::Array(convert_tools(&added, compat))),
                    ]));
                }
                let text = if i == 0 { system_message_text(system) } else { render_system_message_update(system) };
                if !text.is_empty() {
                    params.push(obj([("role", Value::from(instruction_role)), ("content", Value::from(text))]));
                }
                last_role = Some("system");
            }
            Message::User(user) => {
                match &user.content {
                    MessageContent::Text(text) => {
                        params.push(obj([("role", Value::from("user")), ("content", Value::from(text.as_str()))]));
                    }
                    MessageContent::Blocks(blocks) => {
                        let content: Vec<Value> = blocks
                            .iter()
                            .filter(|b| !matches!(b, Content::Text(t) if t.text.is_empty()))
                            .filter_map(|b| match b {
                                Content::Text(t) => Some(text_part(&t.text)),
                                Content::Image(img) => Some(image_url(&img.mime_type, &img.data)),
                                _ => None,
                            })
                            .collect();
                        if content.is_empty() {
                            i += 1;
                            continue;
                        }
                        params.push(obj([("role", Value::from("user")), ("content", Value::Array(content))]));
                    }
                }
                last_role = Some("user");
            }
            Message::Assistant(assistant) => {
                let mut out = Object::new();
                out.insert("role", Value::from("assistant"));
                out.insert(
                    "content",
                    if compat.requires_assistant_after_tool_result || compat.requires_non_null_assistant_content {
                        Value::from("")
                    } else {
                        Value::Null
                    },
                );
                let text_parts: Vec<&str> = assistant
                    .content
                    .iter()
                    .filter_map(|b| match b {
                        Content::Text(t) if !t.text.trim().is_empty() => Some(t.text.as_str()),
                        _ => None,
                    })
                    .collect();
                let assistant_text = text_parts.concat();
                let thinking: Vec<&ThinkingContent> = assistant
                    .content
                    .iter()
                    .filter_map(|b| match b {
                        Content::Thinking(t) => Some(t),
                        _ => None,
                    })
                    .collect();
                let calls: Vec<&ToolCall> = assistant
                    .content
                    .iter()
                    .filter_map(|b| match b {
                        Content::ToolCall(c) => Some(c),
                        _ => None,
                    })
                    .collect();
                let signed = thinking.iter().find_map(|t| parse_reasoning_details(t.thinking_signature.as_deref()));
                let legacy: Vec<Value> = calls
                    .iter()
                    .filter_map(|c| parse_legacy_encrypted_detail(c.thought_signature.as_deref()))
                    .collect();
                let preserved = signed.or((!legacy.is_empty()).then_some(legacy));
                let non_empty: Vec<&&ThinkingContent> =
                    thinking.iter().filter(|t| !t.thinking.trim().is_empty()).collect();
                if !non_empty.is_empty() {
                    if compat.requires_thinking_as_text {
                        let thinking_text =
                            non_empty.iter().map(|t| t.thinking.as_str()).collect::<Vec<_>>().join("\n\n");
                        let mut content = vec![text_part(&thinking_text)];
                        content.extend(text_parts.iter().map(|t| text_part(t)));
                        out.insert("content", Value::Array(content));
                    } else {
                        if !assistant_text.is_empty() {
                            out.insert("content", Value::from(assistant_text.as_str()));
                        }
                        if preserved.is_none() {
                            let mut signature = non_empty[0].thinking_signature.clone();
                            if model.provider == "opencode-go" && signature.as_deref() == Some("reasoning") {
                                signature = Some("reasoning_content".to_owned());
                            }
                            if let Some(sig) = signature.filter(|s| REASONING_FIELDS.contains(&s.as_str())) {
                                let joined =
                                    non_empty.iter().map(|t| t.thinking.as_str()).collect::<Vec<_>>().join("\n");
                                out.insert(sig, Value::from(joined));
                            }
                        }
                    }
                } else if !assistant_text.is_empty() {
                    out.insert("content", Value::from(assistant_text.as_str()));
                }
                if !calls.is_empty() {
                    let tool_calls = calls
                        .iter()
                        .map(|c| {
                            obj([
                                ("id", Value::from(c.id.as_str())),
                                ("type", Value::from("function")),
                                (
                                    "function",
                                    obj([
                                        ("name", Value::from(c.name.as_str())),
                                        (
                                            "arguments",
                                            Value::from(aiden_json::to_string(&Value::Object(c.arguments.clone()))),
                                        ),
                                    ]),
                                ),
                            ])
                        })
                        .collect();
                    out.insert("tool_calls", Value::Array(tool_calls));
                }
                if let Some(details) = preserved {
                    out.insert("reasoning_details", Value::Array(details));
                }
                if compat.requires_reasoning_content_on_assistant_messages
                    && model.reasoning
                    && !out.contains_key("reasoning_content")
                {
                    out.insert("reasoning_content", Value::from(""));
                }
                let has_content = match out.get("content") {
                    Some(Value::String(s)) => !s.is_empty(),
                    Some(Value::Array(a)) => !a.is_empty(),
                    _ => false,
                };
                if !has_content && !out.contains_key("tool_calls") {
                    i += 1;
                    continue;
                }
                params.push(Value::Object(out));
                last_role = Some("assistant");
            }
            Message::ToolResult(_) => {
                let mut images = Vec::new();
                let mut j = i;
                while let Some(Message::ToolResult(tool)) = transformed.get(j) {
                    let text = tool
                        .content
                        .iter()
                        .filter_map(|b| match b {
                            Content::Text(t) => Some(t.text.as_str()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    let has_images = tool.content.iter().any(|b| matches!(b, Content::Image(_)));
                    let result_text = if !text.trim().is_empty() {
                        text
                    } else if has_images {
                        "(see attached image)".to_owned()
                    } else {
                        "(no tool output)".to_owned()
                    };
                    let mut entry = Object::new();
                    entry.insert("role", Value::from("tool"));
                    entry.insert("content", Value::from(result_text));
                    entry.insert("tool_call_id", Value::from(tool.tool_call_id.as_str()));
                    if compat.requires_tool_result_name && !tool.tool_name.is_empty() {
                        entry.insert("name", Value::from(tool.tool_name.as_str()));
                    }
                    params.push(Value::Object(entry));
                    if has_images && model.accepts_images() {
                        for block in &tool.content {
                            if let Content::Image(img) = block {
                                images.push(image_url(&img.mime_type, &img.data));
                            }
                        }
                    }
                    j += 1;
                }
                i = j;
                if images.is_empty() {
                    last_role = Some("toolResult");
                } else {
                    if compat.requires_assistant_after_tool_result {
                        params.push(obj([
                            ("role", Value::from("assistant")),
                            ("content", Value::from("I have processed the tool results.")),
                        ]));
                    }
                    let mut content = vec![text_part("Attached image(s) from tool result:")];
                    content.extend(images);
                    params.push(obj([("role", Value::from("user")), ("content", Value::Array(content))]));
                    last_role = Some("user");
                }
                continue;
            }
        }
        i += 1;
    }
    params
}

fn has_tool_history(messages: &[Message]) -> bool {
    messages.iter().any(|m| match m {
        Message::ToolResult(_) => true,
        Message::Assistant(a) => a.content.iter().any(|b| matches!(b, Content::ToolCall(_))),
        _ => false,
    })
}

fn add_cache_control_to_text(message: &mut Value, cache_control: &Value) -> bool {
    let Some(o) = message.as_object_mut() else { return false };
    match o.get_mut("content") {
        Some(Value::String(s)) => {
            if s.is_empty() {
                return false;
            }
            let text = s.to_string();
            o.insert(
                "content",
                Value::Array(vec![obj([
                    ("type", Value::from("text")),
                    ("text", Value::from(text)),
                    ("cache_control", cache_control.clone()),
                ])]),
            );
            true
        }
        Some(Value::Array(parts)) => {
            for part in parts.iter_mut().rev() {
                if part.get("type").and_then(Value::as_str) == Some("text") {
                    if let Some(p) = part.as_object_mut() {
                        p.insert("cache_control", cache_control.clone());
                    }
                    return true;
                }
            }
            false
        }
        _ => false,
    }
}

fn apply_anthropic_cache_control(messages: &mut [Value], tools: Option<&mut Value>, cache_control: &Value) {
    let role = |m: &Value| m.get("role").and_then(Value::as_str).map(str::to_owned);
    if let Some(system) = messages.iter_mut().find(|m| matches!(role(m).as_deref(), Some("system" | "developer"))) {
        add_cache_control_to_text(system, cache_control);
    }
    if let Some(Value::Array(tools)) = tools
        && let Some(Value::Object(last)) = tools.last_mut()
    {
        last.insert("cache_control", cache_control.clone());
    }
    for message in messages.iter_mut().rev() {
        if matches!(role(message).as_deref(), Some("user" | "assistant" | "tool"))
            && add_cache_control_to_text(message, cache_control)
        {
            return;
        }
    }
}

fn chat_template_value(model: &Model, effort: Option<&str>, value: &Value, budget: Option<f64>) -> Option<Value> {
    let Some(spec) = value.as_object() else { return Some(value.clone()) };
    if effort.is_none() && spec.get("omitWhenOff").and_then(Value::as_bool).unwrap_or(false) {
        return None;
    }
    match spec.get("$var").and_then(Value::as_str) {
        Some("thinking.enabled") => return Some(Value::Bool(effort.is_some())),
        Some("thinking.budget") => return budget.map(Value::Number),
        _ => {}
    }
    let mapped = match effort {
        Some(level) => model.thinking_map(level),
        None => model.thinking_map("off"),
    };
    match mapped {
        None => effort.map(Value::from),
        Some(Value::String(s)) => Some(Value::String(s.clone())),
        Some(_) => None,
    }
}

fn chat_template_values(model: &Model, effort: Option<&str>, values: &Object, budget: Option<f64>) -> Option<Value> {
    let resolved: Object = values
        .iter()
        .filter_map(|(k, v)| chat_template_value(model, effort, v, budget).map(|r| (k.clone(), r)))
        .collect();
    (!resolved.is_empty()).then_some(Value::Object(resolved))
}

fn build_params(model: &Model, messages: &[Message], options: &StreamOptions, compat: &Compat) -> Object {
    let support = if compat.supports_mid_convo_system_messages && compat.supports_mid_convo_tool_additions {
        ToolSupport::Additions
    } else {
        ToolSupport::None
    };
    let transcript_tools = resolve_transcript_tools(messages, support);
    let mut converted = convert_messages(model, messages, compat);
    let retention = options.cache_retention;
    let cache_control =
        (compat.cache_control_format.as_deref() == Some("anthropic") && retention != CacheRetention::None).then(|| {
            let mut cc = Object::new();
            cc.insert("type", Value::from("ephemeral"));
            if retention == CacheRetention::Long && compat.supports_long_cache_retention {
                cc.insert("ttl", Value::from("1h"));
            }
            Value::Object(cc)
        });
    let key_mode = compat.prompt_cache_key_mode.as_deref().unwrap_or("auto");
    let supports_key = key_mode == "enabled"
        || (key_mode == "auto"
            && (model.base_url.contains("api.openai.com")
                || (retention == CacheRetention::Long && compat.supports_long_cache_retention)));
    let mut params = Object::new();
    params.insert("model", Value::from(model.id.as_str()));
    params.insert("messages", Value::Null);
    params.insert("stream", Value::Bool(true));
    if retention != CacheRetention::None
        && supports_key
        && let Some(key) = &options.session_id
    {
        params.insert("prompt_cache_key", Value::from(clamp_prompt_cache_key(key)));
    }
    if retention == CacheRetention::Long && compat.supports_long_cache_retention {
        params.insert("prompt_cache_retention", Value::from("24h"));
    }
    if compat.supports_usage_in_streaming {
        params.insert("stream_options", obj([("include_usage", Value::Bool(true))]));
    }
    if compat.supports_store {
        params.insert("store", Value::Bool(false));
    }
    if options.max_tokens != 0.0 && !options.max_tokens.is_nan() {
        let field = if compat.max_tokens_field == "max_tokens" { "max_tokens" } else { "max_completion_tokens" };
        params.insert(field, Value::Number(options.max_tokens));
    }
    if let Some(t) = options.temperature {
        params.insert("temperature", Value::Number(t));
    }
    let mut tools = None;
    if !transcript_tools.request_tools.is_empty() {
        tools = Some(Value::Array(convert_tools(&transcript_tools.request_tools, compat)));
    } else if compat.requires_tools_with_tool_history && has_tool_history(messages) {
        tools = Some(Value::Array(Vec::new()));
    }
    if let Some(cc) = &cache_control {
        apply_anthropic_cache_control(&mut converted, tools.as_mut(), cc);
    }
    params.insert("messages", Value::Array(converted));
    if let Some(tools) = tools {
        let non_empty = tools.as_array().is_some_and(|t| !t.is_empty());
        params.insert("tools", tools);
        if non_empty && compat.zai_tool_stream {
            params.insert("tool_stream", Value::Bool(true));
        }
    }
    if let Some(choice) = &options.tool_choice {
        params.insert("tool_choice", Value::from(choice.as_str()));
    }
    if let Some(priority) = &compat.vllm_priority {
        params.insert("priority", priority.clone());
    }
    let budget_field = compat
        .thinking_token_budget_field
        .clone()
        .or_else(|| compat.supports_thinking_token_budget.then(|| "thinking_token_budget".to_owned()));
    let effort = options.reasoning_effort.as_deref();
    let budget = effort.filter(|_| model.reasoning).and_then(|level| {
        let ceiling = params
            .get("max_tokens")
            .or_else(|| params.get("max_completion_tokens"))
            .and_then(Value::as_f64)
            .unwrap_or(model.max_tokens);
        let b = clamp_thinking_budget_to_answer_room(
            thinking_budget_for_level(level, options.thinking_budgets.as_ref()),
            ceiling,
        );
        (b > 0.0).then_some(b)
    });
    let off = model.thinking_map("off");
    let off_not_null = !off.is_some_and(Value::is_null);
    let format = compat.thinking_format.as_str();
    if model.reasoning {
        match format {
            "zai" => {
                params.insert(
                    "thinking",
                    if effort.is_some() {
                        obj([("type", Value::from("enabled")), ("clear_thinking", Value::Bool(false))])
                    } else {
                        obj([("type", Value::from("disabled"))])
                    },
                );
                if let Some(level) = effort.filter(|_| compat.supports_reasoning_effort) {
                    match model.thinking_map(level) {
                        None => {
                            params.insert("reasoning_effort", Value::from(level));
                        }
                        Some(Value::String(s)) => {
                            params.insert("reasoning_effort", Value::String(s.clone()));
                        }
                        Some(_) => {}
                    }
                }
            }
            "qwen" => {
                params.insert("enable_thinking", Value::Bool(effort.is_some()));
                if let Some(level) = effort.filter(|_| compat.supports_reasoning_effort) {
                    let mapped = mapped_effort(model, level);
                    if mapped.as_str().is_some() {
                        params.insert("reasoning_effort", mapped);
                    }
                }
            }
            "qwen-chat-template" => {
                params.insert(
                    "chat_template_kwargs",
                    obj([("enable_thinking", Value::Bool(effort.is_some())), ("preserve_thinking", Value::Bool(true))]),
                );
            }
            "chat-template" => {
                if let Some(v) = chat_template_values(model, effort, &compat.chat_template_kwargs, budget) {
                    params.insert("chat_template_kwargs", v);
                }
            }
            "baseten" => {
                if let Some(v) = chat_template_values(model, effort, &compat.chat_template_args, budget) {
                    params.insert("chat_template_args", v);
                }
                if compat.supports_reasoning_effort {
                    let mapped = match effort {
                        Some(level) => model.thinking_map(level),
                        None => model.thinking_map("off"),
                    };
                    let value = match mapped {
                        None => effort.map(Value::from),
                        Some(v) => Some(v.clone()),
                    };
                    if let Some(v) = value.filter(|v| v.as_str().is_some()) {
                        params.insert("reasoning_effort", v);
                    }
                }
            }
            "deepseek" => {
                if effort.is_some() {
                    params.insert("thinking", obj([("type", Value::from("enabled"))]));
                } else if off_not_null {
                    params.insert("thinking", obj([("type", Value::from("disabled"))]));
                }
                if let Some(level) = effort.filter(|_| compat.supports_reasoning_effort) {
                    params.insert("reasoning_effort", mapped_effort(model, level));
                }
            }
            "openrouter" => {
                if let Some(level) = effort {
                    params.insert("reasoning", obj([("effort", mapped_effort(model, level))]));
                } else if off_not_null {
                    params.insert("reasoning", obj([("effort", off.cloned().unwrap_or_else(|| Value::from("none")))]));
                }
            }
            "ant-ling" => {
                if let Some(Value::String(s)) = effort.and_then(|level| model.thinking_map(level)) {
                    params.insert("reasoning", obj([("effort", Value::String(s.clone()))]));
                }
            }
            "together" => {
                params.insert("reasoning", obj([("enabled", Value::Bool(effort.is_some()))]));
                if let Some(level) = effort.filter(|_| compat.supports_reasoning_effort) {
                    params.insert("reasoning_effort", mapped_effort(model, level));
                }
            }
            "string-thinking" => {
                if let Some(level) = effort {
                    params.insert("thinking", mapped_effort(model, level));
                } else if off_not_null {
                    params.insert("thinking", off.cloned().unwrap_or_else(|| Value::from("none")));
                }
            }
            _ => {
                if compat.supports_reasoning_effort {
                    if let Some(level) = effort {
                        params.insert("reasoning_effort", mapped_effort(model, level));
                    } else if let Some(Value::String(s)) = off {
                        params.insert("reasoning_effort", Value::String(s.clone()));
                    }
                }
            }
        }
    }
    if let (Some(field), Some(b)) = (budget_field, budget) {
        params.insert(field, Value::Number(b));
    }
    if let Some(routing) = model.compat("openRouterRouting") {
        params.insert("provider", routing.clone());
    }
    if let Some(routing) = model.compat("vercelGatewayRouting").and_then(Value::as_object) {
        let mut gateway = Object::new();
        for key in ["only", "order"] {
            if let Some(v) = routing.get(key).filter(|v| !v.is_null()) {
                gateway.insert(key, v.clone());
            }
        }
        if !gateway.is_empty() {
            params.insert("providerOptions", obj([("gateway", Value::Object(gateway))]));
        }
    }
    if let Some(sampling) = resolve_sampling_params(model, effort.unwrap_or("off"), options.sampling_params.as_ref()) {
        for (k, v) in sampling {
            params.insert(k, v);
        }
    }
    params
}

/// `clampOpenAIPromptCacheKey(key)`: at most 64 code points.
pub fn clamp_prompt_cache_key(key: &str) -> String {
    key.chars().take(64).collect()
}

fn stream_options(model: &Model, messages: &[Message], options: &SimpleStreamOptions) -> StreamOptions {
    StreamOptions {
        max_tokens: clamp_max_tokens_to_context(model, messages, options.max_tokens.unwrap_or(model.max_tokens)),
        temperature: options.temperature,
        sampling_params: resolve_sampling_params(
            model,
            options.reasoning.as_deref().unwrap_or("off"),
            options.sampling_params.as_ref(),
        ),
        reasoning_effort: reasoning_effort(model, options),
        thinking_budgets: options.thinking_budgets.clone(),
        tool_choice: options.tool_choice.clone(),
        session_id: options.session_id.clone(),
        cache_retention: resolve_cache_retention(options),
    }
}

/// `streamSimple` up to the request: the URL, headers and body pi's OpenAI client sends.
pub fn build_request(model: &Model, context: &Context, options: &SimpleStreamOptions) -> Result<HttpRequest, String> {
    let api_key = client_api_key(model, options)?;
    let compat = compat(model);
    let messages = crate::transcript::normalize_context(context);
    let resolved = stream_options(model, &messages, options);
    let normalized = resolve_transcript(&messages, compat.supports_mid_convo_system_messages);
    let params = build_params(model, &normalized, &resolved, &compat);
    let mut headers = Headers::default();
    headers.set("accept", Some("application/json"));
    headers.set("content-type", Some("application/json"));
    headers.set("authorization", Some(&format!("Bearer {api_key}")));
    headers.set("user-agent", Some(&options.user_agent.clone().unwrap_or_else(default_user_agent)));
    headers.merge_object(model.headers.as_ref());
    let session = if resolved.cache_retention == CacheRetention::None { None } else { resolved.session_id.as_deref() };
    if let Some(session) = session.filter(|_| compat.send_session_affinity_headers) {
        if compat.session_affinity_format == "openrouter" {
            headers.set("x-session-id", Some(session));
        } else {
            if compat.session_affinity_format == "openai" {
                headers.set("session_id", Some(session));
            }
            headers.set("x-client-request-id", Some(session));
            headers.set("x-session-affinity", Some(session));
        }
    }
    headers.merge_options(&options.headers);
    Ok(HttpRequest {
        url: format!("{}/chat/completions", model.base_url.trim_end_matches('/')),
        headers: headers.into_vec(),
        body: body_text(&params),
    })
}

fn map_stop_reason(reason: &str) -> (StopReason, Option<String>) {
    match reason {
        "stop" | "end" => (StopReason::Stop, None),
        "length" => (StopReason::Length, None),
        "function_call" | "tool_calls" => (StopReason::ToolUse, None),
        other => (StopReason::Error, Some(format!("Provider finish_reason: {other}"))),
    }
}

/// `parseChunkUsage(rawUsage, model)`.
pub fn parse_chunk_usage(raw: &Value, model: &Model) -> Usage {
    let num = |v: Option<&Value>| v.and_then(Value::as_f64);
    let or_zero = |v: Option<&Value>| num(v).filter(|n| *n != 0.0 && !n.is_nan()).unwrap_or(0.0);
    let details = raw.get("prompt_tokens_details");
    let prompt = or_zero(raw.get("prompt_tokens"));
    let cache_read = num(details.and_then(|d| d.get("cached_tokens")))
        .or_else(|| num(raw.get("prompt_cache_hit_tokens")))
        .or_else(|| num(raw.get("cached_tokens")))
        .unwrap_or(0.0);
    let cache_write = or_zero(details.and_then(|d| d.get("cache_write_tokens")));
    let input = 0.0_f64.max(prompt - cache_read - cache_write);
    let output = or_zero(raw.get("completion_tokens"));
    let reasoning = num(raw.get("completion_tokens_details").and_then(|d| d.get("reasoning_tokens")))
        .filter(|n| *n != 0.0)
        .or_else(|| num(raw.get("reasoning_tokens")).filter(|n| *n != 0.0))
        .unwrap_or(0.0);
    let mut usage = Usage {
        input,
        output,
        cache_read,
        cache_write,
        cache_write_1h: None,
        reasoning: Some(reasoning),
        total_tokens: input + output + cache_read + cache_write,
        cost: Default::default(),
    };
    calculate_cost(model, &mut usage);
    usage
}

#[derive(Debug)]
struct ToolState {
    stream_index: Option<i64>,
    arguments: ToolCallArgumentsStream,
}

/// The stream parser (`for await (const chunk of openaiStream)` and what follows).
#[derive(Debug)]
pub struct Parser {
    model: Model,
    compat: Compat,
    output: AssistantMessage,
    streamed_reasoning_details: Option<Vec<Value>>,
    text_block: Option<usize>,
    thinking_block: Option<usize>,
    has_finish_reason: bool,
    by_index: HashMap<i64, usize>,
    by_id: HashMap<String, usize>,
    tools: HashMap<usize, ToolState>,
    done: bool,
}

impl Parser {
    /// A parser for `model`, stamping the message with `timestamp` (`Date.now()`).
    pub fn new(model: &Model, timestamp: f64) -> Self {
        Self {
            model: model.clone(),
            compat: compat(model),
            output: AssistantMessage::pending(model, timestamp),
            streamed_reasoning_details: None,
            text_block: None,
            thinking_block: None,
            has_finish_reason: false,
            by_index: HashMap::new(),
            by_id: HashMap::new(),
            tools: HashMap::new(),
            done: false,
        }
    }

    fn apply_reasoning_details(&mut self, index: usize) {
        if let (Some(details), Some(Content::Thinking(block))) =
            (&self.streamed_reasoning_details, self.output.content.get_mut(index))
        {
            block.thinking_signature = Some(aiden_json::to_string(&Value::Array(details.clone())));
        }
    }

    fn ensure_text(&mut self, events: &mut Vec<AssistantMessageEvent>) -> usize {
        if let Some(i) = self.text_block {
            return i;
        }
        self.output.content.push(Content::text(""));
        let i = self.output.content.len() - 1;
        self.text_block = Some(i);
        events.push(AssistantMessageEvent::TextStart { content_index: i });
        i
    }

    fn ensure_thinking(&mut self, signature: &str, events: &mut Vec<AssistantMessageEvent>) -> usize {
        if let Some(i) = self.thinking_block {
            return i;
        }
        self.output.content.push(Content::Thinking(ThinkingContent {
            thinking: String::new(),
            thinking_signature: Some(signature.to_owned()),
            redacted: None,
        }));
        let i = self.output.content.len() - 1;
        self.thinking_block = Some(i);
        events.push(AssistantMessageEvent::ThinkingStart { content_index: i });
        i
    }

    fn ensure_tool(&mut self, call: &Value, events: &mut Vec<AssistantMessageEvent>) -> usize {
        let stream_index = call.get("index").and_then(Value::as_f64).map(|n| n as i64);
        let id = call.get("id").and_then(Value::as_str).filter(|s| !s.is_empty());
        let name = call.get("function").and_then(|f| f.get("name")).and_then(Value::as_str).unwrap_or("");
        let mut found = stream_index.and_then(|i| self.by_index.get(&i).copied());
        if found.is_none() {
            found = id.and_then(|id| self.by_id.get(id).copied());
        }
        let index = match found {
            Some(i) => i,
            None => {
                self.output.content.push(Content::ToolCall(ToolCall {
                    id: id.unwrap_or("").to_owned(),
                    name: name.to_owned(),
                    arguments: Object::new(),
                    thought_signature: None,
                    namespace: None,
                    arguments_error: None,
                }));
                let i = self.output.content.len() - 1;
                self.tools.insert(i, ToolState { stream_index, arguments: ToolCallArgumentsStream::default() });
                if let Some(si) = stream_index {
                    self.by_index.insert(si, i);
                }
                if let Some(id) = id {
                    self.by_id.insert(id.to_owned(), i);
                }
                events.push(AssistantMessageEvent::ToolcallStart {
                    content_index: i,
                    partial: crate::event::tool_call_block(&self.output.content, i),
                });
                i
            }
        };
        if let Some(state) = self.tools.get_mut(&index)
            && let (Some(si), None) = (stream_index, state.stream_index)
        {
            state.stream_index = Some(si);
            self.by_index.insert(si, index);
        }
        if let Some(id) = id {
            self.by_id.insert(id.to_owned(), index);
        }
        if let Some(Content::ToolCall(block)) = self.output.content.get_mut(index)
            && block.name.is_empty()
            && !name.is_empty()
        {
            block.name = name.to_owned();
        }
        index
    }

    fn chunk(&mut self, chunk: &Value, events: &mut Vec<AssistantMessageEvent>) {
        if !chunk.is_object() {
            return;
        }
        if self.output.response_id.as_deref().is_none_or(str::is_empty)
            && let Some(id) = chunk.get("id").and_then(Value::as_str)
        {
            self.output.response_id = Some(id.to_owned());
        }
        if let Some(m) = chunk.get("model").and_then(Value::as_str)
            && !m.is_empty()
            && m != self.model.id
            && self.output.response_model.is_none()
        {
            self.output.response_model = Some(m.to_owned());
        }
        let usage = chunk.get("usage").filter(|u| u.is_object());
        if let Some(u) = usage {
            self.output.usage = parse_chunk_usage(u, &self.model);
        }
        let Some(choice) = chunk.get("choices").and_then(Value::as_array).and_then(|c| c.first()) else { return };
        if usage.is_none()
            && let Some(u) = choice.get("usage").filter(|u| u.is_object())
        {
            self.output.usage = parse_chunk_usage(u, &self.model);
        }
        if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str).filter(|r| !r.is_empty()) {
            self.output.raw_stop_reason = Some(reason.to_owned());
            let (stop, message) = map_stop_reason(reason);
            self.output.stop_reason = stop;
            if let Some(m) = message {
                self.output.error_message = Some(m);
            }
            self.has_finish_reason = true;
        }
        let Some(delta) = choice.get("delta").filter(|d| d.is_object()) else { return };
        let found = ["reasoning_content", "reasoning", "reasoning_text"]
            .into_iter()
            .find(|f| delta.get(f).and_then(Value::as_str).is_some_and(|s| !s.is_empty()));
        if let Some(field) = found {
            let text = delta.get(field).and_then(Value::as_str).unwrap_or("").to_owned();
            let signature =
                if self.model.provider == "opencode-go" && field == "reasoning" { "reasoning_content" } else { field };
            let i = self.ensure_thinking(signature, events);
            if let Some(Content::Thinking(block)) = self.output.content.get_mut(i) {
                block.thinking.push_str(&text);
            }
            events.push(AssistantMessageEvent::ThinkingDelta { content_index: i, delta: text });
        }
        if let Some(details) = delta.get("reasoning_details").and_then(Value::as_array) {
            for detail in details.iter().filter(|d| is_reasoning_detail(d)) {
                self.ensure_thinking("", events);
                let list = self.streamed_reasoning_details.get_or_insert_with(Vec::new);
                append_reasoning_detail(list, detail);
            }
        }
        if let Some(text) = delta.get("content").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            let i = self.ensure_text(events);
            if let Some(Content::Text(block)) = self.output.content.get_mut(i) {
                block.text.push_str(text);
            }
            events.push(AssistantMessageEvent::TextDelta { content_index: i, delta: text.to_owned() });
        }
        if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
            for call in calls {
                let i = self.ensure_tool(call, events);
                let id = call.get("id").and_then(Value::as_str).filter(|s| !s.is_empty());
                let mut piece = String::new();
                if let Some(args) = call
                    .get("function")
                    .and_then(|f| f.get("arguments"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    piece = args.to_owned();
                }
                let partial =
                    (!piece.is_empty()).then(|| self.tools.get_mut(&i).map(|s| s.arguments.append(&piece))).flatten();
                if let Some(Content::ToolCall(block)) = self.output.content.get_mut(i) {
                    if block.id.is_empty()
                        && let Some(id) = id
                    {
                        block.id = id.to_owned();
                        self.by_id.insert(id.to_owned(), i);
                    }
                    if let Some(args) = partial {
                        block.arguments = args;
                    }
                }
                events.push(AssistantMessageEvent::ToolcallDelta {
                    content_index: i,
                    delta: piece,
                    partial: crate::event::tool_call_block(&self.output.content, i),
                });
            }
        }
    }

    fn finish_blocks(&mut self, events: &mut Vec<AssistantMessageEvent>) {
        for index in 0..self.output.content.len() {
            if matches!(self.output.content[index], Content::Thinking(_)) {
                self.apply_reasoning_details(index);
            }
            if let Some(state) = self.tools.remove(&index) {
                let (arguments, error) = state.arguments.finish();
                if let Content::ToolCall(block) = &mut self.output.content[index] {
                    block.arguments = arguments;
                    if error.is_some() {
                        block.arguments_error = error;
                    }
                }
            }
            match &self.output.content[index] {
                Content::Text(t) => {
                    events.push(AssistantMessageEvent::TextEnd { content_index: index, content: t.text.clone() })
                }
                Content::Thinking(t) => events
                    .push(AssistantMessageEvent::ThinkingEnd { content_index: index, content: t.thinking.clone() }),
                Content::ToolCall(c) => {
                    events.push(AssistantMessageEvent::ToolcallEnd { content_index: index, tool_call: c.clone() })
                }
                Content::Image(_) => {}
            }
        }
    }
}

fn append_reasoning_detail(details: &mut Vec<Value>, detail: &Value) {
    let kind = detail.get("type").and_then(Value::as_str);
    if let Some(Value::Object(last)) = details.last_mut() {
        let last_kind = last.get("type").and_then(Value::as_str).map(str::to_owned);
        let merge_field = match (kind, last_kind.as_deref()) {
            (Some("reasoning.text"), Some("reasoning.text")) => Some("text"),
            (Some("reasoning.summary"), Some("reasoning.summary")) => Some("summary"),
            _ => None,
        };
        if let Some(field) = merge_field {
            let add = detail.get(field).and_then(Value::as_str).unwrap_or("");
            let joined = format!("{}{add}", last.get(field).and_then(Value::as_str).unwrap_or(""));
            last.insert(field, Value::from(joined));
            if field == "text" {
                let has = last.get("signature").and_then(Value::as_str).is_some_and(|s| !s.is_empty());
                if !has && let Some(sig) = detail.get("signature") {
                    last.insert("signature", sig.clone());
                }
            }
            if last.get("id").is_none_or(Value::is_null)
                && let Some(v) = detail.get("id")
            {
                last.insert("id", v.clone());
            }
            if last.get("format").and_then(Value::as_str).is_none_or(str::is_empty)
                && let Some(v) = detail.get("format")
            {
                last.insert("format", v.clone());
            }
            if last.get("index").is_none_or(Value::is_null)
                && let Some(v) = detail.get("index")
            {
                last.insert("index", v.clone());
            }
            return;
        }
    }
    details.push(detail.clone());
}

impl ProtocolStream for Parser {
    fn output(&self) -> &AssistantMessage {
        &self.output
    }

    fn output_mut(&mut self) -> &mut AssistantMessage {
        &mut self.output
    }

    fn flush_trailing_event(&self) -> bool {
        false
    }

    fn frame(&mut self, frame: &SseFrame, events: &mut Vec<AssistantMessageEvent>) -> Result<(), String> {
        if self.done {
            return Ok(());
        }
        if frame.data.starts_with("[DONE]") {
            self.done = true;
            return Ok(());
        }
        if frame.event.as_deref().is_some_and(|e| e.starts_with("thread.")) {
            return Ok(());
        }
        let chunk = aiden_json::parse(&frame.data)
            .map_err(|e| format!("Could not parse message into JSON: {}\nFrom chunk: {}", e, frame.data))?;
        if let Some(error) = chunk.get("error").filter(|e| !e.is_null() && !matches!(e, Value::Bool(false))) {
            return Err(match error.get("message") {
                Some(Value::String(s)) if !s.is_empty() => s.to_string(),
                _ => aiden_json::to_string(error),
            });
        }
        self.chunk(&chunk, events);
        Ok(())
    }

    fn end(&mut self, events: &mut Vec<AssistantMessageEvent>) -> Result<(), String> {
        self.finish_blocks(events);
        if self.output.stop_reason == StopReason::Aborted {
            return Err("Request was aborted".to_owned());
        }
        if !self.has_finish_reason && !self.compat.supports_finish_reason {
            let tool = self.output.content.iter().any(|b| matches!(b, Content::ToolCall(_)));
            self.output.stop_reason = if tool { StopReason::ToolUse } else { StopReason::Stop };
        }
        if self.output.stop_reason == StopReason::Error {
            return Err(self
                .output
                .error_message
                .clone()
                .unwrap_or_else(|| "Provider returned an error stop reason".to_owned()));
        }
        if (self.compat.supports_finish_reason && !self.has_finish_reason)
            || self.output.stop_reason == StopReason::Pending
        {
            return Err("Stream ended without finish_reason".to_owned());
        }
        events.push(AssistantMessageEvent::Done { reason: self.output.stop_reason, message: self.output.clone() });
        Ok(())
    }

    fn failure_message(&self, failure: &RequestFailure) -> String {
        match failure {
            RequestFailure::Http { status, body } => format_openai_http_error(*status, body, None),
            RequestFailure::Connection(detail) => connection_error(detail),
            RequestFailure::Body(detail) | RequestFailure::Local(detail) => detail.clone(),
        }
    }

    fn before_error(&mut self) {
        for index in 0..self.output.content.len() {
            if matches!(self.output.content[index], Content::Thinking(_)) {
                self.apply_reasoning_details(index);
            }
        }
    }
}

#[cfg(test)]
mod late_tool_call_identity {
    use super::*;

    fn frame(data: Value) -> SseFrame {
        SseFrame { event: None, data: aiden_json::to_string(&data), raw: Vec::new() }
    }

    fn delta(tool_call: Value) -> Value {
        aiden_json::json!({ "choices": [{ "index": 0, "delta": { "tool_calls": [tool_call] } }] })
    }

    /// pi's `partial.content[contentIndex]` on tool-call events: a call named on its first chunk
    /// and identified on a later one shows its id from that later chunk on, before `toolcall_end`.
    #[test]
    fn tool_call_events_carry_the_identity_known_so_far() {
        let model = Model { api: crate::types::API_OPENAI_COMPLETIONS.to_owned(), ..Model::default() };
        let mut parser = Parser::new(&model, 0.0);
        let mut events = Vec::new();
        parser
            .frame(
                &frame(delta(aiden_json::json!({
                    "index": 0, "type": "function", "function": { "name": "write_file", "arguments": "" }
                }))),
                &mut events,
            )
            .unwrap();
        parser
            .frame(
                &frame(delta(aiden_json::json!({
                    "index": 0, "id": "write-proof", "function": { "arguments": "{\"path\":\"fixture.txt\"" }
                }))),
                &mut events,
            )
            .unwrap();
        let seen: Vec<(&str, String, String)> = events
            .iter()
            .filter_map(|event| match event {
                AssistantMessageEvent::ToolcallStart { partial, .. }
                | AssistantMessageEvent::ToolcallDelta { partial, .. } => {
                    Some((event.kind(), partial.id.clone(), partial.name.clone()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            seen,
            vec![
                ("toolcall_start", String::new(), "write_file".to_owned()),
                ("toolcall_delta", String::new(), "write_file".to_owned()),
                ("toolcall_delta", "write-proof".to_owned(), "write_file".to_owned()),
            ]
        );
        let Some(AssistantMessageEvent::ToolcallDelta { partial, .. }) = events.last() else { panic!("{events:?}") };
        assert_eq!(partial.arguments.get("path").and_then(Value::as_str), Some("fixture.txt"));
    }
}
