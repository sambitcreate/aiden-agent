//! `api/openai-responses.js` and `api/openai-responses-shared.js`: the OpenAI Responses API.
//!
//! Not ported (v0.1): grammar (custom) tools, strict JSON-schema tools (`strict` is sent as
//! `false`), service tiers, the ChatGPT usage-limit hints.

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
use crate::options::{clamp_max_tokens_to_context, resolve_sampling_params};
use crate::sse::SseFrame;
use crate::streaming_json::ToolCallArgumentsStream;
use crate::transcript::{
    ToolSupport, normalize_context, render_system_message_update, resolve_transcript, resolve_transcript_tools,
    system_message_text,
};
use crate::transform::transform_messages;
use crate::types::{
    AssistantMessage, CacheRetention, Content, Context, Message, MessageContent, Model, SimpleStreamOptions,
    StopReason, TextContent, ThinkingContent, Tool, ToolCall, Usage,
};

/// With Azure, whose list in Pi is this one and itself.
const TOOL_CALL_PROVIDERS: [&str; 4] = ["openai", "openai-codex", "opencode", "azure"];
const MIN_OUTPUT_TOKENS: f64 = 16.0;
const CONFIGURATION_UPDATE_REQUEST_EFFORT: &str = "medium";

/// Resolved `getCompat(model)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Compat {
    pub supports_developer_role: bool,
    pub supports_mid_convo_system_messages: bool,
    pub session_affinity_format: String,
    pub prompt_cache_key_mode: String,
    pub supports_long_cache_retention: bool,
    pub supports_strict_mode: bool,
    pub supports_additional_tools: bool,
    pub supports_tool_search: bool,
    pub supports_explicit_prompt_cache_mode: bool,
    pub supports_max_output_tokens: bool,
    pub supports_mid_convo_effort: bool,
}

/// `getCompat(model)`.
pub fn compat(model: &Model) -> Compat {
    let b = |key: &str, default: bool| model.compat_bool(key).unwrap_or(default);
    let openrouter = model.provider == "openrouter" || model.base_url.contains("openrouter.ai");
    Compat {
        supports_developer_role: b("supportsDeveloperRole", true),
        supports_mid_convo_system_messages: b("supportsMidConvoSystemMessages", false),
        session_affinity_format: model
            .compat("sessionAffinityFormat")
            .and_then(Value::as_str)
            .unwrap_or(if openrouter { "openrouter" } else { "openai" })
            .to_owned(),
        prompt_cache_key_mode: model.compat("promptCacheKeyMode").and_then(Value::as_str).unwrap_or("auto").to_owned(),
        supports_long_cache_retention: b("supportsLongCacheRetention", true),
        supports_strict_mode: b("supportsStrictMode", false),
        supports_additional_tools: b("supportsAdditionalTools", false),
        supports_tool_search: b("supportsToolSearch", false),
        supports_explicit_prompt_cache_mode: b("supportsExplicitPromptCacheMode", false),
        supports_max_output_tokens: b("supportsMaxOutputTokens", true),
        supports_mid_convo_effort: b("supportsMidConvoEffort", false),
    }
}

pub(super) fn tool_support(compat: &Compat) -> ToolSupport {
    if compat.supports_mid_convo_system_messages && compat.supports_additional_tools {
        ToolSupport::Changes
    } else if compat.supports_tool_search {
        ToolSupport::Additions
    } else {
        ToolSupport::None
    }
}

fn is_chatgpt_sign_in(model: &Model, api_key: Option<&str>) -> bool {
    model.provider == "openai"
        && model.base_url == "https://api.openai.com/v1"
        && api_key.is_some_and(|k| !k.starts_with("sk-"))
}

pub(super) fn obj(pairs: impl IntoIterator<Item = (&'static str, Value)>) -> Value {
    Value::Object(pairs.into_iter().collect())
}

/// `convertResponsesTools(tools, options)` for JSON-schema tools.
pub fn convert_tools(tools: &[Tool], supports_strict_mode: bool, tool_search_result: bool) -> Vec<Value> {
    tools
        .iter()
        .map(|tool| {
            let mut out = Object::new();
            out.insert("type", Value::from("function"));
            out.insert("name", Value::from(tool.name.as_str()));
            out.insert("description", Value::from(tool.description.as_str()));
            out.insert("parameters", tool.parameters.clone());
            if tool_search_result {
                out.insert("defer_loading", Value::Bool(true));
            }
            if supports_strict_mode {
                out.insert("strict", Value::Bool(false));
            }
            Value::Object(out)
        })
        .collect()
}

fn normalize_id_part(part: &str) -> String {
    let units: Vec<u16> = part
        .encode_utf16()
        .map(|u| {
            let c = char::from_u32(u32::from(u)).unwrap_or('_');
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' { u } else { u16::from(b'_') }
        })
        .collect();
    String::from_utf16_lossy(&units[..units.len().min(64)]).trim_end_matches('_').to_owned()
}

fn js_prefix(text: &str, n: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    String::from_utf16_lossy(&units[..units.len().min(n)])
}

fn parse_text_signature(signature: Option<&str>) -> Option<(String, Option<String>)> {
    let signature = signature.filter(|s| !s.is_empty())?;
    if signature.starts_with('{')
        && let Ok(parsed) = aiden_json::parse(signature)
        && parsed.get("v").and_then(Value::as_f64) == Some(1.0)
        && let Some(id) = parsed.get("id").and_then(Value::as_str)
    {
        let phase = parsed.get("phase").and_then(Value::as_str).filter(|p| *p == "commentary" || *p == "final_answer");
        return Some((id.to_owned(), phase.map(str::to_owned)));
    }
    Some((signature.to_owned(), None))
}

fn tool_result_output(model: &Model, content: &[Content]) -> Value {
    let text = content
        .iter()
        .filter_map(|c| match c {
            Content::Text(t) => Some(t.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    let images: Vec<&crate::types::ImageContent> = content
        .iter()
        .filter_map(|c| match c {
            Content::Image(i) => Some(i),
            _ => None,
        })
        .collect();
    let has_text = !text.trim().is_empty();
    if images.is_empty() || !model.accepts_images() {
        return Value::from(if has_text {
            text
        } else if images.is_empty() {
            "(no tool output)".to_owned()
        } else {
            "(see attached image)".to_owned()
        });
    }
    let mut out = Vec::new();
    if has_text {
        out.push(obj([("type", Value::from("input_text")), ("text", Value::from(text))]));
    }
    for image in images {
        out.push(obj([
            ("type", Value::from("input_image")),
            ("detail", Value::from("auto")),
            ("image_url", Value::from(format!("data:{};base64,{}", image.mime_type, image.data))),
        ]));
    }
    Value::Array(out)
}

fn incremental_tools_notice(unavailable: &[String]) -> String {
    let notice = "This is an incremental tools update. Previously declared tools remain available unless explicitly marked unavailable. A tool declared again here is available again, and its latest definition replaces the earlier one.";
    if unavailable.is_empty() {
        notice.to_owned()
    } else {
        format!("{notice}\nStill unavailable: {}.", unavailable.join(", "))
    }
}

/// How a transcript's thinking levels reach the request (`options.effortBaseline`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum EffortBaseline {
    /// Every level is a `configuration_update` item over the request's fixed effort.
    Fixed,
    /// The first level is the request's own effort; later items carry only the changes.
    Initial,
}

/// The `configuration_update` items of one transcript (`pushConfigurationUpdate`).
struct EffortUpdates {
    baseline: EffortBaseline,
    request: Option<String>,
    previous: Option<String>,
}

impl EffortUpdates {
    fn push(&mut self, out: &mut Vec<Value>, effort: &str) {
        if self.baseline == EffortBaseline::Initial {
            if self.previous.as_deref() == Some(effort) {
                return;
            }
            self.previous = Some(effort.to_owned());
            if self.request.is_none() {
                self.request = Some(effort.to_owned());
                return;
            }
        }
        out.push(obj([
            ("type", Value::from("configuration_update")),
            ("reasoning", obj([("effort", Value::from(effort))])),
        ]));
    }
}

/// `convertResponsesMessages(model, context, OPENAI_TOOL_CALL_PROVIDERS, options)`.
pub fn convert_messages(
    model: &Model,
    messages: &[Message],
    compat: &Compat,
    configuration_update_effort: Option<&str>,
) -> Vec<Value> {
    render_transcript(model, messages, compat, configuration_update_effort, EffortBaseline::Fixed).0
}

/// `renderResponsesTranscript`: the input items and, for [`EffortBaseline::Initial`], the effort
/// the request itself must carry.
pub(super) fn render_transcript(
    model: &Model,
    messages: &[Message],
    compat: &Compat,
    configuration_update_effort: Option<&str>,
    baseline: EffortBaseline,
) -> (Vec<Value>, Option<String>) {
    let mut efforts = EffortUpdates { baseline, request: None, previous: None };
    let normalized = resolve_transcript(messages, compat.supports_mid_convo_system_messages);
    let allowed = TOOL_CALL_PROVIDERS.contains(&model.provider.as_str());
    let normalize = |id: &str, source: &AssistantMessage| -> String {
        if !allowed || !id.contains('|') {
            return normalize_id_part(id);
        }
        let mut parts = id.split('|');
        let call_id = normalize_id_part(parts.next().unwrap_or(""));
        let item_id = parts.next().unwrap_or("");
        let foreign = source.provider != model.provider || source.api != model.api;
        let mut item =
            if foreign { js_prefix(&format!("fc_{}", short_hash(item_id)), 64) } else { normalize_id_part(item_id) };
        if !item.starts_with("fc_") {
            item = normalize_id_part(&format!("fc_{item}"));
        }
        format!("{call_id}|{item}")
    };
    let transformed = transform_messages(&normalized, model, Some(&normalize), 0.0);
    let support = tool_support(compat);
    let transcript_tools = resolve_transcript_tools(&normalized, support);
    let instruction_role = if model.reasoning && model.compat_bool("supportsDeveloperRole") != Some(false) {
        "developer"
    } else {
        "system"
    };
    let mut out: Vec<Value> = Vec::new();
    let mut declared_additional = false;
    let mut unavailable: Vec<String> = Vec::new();
    let mut msg_index = 0;
    let mut system_index = 0;
    for (source_index, msg) in transformed.iter().enumerate() {
        let leading_system = source_index == 0 && matches!(msg, Message::System(_));
        match msg {
            Message::System(system) => {
                let anchors = system_index >= transcript_tools.folded_system_messages;
                system_index += 1;
                if anchors {
                    let tools = system.tools_added.clone().unwrap_or_default();
                    unavailable.retain(|n| !tools.iter().any(|t| &t.name == n));
                    if !tools.is_empty() {
                        match support {
                            ToolSupport::Changes => {
                                if declared_additional {
                                    out.push(obj([
                                        ("role", Value::from(instruction_role)),
                                        ("content", Value::from(incremental_tools_notice(&unavailable))),
                                    ]));
                                }
                                declared_additional = true;
                                out.push(obj([
                                    ("type", Value::from("additional_tools")),
                                    ("role", Value::from("developer")),
                                    ("tools", Value::Array(convert_tools(&tools, compat.supports_strict_mode, false))),
                                ]));
                            }
                            ToolSupport::Additions => {
                                let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
                                let call_id = format!(
                                    "pi_tool_load_{}",
                                    short_hash(&format!("system:{msg_index}:{}", names.join(",")))
                                );
                                out.push(obj([
                                    ("type", Value::from("tool_search_call")),
                                    ("call_id", Value::from(call_id.as_str())),
                                    ("execution", Value::from("client")),
                                    ("status", Value::from("completed")),
                                    (
                                        "arguments",
                                        obj([
                                            ("query", Value::from(names.join(" "))),
                                            ("limit", Value::from(names.len())),
                                        ]),
                                    ),
                                ]));
                                out.push(obj([
                                    ("type", Value::from("tool_search_output")),
                                    ("call_id", Value::from(call_id)),
                                    ("execution", Value::from("client")),
                                    ("status", Value::from("completed")),
                                    ("tools", Value::Array(convert_tools(&tools, compat.supports_strict_mode, true))),
                                ]));
                            }
                            ToolSupport::None => {}
                        }
                    }
                }
                let mut parts = vec![if leading_system {
                    system_message_text(system)
                } else {
                    render_system_message_update(system)
                }];
                if anchors {
                    let added: Vec<&str> = system.tools_added.iter().flatten().map(|t| t.name.as_str()).collect();
                    let removed: Vec<String> = system
                        .tools_removed
                        .iter()
                        .flatten()
                        .map(|t| t.name.clone())
                        .filter(|n| !added.contains(&n.as_str()))
                        .collect();
                    if !removed.is_empty() {
                        let list = removed.iter().map(|n| format!("- {n}")).collect::<Vec<_>>().join("\n");
                        parts.push(format!("The following tools are no longer available. Do not call them:\n{list}"));
                    }
                    for name in removed {
                        if !unavailable.contains(&name) {
                            unavailable.push(name);
                        }
                    }
                }
                let text = parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n\n");
                if !text.is_empty() {
                    out.push(obj([("role", Value::from(instruction_role)), ("content", Value::from(text))]));
                }
            }
            Message::User(user) => {
                let content: Vec<Value> = match &user.content {
                    MessageContent::Text(t) => {
                        vec![obj([("type", Value::from("input_text")), ("text", Value::from(t.as_str()))])]
                    }
                    MessageContent::Blocks(blocks) => blocks
                        .iter()
                        .filter_map(|b| match b {
                            Content::Text(t) => {
                                Some(obj([("type", Value::from("input_text")), ("text", Value::from(t.text.as_str()))]))
                            }
                            // `transformNativePdfPayload`: a PDF is a file with its name.
                            Content::Image(i) if i.is_pdf() => Some(obj([
                                ("type", Value::from("input_file")),
                                ("filename", Value::from(aiden_shared::pdf_names::pdf_name(&i.data))),
                                ("file_data", Value::from(format!("data:{};base64,{}", i.mime_type, i.data))),
                            ])),
                            Content::Image(i) => Some(obj([
                                ("type", Value::from("input_image")),
                                ("detail", Value::from("auto")),
                                ("image_url", Value::from(format!("data:{};base64,{}", i.mime_type, i.data))),
                            ])),
                            _ => None,
                        })
                        .collect(),
                };
                if !content.is_empty() {
                    out.push(obj([("role", Value::from("user")), ("content", Value::Array(content))]));
                }
            }
            Message::Assistant(assistant) => {
                let same_api = assistant.provider == model.provider && assistant.api == model.api;
                let same_model = same_api && assistant.model == model.id;
                let different_model = same_api && assistant.model != model.id;
                let mut items = Vec::new();
                let mut text_index = 0;
                for block in &assistant.content {
                    match block {
                        Content::Thinking(t) => {
                            if let Some(sig) = t.thinking_signature.as_deref().filter(|s| !s.is_empty())
                                && let Ok(item) = aiden_json::parse(sig)
                            {
                                items.push(item);
                            }
                        }
                        Content::Text(t) => {
                            let parsed = parse_text_signature(t.text_signature.as_deref());
                            let fallback = if text_index == 0 {
                                format!("msg_pi_{msg_index}")
                            } else {
                                format!("msg_pi_{msg_index}_{text_index}")
                            };
                            text_index += 1;
                            let mut id =
                                parsed.as_ref().map(|(id, _)| id.clone()).filter(|s| !s.is_empty()).unwrap_or(fallback);
                            if id.encode_utf16().count() > 64 {
                                id = format!("msg_{}", short_hash(&id));
                            }
                            let mut item = Object::new();
                            item.insert("type", Value::from("message"));
                            item.insert("role", Value::from("assistant"));
                            item.insert(
                                "content",
                                Value::Array(vec![obj([
                                    ("type", Value::from("output_text")),
                                    ("text", Value::from(t.text.as_str())),
                                    ("annotations", Value::Array(Vec::new())),
                                ])]),
                            );
                            item.insert("status", Value::from("completed"));
                            item.insert("id", Value::from(id));
                            if let Some(phase) = parsed.and_then(|(_, p)| p) {
                                item.insert("phase", Value::from(phase));
                            }
                            items.push(Value::Object(item));
                        }
                        Content::ToolCall(c) => {
                            let mut parts = c.id.split('|');
                            let call_id = parts.next().unwrap_or("").to_owned();
                            let item_id = parts.next().filter(|i| !different_model && i.starts_with("fc_"));
                            let mut item = Object::new();
                            item.insert("type", Value::from("function_call"));
                            if let Some(id) = item_id {
                                item.insert("id", Value::from(id));
                            }
                            item.insert("call_id", Value::from(call_id));
                            item.insert("name", Value::from(c.name.as_str()));
                            // OpenAI returns calls as "completed" and drops the reasoning after a
                            // replayed call that differs from its own copy.
                            item.insert("status", Value::from("completed"));
                            if let Some(ns) = c.namespace.as_deref().filter(|_| same_model) {
                                item.insert("namespace", Value::from(ns));
                            }
                            item.insert(
                                "arguments",
                                Value::from(aiden_json::to_string(&Value::Object(c.arguments.clone()))),
                            );
                            items.push(Value::Object(item));
                        }
                        Content::Image(_) => {}
                    }
                }
                if !items.is_empty() {
                    if configuration_update_effort.is_some()
                        && same_model
                        && let Some(level) = &assistant.provider_thinking_level
                    {
                        efforts.push(&mut out, level);
                    }
                    out.extend(items);
                }
            }
            Message::ToolResult(result) => {
                let call_id = result.tool_call_id.split('|').next().unwrap_or("");
                out.push(obj([
                    ("type", Value::from("function_call_output")),
                    ("call_id", Value::from(call_id)),
                    ("output", tool_result_output(model, &result.content)),
                ]));
            }
        }
        if !leading_system {
            msg_index += 1;
        }
    }
    if let Some(effort) = configuration_update_effort {
        efforts.push(&mut out, effort);
    }
    (out, efforts.request)
}

/// `buildParams`: the body of the request.
pub(super) fn build_body(model: &Model, context: &Context, options: &SimpleStreamOptions, c: &Compat) -> Object {
    let messages = normalize_context(context);
    let max_tokens = clamp_max_tokens_to_context(model, &messages, options.max_tokens.unwrap_or(model.max_tokens));
    let sampling =
        resolve_sampling_params(model, options.reasoning.as_deref().unwrap_or("off"), options.sampling_params.as_ref());
    let effort = reasoning_effort(model, options);
    let api_key_opt = options.api_key.as_deref();
    let configuration_effort = (c.supports_mid_convo_effort && !is_chatgpt_sign_in(model, api_key_opt))
        .then(|| effort.as_deref().map(|e| mapped_effort(model, e)))
        .flatten()
        .and_then(|v| v.as_str().map(str::to_owned));
    let normalized = resolve_transcript(&messages, c.supports_mid_convo_system_messages);
    let transcript_tools = resolve_transcript_tools(&normalized, tool_support(c));
    let input = convert_messages(model, &normalized, c, configuration_effort.as_deref());
    let retention = resolve_cache_retention(options);
    let omit = is_chatgpt_sign_in(model, api_key_opt);
    let mut params = Object::new();
    params.insert("model", Value::from(model.id.as_str()));
    params.insert("input", Value::Array(input));
    params.insert("stream", Value::Bool(true));
    if retention != CacheRetention::None
        && c.prompt_cache_key_mode != "disabled"
        && let Some(session) = &options.session_id
    {
        params.insert("prompt_cache_key", Value::from(super::openai_completions::clamp_prompt_cache_key(session)));
    }
    if !omit
        && retention == CacheRetention::Long
        && c.supports_long_cache_retention
        && !c.supports_explicit_prompt_cache_mode
    {
        params.insert("prompt_cache_retention", Value::from("24h"));
    }
    if !omit && c.supports_explicit_prompt_cache_mode {
        if retention == CacheRetention::None {
            params.insert("prompt_cache_options", obj([("mode", Value::from("explicit"))]));
        } else if retention == CacheRetention::Long && c.supports_long_cache_retention {
            params.insert("prompt_cache_options", obj([("ttl", Value::from("30m"))]));
        }
    }
    params.insert("store", Value::Bool(false));
    if max_tokens != 0.0 && !max_tokens.is_nan() && c.supports_max_output_tokens && !omit {
        params.insert("max_output_tokens", Value::Number(max_tokens.max(MIN_OUTPUT_TOKENS)));
    }
    if let Some(t) = options.temperature.filter(|_| !omit) {
        params.insert("temperature", Value::Number(t));
    }
    if !transcript_tools.request_tools.is_empty() {
        params.insert(
            "tools",
            Value::Array(convert_tools(&transcript_tools.request_tools, c.supports_strict_mode, false)),
        );
    }
    if let Some(choice) = &options.tool_choice {
        params.insert("tool_choice", Value::from(choice.as_str()));
    }
    if model.reasoning {
        if let Some(level) = effort.as_deref() {
            let requested = mapped_effort(model, level);
            let value = if configuration_effort.is_some() {
                Value::from(CONFIGURATION_UPDATE_REQUEST_EFFORT)
            } else {
                requested
            };
            params.insert("reasoning", obj([("effort", value), ("summary", Value::from("auto"))]));
            params.insert("include", Value::Array(vec![Value::from("reasoning.encrypted_content")]));
        } else if model.provider != "github-copilot" && !model.thinking_map("off").is_some_and(Value::is_null) {
            params.insert(
                "reasoning",
                obj([("effort", model.thinking_map("off").cloned().unwrap_or_else(|| Value::from("none")))]),
            );
        }
        if model.provider == "xai" {
            params.insert("include", Value::Array(vec![Value::from("reasoning.encrypted_content")]));
        }
    }
    if let Some(sampling) = resolve_sampling_params(model, effort.as_deref().unwrap_or("off"), sampling.as_ref()) {
        for (k, v) in sampling {
            params.insert(k, v);
        }
    }
    params
}

/// `streamSimple` up to the request.
pub fn build_request(model: &Model, context: &Context, options: &SimpleStreamOptions) -> Result<HttpRequest, String> {
    let api_key = match options.api_key.as_deref().filter(|k| !k.is_empty()) {
        Some(key) => key.to_owned(),
        None if has_option_header(&options.headers, "authorization")
            || has_option_header(&options.headers, "cf-aig-authorization") =>
        {
            "unused".to_owned()
        }
        None => return Err(format!("No API key for provider: {}", model.provider)),
    };
    let c = compat(model);
    let messages = normalize_context(context);
    let retention = resolve_cache_retention(options);
    let params = build_body(model, context, options, &c);
    let mut headers = Headers::default();
    headers.set("accept", Some("application/json"));
    headers.set("content-type", Some("application/json"));
    headers.set("authorization", Some(&format!("Bearer {api_key}")));
    headers.set("user-agent", Some(&options.user_agent.clone().unwrap_or_else(default_user_agent)));
    headers.merge_object(model.headers.as_ref());
    super::set_copilot_headers(&mut headers, model, &messages);
    let session = if retention == CacheRetention::None { None } else { options.session_id.as_deref() };
    if let Some(session) = session {
        if c.session_affinity_format == "openrouter" {
            headers.set("x-session-id", Some(session));
        } else {
            if c.session_affinity_format == "openai" {
                headers.set("session-id", Some(session));
            }
            headers.set("x-client-request-id", Some(session));
        }
    }
    headers.merge_options(&options.headers);
    Ok(HttpRequest {
        url: format!("{}/responses", model.base_url.trim_end_matches('/')),
        headers: headers.into_vec(),
        body: body_text(&params),
    })
}

/// The `providerThinkingLevel` pi stamps on the output when effort rides `configuration_update`.
pub fn provider_thinking_level(model: &Model, options: &SimpleStreamOptions) -> Option<String> {
    let c = compat(model);
    if !c.supports_mid_convo_effort || is_chatgpt_sign_in(model, options.api_key.as_deref()) {
        return None;
    }
    reasoning_effort(model, options).and_then(|e| mapped_effort(model, &e).as_str().map(str::to_owned))
}

#[derive(Debug)]
enum SlotKind {
    Thinking,
    Text,
    Tool(Box<ToolCallArgumentsStream>),
}

#[derive(Debug)]
struct Slot {
    kind: SlotKind,
    content_index: usize,
}

/// The stream parser (`processResponsesStream`).
#[derive(Debug)]
pub struct Parser {
    model: Model,
    output: AssistantMessage,
    error_prefix: String,
    slots: HashMap<i64, Slot>,
    unfinished: Vec<usize>,
    reasoning_by_id: HashMap<String, usize>,
    saw_terminal: bool,
}

fn map_stop_reason(status: Option<&str>, incomplete: Option<&str>) -> Result<(StopReason, Option<String>), String> {
    Ok(match status {
        None | Some("") | Some("completed") | Some("in_progress") | Some("queued") => (StopReason::Stop, None),
        Some("incomplete") => match incomplete {
            Some("max_output_tokens") => (StopReason::Length, None),
            Some(reason) => (StopReason::Error, Some(format!("Response incomplete: {reason}"))),
            None => (StopReason::Error, Some("Response incomplete without a provider reason".to_owned())),
        },
        Some("failed" | "cancelled") => (StopReason::Error, None),
        Some(other) => return Err(format!("Unhandled stop reason: {other}")),
    })
}

impl Parser {
    /// A parser for `model`.
    pub fn new(model: &Model, options: &SimpleStreamOptions, timestamp: f64) -> Self {
        let mut output = AssistantMessage::pending(model, timestamp);
        output.provider_thinking_level = provider_thinking_level(model, options);
        let error_prefix = if model.provider == "openai" { "OpenAI".to_owned() } else { model.provider.clone() };
        Self {
            model: model.clone(),
            output,
            error_prefix: format!("{error_prefix} API error"),
            slots: HashMap::new(),
            unfinished: Vec::new(),
            reasoning_by_id: HashMap::new(),
            saw_terminal: false,
        }
    }

    /// The same stream from Azure (`api/azure-openai-responses.js`).
    pub(crate) fn azure(model: &Model, timestamp: f64) -> Self {
        let error_prefix = "Azure OpenAI API error".to_owned();
        let output = AssistantMessage::pending(model, timestamp);
        Self { output, error_prefix, ..Self::new(model, &SimpleStreamOptions::default(), timestamp) }
    }

    fn create_slot(&mut self, output_index: i64, item: &Value, events: &mut Vec<AssistantMessageEvent>) -> bool {
        let s = |k: &str| item.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
        let kind = item.get("type").and_then(Value::as_str).unwrap_or("");
        match kind {
            "reasoning" => {
                self.output.content.push(Content::Thinking(ThinkingContent {
                    thinking: String::new(),
                    thinking_signature: None,
                    redacted: None,
                }));
                let i = self.output.content.len() - 1;
                self.slots.insert(output_index, Slot { kind: SlotKind::Thinking, content_index: i });
                events.push(AssistantMessageEvent::ThinkingStart { content_index: i });
            }
            "message" => {
                if item.get("phase").and_then(Value::as_str) == Some("final_answer") {
                    self.output.stop_reason = StopReason::Stop;
                }
                self.output.content.push(Content::text(""));
                let i = self.output.content.len() - 1;
                self.slots.insert(output_index, Slot { kind: SlotKind::Text, content_index: i });
                events.push(AssistantMessageEvent::TextStart { content_index: i });
            }
            "function_call" => {
                let mut args = ToolCallArgumentsStream::default();
                let initial = s("arguments");
                let arguments = if initial.is_empty() { Object::new() } else { args.append(&initial) };
                let id_part = item
                    .get("id")
                    .map(|v| v.as_str().map_or_else(|| "undefined".to_owned(), str::to_owned))
                    .unwrap_or_else(|| "undefined".to_owned());
                self.output.content.push(Content::ToolCall(ToolCall {
                    id: format!("{}|{}", s("call_id"), id_part),
                    name: s("name"),
                    arguments,
                    thought_signature: None,
                    namespace: item.get("namespace").and_then(Value::as_str).map(str::to_owned),
                    arguments_error: None,
                }));
                let i = self.output.content.len() - 1;
                self.unfinished.push(i);
                self.slots.insert(output_index, Slot { kind: SlotKind::Tool(Box::new(args)), content_index: i });
                events.push(AssistantMessageEvent::ToolcallStart {
                    content_index: i,
                    partial: crate::event::tool_call_block(&self.output.content, i),
                });
            }
            _ => return false,
        }
        true
    }

    fn finalize(&mut self, response: &Value) -> Result<(), String> {
        self.saw_terminal = true;
        for item in response.get("output").and_then(Value::as_array).into_iter().flatten() {
            if item.get("type").and_then(Value::as_str) != Some("reasoning") {
                continue;
            }
            let Some(encrypted) = item.get("encrypted_content").filter(|v| v.as_str().is_some_and(|s| !s.is_empty()))
            else {
                continue;
            };
            let Some(id) = item.get("id").and_then(Value::as_str) else { continue };
            let Some(&index) = self.reasoning_by_id.get(id) else { continue };
            if let Some(Content::Thinking(block)) = self.output.content.get_mut(index)
                && let Some(Ok(Value::Object(mut stored))) = block.thinking_signature.as_deref().map(aiden_json::parse)
                && stored.get("encrypted_content").is_none_or(|v| v.is_null() || v.as_str() == Some(""))
            {
                stored.insert("encrypted_content", encrypted.clone());
                block.thinking_signature = Some(aiden_json::to_string(&Value::Object(stored)));
            }
        }
        if let Some(id) = response.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            self.output.response_id = Some(id.to_owned());
        }
        if let Some(usage) = response.get("usage").filter(|u| u.is_object()) {
            let n = |v: Option<&Value>| v.and_then(Value::as_f64).filter(|x| !x.is_nan()).unwrap_or(0.0);
            let details = usage.get("input_tokens_details");
            let cached = n(details.and_then(|d| d.get("cached_tokens")));
            let write = n(details.and_then(|d| d.get("cache_write_tokens")));
            self.output.usage = Usage {
                input: 0.0_f64.max(n(usage.get("input_tokens")) - cached - write),
                output: n(usage.get("output_tokens")),
                cache_read: cached,
                cache_write: write,
                cache_write_1h: None,
                reasoning: Some(n(usage.get("output_tokens_details").and_then(|d| d.get("reasoning_tokens")))),
                image_output: None,
                total_tokens: n(usage.get("total_tokens")),
                cost: Default::default(),
            };
        }
        calculate_cost(&self.model, &mut self.output.usage);
        let status = response.get("status").and_then(Value::as_str);
        let incomplete = response.get("incomplete_details").and_then(|d| d.get("reason")).and_then(Value::as_str);
        self.output.raw_stop_reason = match (status, incomplete) {
            (Some(s), Some(r)) => Some(format!("{s}.{r}")),
            (None, Some(r)) => Some(format!("undefined.{r}")),
            (s, None) => s.map(str::to_owned),
        };
        let (stop, message) = map_stop_reason(status, incomplete)?;
        self.output.stop_reason = stop;
        self.output.error_message = message;
        if stop == StopReason::Stop && self.output.content.iter().any(|b| matches!(b, Content::ToolCall(_))) {
            self.output.stop_reason = StopReason::ToolUse;
        }
        Ok(())
    }

    pub(super) fn event(&mut self, event: &Value, events: &mut Vec<AssistantMessageEvent>) -> Result<(), String> {
        let output_index = event.get("output_index").and_then(Value::as_f64).map_or(-1, |n| n as i64);
        let delta = event.get("delta").and_then(Value::as_str).unwrap_or("").to_owned();
        let kind = event.get("type").and_then(Value::as_str).unwrap_or("");
        let slot_index = |slots: &HashMap<i64, Slot>, want: fn(&SlotKind) -> bool| {
            slots.get(&output_index).filter(|s| want(&s.kind)).map(|s| s.content_index)
        };
        let is_thinking = |k: &SlotKind| matches!(k, SlotKind::Thinking);
        let is_text = |k: &SlotKind| matches!(k, SlotKind::Text);
        match kind {
            "response.created" => {
                if let Some(id) = event.get("response").and_then(|r| r.get("id")).and_then(Value::as_str) {
                    self.output.response_id = Some(id.to_owned());
                }
            }
            "response.output_item.added" => {
                if let Some(item) = event.get("item") {
                    self.create_slot(output_index, item, events);
                }
            }
            "response.reasoning_summary_text.delta"
            | "response.reasoning_text.delta"
            | "response.reasoning_summary_part.done" => {
                let Some(i) = slot_index(&self.slots, is_thinking) else { return Ok(()) };
                let piece = if kind == "response.reasoning_summary_part.done" { "\n\n".to_owned() } else { delta };
                if let Content::Thinking(b) = &mut self.output.content[i] {
                    b.thinking.push_str(&piece);
                }
                events.push(AssistantMessageEvent::ThinkingDelta { content_index: i, delta: piece });
            }
            "response.output_text.delta" | "response.refusal.delta" => {
                let Some(i) = slot_index(&self.slots, is_text) else { return Ok(()) };
                if let Content::Text(b) = &mut self.output.content[i] {
                    b.text.push_str(&delta);
                }
                events.push(AssistantMessageEvent::TextDelta { content_index: i, delta });
            }
            "response.function_call_arguments.delta" => {
                let Some(slot) = self.slots.get_mut(&output_index) else { return Ok(()) };
                let SlotKind::Tool(args) = &mut slot.kind else { return Ok(()) };
                let partial = args.append(&delta);
                let i = slot.content_index;
                if let Content::ToolCall(b) = &mut self.output.content[i] {
                    b.arguments = partial;
                }
                events.push(AssistantMessageEvent::ToolcallDelta {
                    content_index: i,
                    delta,
                    partial: crate::event::tool_call_block(&self.output.content, i),
                });
            }
            "response.function_call_arguments.done" => {
                let Some(slot) = self.slots.get_mut(&output_index) else { return Ok(()) };
                let SlotKind::Tool(args) = &mut slot.kind else { return Ok(()) };
                let full = event.get("arguments").and_then(Value::as_str).unwrap_or("");
                let (piece, partial) = args.replace(full);
                let i = slot.content_index;
                if let Content::ToolCall(b) = &mut self.output.content[i] {
                    b.arguments = partial;
                }
                if let Some(piece) = piece.filter(|p| !p.is_empty()) {
                    events.push(AssistantMessageEvent::ToolcallDelta {
                        content_index: i,
                        delta: piece,
                        partial: crate::event::tool_call_block(&self.output.content, i),
                    });
                }
            }
            "response.output_item.done" => {
                let item = event.get("item").cloned().unwrap_or(Value::Null);
                if item.get("type").and_then(Value::as_str) == Some("message")
                    && item.get("phase").and_then(Value::as_str) == Some("final_answer")
                {
                    self.output.stop_reason = StopReason::Stop;
                }
                if !self.slots.contains_key(&output_index) && !self.create_slot(output_index, &item, events) {
                    return Ok(());
                }
                let Some(slot) = self.slots.get_mut(&output_index) else { return Ok(()) };
                let i = slot.content_index;
                match (item.get("type").and_then(Value::as_str).unwrap_or(""), &mut slot.kind) {
                    ("reasoning", SlotKind::Thinking) => {
                        let join = |key: &str| {
                            item.get(key)
                                .and_then(Value::as_array)
                                .map(|parts| {
                                    parts
                                        .iter()
                                        .map(|p| p.get("text").and_then(Value::as_str).unwrap_or("undefined"))
                                        .collect::<Vec<_>>()
                                        .join("\n\n")
                                })
                                .unwrap_or_default()
                        };
                        let (summary, content) = (join("summary"), join("content"));
                        if let Content::Thinking(b) = &mut self.output.content[i] {
                            if !summary.is_empty() {
                                b.thinking = summary;
                            } else if !content.is_empty() {
                                b.thinking = content;
                            }
                            b.thinking_signature = Some(aiden_json::to_string(&item));
                            if let Some(id) = item.get("id").and_then(Value::as_str) {
                                self.reasoning_by_id.insert(id.to_owned(), i);
                            }
                            events.push(AssistantMessageEvent::ThinkingEnd {
                                content_index: i,
                                content: b.thinking.clone(),
                            });
                        }
                        self.slots.remove(&output_index);
                    }
                    ("message", SlotKind::Text) => {
                        let text: String = item
                            .get("content")
                            .and_then(Value::as_array)
                            .map(|parts| {
                                parts
                                    .iter()
                                    .map(|p| {
                                        let key = if p.get("type").and_then(Value::as_str) == Some("output_text") {
                                            "text"
                                        } else {
                                            "refusal"
                                        };
                                        p.get(key).and_then(Value::as_str).unwrap_or("").to_owned()
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        let mut signature = Object::new();
                        signature.insert("v", Value::from(1));
                        signature.insert("id", item.get("id").cloned().unwrap_or(Value::Null));
                        if let Some(phase) = item.get("phase").filter(|p| !p.is_null()) {
                            signature.insert("phase", phase.clone());
                        }
                        if let Content::Text(b) = &mut self.output.content[i] {
                            *b = TextContent {
                                text,
                                text_signature: Some(aiden_json::to_string(&Value::Object(signature))),
                            };
                            events.push(AssistantMessageEvent::TextEnd { content_index: i, content: b.text.clone() });
                        }
                        self.slots.remove(&output_index);
                    }
                    ("function_call", SlotKind::Tool(args)) => {
                        if let Some(full) = item.get("arguments").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                            args.replace(full);
                        }
                        let (arguments, error) = args.finish();
                        if let Content::ToolCall(b) = &mut self.output.content[i] {
                            b.arguments = arguments;
                            if error.is_some() {
                                b.arguments_error = error;
                            }
                            if let Some(ns) = item.get("namespace").and_then(Value::as_str) {
                                b.namespace = Some(ns.to_owned());
                            }
                            events.push(AssistantMessageEvent::ToolcallEnd { content_index: i, tool_call: b.clone() });
                        }
                        self.unfinished.retain(|u| *u != i);
                        self.slots.remove(&output_index);
                    }
                    _ => {}
                }
            }
            "response.completed" | "response.incomplete" => {
                let response = event.get("response").cloned().unwrap_or(Value::Null);
                self.finalize(&response)?;
            }
            "error" => {
                let code = event.get("code").map_or_else(|| "undefined".to_owned(), value_text);
                let message = event.get("message").map_or_else(|| "undefined".to_owned(), value_text);
                return Err(format!("Error Code {code}: {message}"));
            }
            "response.failed" => {
                self.saw_terminal = true;
                let response = event.get("response");
                self.output.raw_stop_reason =
                    response.and_then(|r| r.get("status")).and_then(Value::as_str).map(str::to_owned);
                let error = response.and_then(|r| r.get("error")).filter(|e| !e.is_null());
                let reason = response
                    .and_then(|r| r.get("incomplete_details"))
                    .and_then(|d| d.get("reason"))
                    .and_then(Value::as_str);
                let message = match (error, reason) {
                    (Some(e), _) => format!(
                        "{}: {}",
                        e.get("code").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or("unknown"),
                        e.get("message").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or("no message")
                    ),
                    (None, Some(r)) if !r.is_empty() => format!("incomplete: {r}"),
                    _ => "Unknown error (no error details in response)".to_owned(),
                };
                return Err(message);
            }
            _ => {}
        }
        Ok(())
    }
}

fn value_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.to_string(),
        Value::Null => "null".to_owned(),
        other => aiden_json::to_string(other),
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
        false
    }

    fn frame(&mut self, frame: &SseFrame, events: &mut Vec<AssistantMessageEvent>) -> Result<(), String> {
        if frame.data.starts_with("[DONE]") {
            return Ok(());
        }
        let event = aiden_json::parse(&frame.data)
            .map_err(|e| format!("Could not parse message into JSON: {}\nFrom chunk: {}", e, frame.data))?;
        if let Some(error) = event.get("error").filter(|e| e.is_object())
            && event.get("type").and_then(Value::as_str) != Some("response.failed")
            && event.get("type").and_then(Value::as_str) != Some("error")
        {
            return Err(error
                .get("message")
                .and_then(Value::as_str)
                .map_or_else(|| aiden_json::to_string(error), str::to_owned));
        }
        self.event(&event, events)
    }

    fn end(&mut self, events: &mut Vec<AssistantMessageEvent>) -> Result<(), String> {
        if !self.saw_terminal {
            return Err("OpenAI Responses stream ended before a terminal response event".to_owned());
        }
        if self.output.stop_reason == StopReason::ToolUse
            && let Some(&i) = self.unfinished.first()
            && let Some(Content::ToolCall(c)) = self.output.content.get(i)
        {
            return Err(format!(
                "OpenAI Responses stream completed with an unfinished tool call: {} ({})",
                c.name, c.id
            ));
        }
        if self.output.stop_reason == StopReason::Pending {
            return Err("OpenAI Responses stream ended without a stop reason".to_owned());
        }
        if matches!(self.output.stop_reason, StopReason::Aborted | StopReason::Error) {
            return Err(self.output.error_message.clone().unwrap_or_else(|| "An unknown error occurred".to_owned()));
        }
        events.push(AssistantMessageEvent::Done { reason: self.output.stop_reason, message: self.output.clone() });
        Ok(())
    }

    fn failure_message(&mut self, failure: &RequestFailure) -> String {
        match failure {
            RequestFailure::Http { status, body } => format_openai_http_error(*status, body, Some(&self.error_prefix)),
            RequestFailure::Connection(detail) => connection_error(detail),
            RequestFailure::Body(detail) | RequestFailure::Local(detail) => detail.clone(),
        }
    }

    fn before_error(&mut self, _aborted: bool) {}
}
