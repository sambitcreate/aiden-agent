//! `api/google-generative-ai.js` and `api/google-shared.js`: the Gemini API (`google-generative-ai`).
//!
//! The request is built the way Pi's adapter builds it through `@google/genai`
//! (`generateContentStream`), and the response is parsed the way the adapter reads the SDK's
//! streamed `GenerateContentResponse` chunks: `data:` SSE events, `candidates[0]`, per-part text
//! and thought signatures, `functionCall` parts and `usageMetadata`.
//!
//! Not ported (v0.2): Google Vertex (`google-vertex`), Cloud Code Assist, and the SDK's own
//! retry layer (retries are the usage-limit/retry row's job).

use aiden_json::{Object, Value};

use super::{Authorizer, Headers, HttpRequest, ProtocolStream, body_text, default_user_agent};
use crate::error::RequestFailure;
use crate::event::{AssistantMessageEvent, tool_call_block};
use crate::json_parse::parse_json_with_repair;
use crate::models::{calculate_cost, clamp_thinking_level};
use crate::sse::SseFrame;
use crate::transcript::{
    collapse_system_messages, current_tools, initial_system_message, normalize_context, system_message_text,
};
use crate::transform::transform_messages;
use crate::types::{
    AssistantMessage, Content, Context, ImageContent, Message, MessageContent, Model, SimpleStreamOptions, StopReason,
    ThinkingBudgets, Tool, ToolCall, Usage,
};

/// The Gemini thinking levels.
const THINKING_LEVELS: [&str; 5] = ["minimal", "low", "medium", "high", "xhigh"];

fn obj(pairs: impl IntoIterator<Item = (&'static str, Value)>) -> Value {
    Value::Object(pairs.into_iter().collect())
}

fn text_part(text: &str) -> Value {
    obj([("text", Value::from(text))])
}

fn inline_data_part(image: &ImageContent) -> Value {
    obj([(
        "inlineData",
        obj([("mimeType", Value::from(image.mime_type.as_str())), ("data", Value::from(image.data.as_str()))]),
    )])
}

/// `getGeminiMajorVersion(modelId)`: `/gemini(?:-live)?-(\d+)/`, unanchored because some hosts
/// prefix the id.
fn gemini_major_version(model_id: &str) -> Option<u32> {
    let lower = model_id.to_ascii_lowercase();
    lower.match_indices("gemini").find_map(|(index, needle)| {
        let rest = &lower[index + needle.len()..];
        let rest = rest.strip_prefix("-live").unwrap_or(rest).strip_prefix('-')?;
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        rest[..digits].parse().ok()
    })
}

/// `requiresToolCallId(modelId)`.
pub fn requires_tool_call_id(model_id: &str) -> bool {
    model_id.starts_with("claude-")
        || model_id.starts_with("gpt-oss-")
        || gemini_major_version(model_id).is_some_and(|major| major >= 3)
}

/// `supportsMultimodalFunctionResponse(modelId)`.
fn supports_multimodal_function_response(model_id: &str) -> bool {
    gemini_major_version(model_id).is_none_or(|major| major >= 3)
}

/// `supportsGoogleStrictToolSampling(model)`: `compat.supportsStrictMode` overrides the version in
/// the id.
pub fn supports_strict_tool_sampling(model: &Model) -> bool {
    model
        .compat_bool("supportsStrictMode")
        .unwrap_or_else(|| gemini_major_version(&model.id).is_some_and(|major| major >= 3))
}

/// `/gemini-3(?:\.\d+)?-(?:pro|flash)/.test(id)` over a lower-cased model id (unanchored).
fn is_gemini_3_model(id: &str) -> bool {
    id.match_indices("gemini-3").any(|(index, needle)| {
        let rest = &id[index + needle.len()..];
        let rest = match rest.strip_prefix('.') {
            Some(after_dot) => {
                let digits = after_dot.bytes().take_while(u8::is_ascii_digit).count();
                if digits == 0 {
                    return false;
                }
                &after_dot[digits..]
            }
            None => rest,
        };
        rest.starts_with("-pro") || rest.starts_with("-flash")
    })
}

/// `usesGoogleThinkingLevel(model)`.
pub fn uses_google_thinking_level(model: &Model) -> bool {
    let id = model.id.to_ascii_lowercase();
    is_gemini_3_model(&id)
        || gemini_major_version(&id).is_some_and(|major| major >= 4)
        || id == "gemini-flash-latest"
        || id == "gemini-flash-lite-latest"
        || id.contains("gemma-4")
        || id.contains("gemma4")
}

/// `resolveGoogleThinkingLevel(model, level)`.
pub fn resolve_google_thinking_level(model: &Model, level: &str) -> Result<&'static str, String> {
    let mapped = model.thinking_map(level).and_then(Value::as_str).map(str::to_ascii_lowercase);
    let resolved = mapped.as_deref().unwrap_or(level);
    THINKING_LEVELS.iter().find(|candidate| **candidate == resolved).copied().ok_or_else(|| {
        format!(
            "Unsupported Google thinking level mapping for {}/{}: {level} -> {}",
            model.provider,
            model.id,
            model.thinking_map(level).map_or_else(|| "undefined".to_owned(), aiden_json::to_string)
        )
    })
}

/// `toGoogleThinkingLevel(level)`.
fn to_google_thinking_level(level: &str) -> &'static str {
    match level {
        "minimal" => "MINIMAL",
        "low" => "LOW",
        "medium" => "MEDIUM",
        "xhigh" => "XHIGH",
        _ => "HIGH",
    }
}

/// `getDisabledGoogleThinkingConfig(model)`.
fn disabled_thinking_config(model: &Model) -> Value {
    if !uses_google_thinking_level(model) {
        return obj([("thinkingBudget", Value::from(0))]);
    }
    let fallback = clamp_thinking_level(model, "off");
    if fallback == "off" {
        return obj([("thinkingBudget", Value::from(0))]);
    }
    match resolve_google_thinking_level(model, fallback) {
        Ok(level) => obj([("thinkingLevel", Value::from(to_google_thinking_level(level)))]),
        Err(_) => obj([("thinkingBudget", Value::from(0))]),
    }
}

/// `getGoogleBudget(model, level, customBudgets)`. Budgets stop at high, so xhigh uses it.
fn google_budget(model: &Model, level: &str, custom: Option<&ThinkingBudgets>) -> f64 {
    let custom_value = custom.and_then(|budgets| match level {
        "minimal" => budgets.minimal,
        "low" => budgets.low,
        "medium" => budgets.medium,
        "high" | "xhigh" => budgets.high,
        _ => None,
    });
    if let Some(value) = custom_value {
        return value;
    }
    let id = &model.id;
    let pick = |minimal: f64, low: f64, medium: f64, high: f64| match level {
        "minimal" => minimal,
        "low" => low,
        "medium" => medium,
        _ => high,
    };
    if id.contains("2.5-pro") {
        pick(128.0, 2048.0, 8192.0, 32768.0)
    } else if id.contains("2.5-flash-lite") {
        pick(512.0, 2048.0, 8192.0, 24576.0)
    } else if id.contains("2.5-flash") {
        pick(128.0, 2048.0, 8192.0, 24576.0)
    } else {
        -1.0
    }
}

/// Standard or URL-safe base64: some Gemini-compatible hosts return the latter.
fn is_valid_thought_signature(signature: &str) -> bool {
    if !signature.len().is_multiple_of(4) {
        return false;
    }
    let body = signature.strip_suffix("==").or_else(|| signature.strip_suffix('=')).unwrap_or(signature);
    !body.is_empty() && body.bytes().all(|b| b.is_ascii_alphanumeric() || b"+/_-".contains(&b))
}

/// `resolveThoughtSignature(isSameProviderAndModel, signature)`.
fn resolve_thought_signature(same_provider_and_model: bool, signature: Option<&str>) -> Option<String> {
    signature
        .filter(|signature| is_valid_thought_signature(signature))
        .filter(|_| same_provider_and_model)
        .map(str::to_owned)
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

/// `convertMessages(model, context)`: `Content[]` with no mid-conversation system messages.
pub fn convert_messages(model: &Model, context: &Context) -> Vec<Value> {
    // Gemini has no mid-conversation system messages; the leading prompt is the system instruction.
    let mut collapsed = collapse_system_messages(&normalize_context(context));
    if matches!(collapsed.first(), Some(Message::System(_))) {
        collapsed.remove(0);
    }
    let requires_id = requires_tool_call_id(&model.id);
    let normalize = move |id: &str, _: &AssistantMessage| {
        if requires_id { normalize_tool_call_id(id) } else { id.to_owned() }
    };
    let transformed = transform_messages(&collapsed, model, Some(&normalize), 0.0);
    let mut contents: Vec<Value> = Vec::new();
    for msg in &transformed {
        match msg {
            Message::User(user) => match &user.content {
                MessageContent::Text(text) => {
                    contents.push(obj([("parts", Value::Array(vec![text_part(text)])), ("role", Value::from("user"))]));
                }
                MessageContent::Blocks(blocks) => {
                    let parts: Vec<Value> = blocks
                        .iter()
                        .filter_map(|block| match block {
                            Content::Text(text) => Some(text_part(&text.text)),
                            Content::Image(image) => Some(inline_data_part(image)),
                            _ => None,
                        })
                        .collect();
                    if !parts.is_empty() {
                        contents.push(obj([("parts", Value::Array(parts)), ("role", Value::from("user"))]));
                    }
                }
            },
            Message::Assistant(assistant) => {
                let same = assistant.provider == model.provider && assistant.model == model.id;
                let mut parts: Vec<Value> = Vec::new();
                for block in &assistant.content {
                    match block {
                        Content::Text(text) => {
                            let signature = resolve_thought_signature(same, text.text_signature.as_deref());
                            if text.text.trim().is_empty() && signature.is_none() {
                                continue;
                            }
                            let mut part = Object::new();
                            part.insert("text", Value::from(text.text.as_str()));
                            if let Some(signature) = signature {
                                part.insert("thoughtSignature", Value::from(signature));
                            }
                            parts.push(Value::Object(part));
                        }
                        Content::Thinking(thinking) => {
                            if same {
                                let signature = resolve_thought_signature(same, thinking.thinking_signature.as_deref());
                                if thinking.thinking.trim().is_empty() && signature.is_none() {
                                    continue;
                                }
                                let mut part = Object::new();
                                part.insert("text", Value::from(thinking.thinking.as_str()));
                                part.insert("thought", Value::Bool(true));
                                if let Some(signature) = signature {
                                    part.insert("thoughtSignature", Value::from(signature));
                                }
                                parts.push(Value::Object(part));
                            } else {
                                if thinking.thinking.trim().is_empty() {
                                    continue;
                                }
                                parts.push(text_part(&thinking.thinking));
                            }
                        }
                        Content::ToolCall(call) => {
                            let signature = resolve_thought_signature(same, call.thought_signature.as_deref());
                            let mut function_call = Object::new();
                            function_call.insert(
                                "args",
                                Value::Object(if call.arguments.is_empty() {
                                    Object::new()
                                } else {
                                    call.arguments.clone()
                                }),
                            );
                            if requires_tool_call_id(&model.id) {
                                function_call.insert("id", Value::from(call.id.as_str()));
                            }
                            function_call.insert("name", Value::from(call.name.as_str()));
                            let mut part = Object::new();
                            part.insert("functionCall", Value::Object(function_call));
                            if let Some(signature) = signature {
                                part.insert("thoughtSignature", Value::from(signature));
                            }
                            parts.push(Value::Object(part));
                        }
                        Content::Image(_) => {}
                    }
                }
                if !parts.is_empty() {
                    contents.push(obj([("parts", Value::Array(parts)), ("role", Value::from("model"))]));
                }
            }
            Message::ToolResult(result) => {
                let text_result = result
                    .content
                    .iter()
                    .filter_map(|block| match block {
                        Content::Text(text) => Some(text.text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                let images: Vec<&ImageContent> = if model.accepts_images() {
                    result
                        .content
                        .iter()
                        .filter_map(|block| match block {
                            Content::Image(image) => Some(image),
                            _ => None,
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                // `textResult.trim().length > 0`: a whitespace-only result counts as no text.
                let has_text = !text_result.trim().is_empty();
                let has_images = !images.is_empty();
                let multimodal = supports_multimodal_function_response(&model.id);
                let response_value = if has_text {
                    text_result
                } else if has_images {
                    "(see attached image)".to_owned()
                } else {
                    String::new()
                };
                let mut response = Object::new();
                response.insert(if result.is_error { "error" } else { "output" }, Value::from(response_value));
                let mut function_response = Object::new();
                function_response.insert("name", Value::from(result.tool_name.as_str()));
                function_response.insert("response", Value::Object(response));
                if has_images && multimodal {
                    function_response
                        .insert("parts", Value::Array(images.iter().map(|image| inline_data_part(image)).collect()));
                }
                if requires_tool_call_id(&model.id) {
                    function_response.insert("id", Value::from(result.tool_call_id.as_str()));
                }
                let part = obj([("functionResponse", Value::Object(function_response))]);
                let merged = match contents.last_mut() {
                    Some(Value::Object(last))
                        if last.get("role").and_then(Value::as_str) == Some("user")
                            && last.get("parts").and_then(Value::as_array).is_some_and(|parts| {
                                parts.iter().any(|part| part.get("functionResponse").is_some())
                            }) =>
                    {
                        if let Some(Value::Array(parts)) = last.get_mut("parts") {
                            parts.push(part.clone());
                        }
                        true
                    }
                    _ => false,
                };
                if !merged {
                    contents.push(obj([("parts", Value::Array(vec![part])), ("role", Value::from("user"))]));
                }
                if has_images && !multimodal {
                    let mut parts = vec![text_part("Tool result image:")];
                    parts.extend(images.iter().map(|image| inline_data_part(image)));
                    contents.push(obj([("parts", Value::Array(parts)), ("role", Value::from("user"))]));
                }
            }
            Message::System(_) => {}
        }
    }
    contents
}

const UNSUPPORTED_STRICT_SCHEMA_KEYS: [&str; 17] = [
    "$ref",
    "$defs",
    "definitions",
    "allOf",
    "oneOf",
    "patternProperties",
    "dependentSchemas",
    "dependencies",
    "unevaluatedProperties",
    "propertyNames",
    "contains",
    "prefixItems",
    "not",
    "if",
    "then",
    "else",
    "$comment",
];

fn is_structured_schema(schema: &Value) -> bool {
    let Some(object) = schema.as_object() else { return false };
    let types: Vec<&str> = match object.get("type") {
        Some(Value::String(t)) => vec![t.as_str()],
        Some(Value::Array(list)) => list.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    types.contains(&"object")
        || types.contains(&"array")
        || object.get("properties").is_some()
        || object.get("items").is_some()
}

fn schema_allows_null(schema: &Value) -> bool {
    let Some(object) = schema.as_object() else { return false };
    match object.get("type") {
        Some(Value::String(t)) if t == "null" => return true,
        Some(Value::Array(list)) if list.iter().any(|v| v.as_str() == Some("null")) => return true,
        _ => {}
    }
    if object.get("const").is_some_and(Value::is_null) {
        return true;
    }
    if object.get("enum").and_then(Value::as_array).is_some_and(|list| list.iter().any(Value::is_null)) {
        return true;
    }
    object.get("anyOf").and_then(Value::as_array).is_some_and(|list| list.iter().any(schema_allows_null))
}

/// `makeJsonSchemaNodeStrict(schema)`: validates and tightens one node in place.
fn make_json_schema_node_strict(schema: &mut Value) -> Result<(), String> {
    let Some(object) = schema.as_object_mut() else {
        return Err("boolean schemas are unsupported".to_owned());
    };
    for key in UNSUPPORTED_STRICT_SCHEMA_KEYS {
        if object.get(key).is_some() {
            return Err(format!("{key} schemas are unsupported"));
        }
    }
    if let Some(any_of) = object.get_mut("anyOf") {
        let variants = any_of.as_array_mut().ok_or_else(|| "anyOf must contain at least one schema".to_owned())?;
        if variants.is_empty() {
            return Err("anyOf must contain at least one schema".to_owned());
        }
        for variant in variants {
            if is_structured_schema(variant) {
                return Err("object and array unions are unsupported".to_owned());
            }
            make_json_schema_node_strict(variant)?;
        }
    }
    if let Some(items) = object.get_mut("items") {
        if items.as_array().is_some() {
            return Err("tuple schemas are unsupported".to_owned());
        }
        make_json_schema_node_strict(items)?;
    }
    let is_object_schema = object.get("type").and_then(Value::as_str) == Some("object");
    if object.get("properties").is_some() && !is_object_schema {
        return Err("properties require type object".to_owned());
    }
    if !is_object_schema {
        return Ok(());
    }
    if let Some(additional) = object.get("additionalProperties")
        && !matches!(additional, Value::Bool(false))
    {
        return Err("schema-valued or true additionalProperties is unsupported".to_owned());
    }
    if object.get("properties").is_some_and(|properties| properties.as_object().is_none()) {
        return Err("object properties must be a schema map".to_owned());
    }
    if let Some(required) = object.get("required") {
        let valid = required.as_array().is_some_and(|list| list.iter().all(|value| value.as_str().is_some()));
        if !valid {
            return Err("object required must be a string array".to_owned());
        }
    }
    let property_names: Vec<String> = object
        .get("properties")
        .and_then(Value::as_object)
        .map(|properties| properties.keys().cloned().collect())
        .unwrap_or_default();
    let required: Vec<String> = object
        .get("required")
        .and_then(Value::as_array)
        .map(|list| list.iter().filter_map(Value::as_str).map(str::to_owned).collect())
        .unwrap_or_default();
    if let Some(unknown) = required.iter().find(|key| !property_names.contains(key)) {
        return Err(format!("required contains an unknown property: {unknown}"));
    }
    if let Some(Value::Object(properties)) = object.get_mut("properties") {
        for (key, property) in properties.iter_mut() {
            make_json_schema_node_strict(property)?;
            if !required.contains(key) && !schema_allows_null(property) {
                let original = property.clone();
                *property = obj([("anyOf", Value::Array(vec![original, obj([("type", Value::from("null"))])]))]);
            }
        }
    }
    object.insert("required", Value::Array(property_names.into_iter().map(Value::from).collect()));
    object.insert("additionalProperties", Value::Bool(false));
    Ok(())
}

/// `makeStrictJsonSchema(schema)`.
pub fn make_strict_json_schema(schema: &Value) -> Result<Value, String> {
    if schema.as_object().is_none() {
        return Err("root schema must have type object".to_owned());
    }
    let mut cloned = schema.clone();
    make_json_schema_node_strict(&mut cloned)?;
    if cloned.get("type").and_then(Value::as_str) != Some("object") {
        return Err("root schema must have type object".to_owned());
    }
    Ok(cloned)
}

/// `resolveJsonSchemaStrictSampling(tool, supportsStrictMode)`.
pub fn resolve_json_schema_strict_sampling(tool: &Tool, supports_strict_mode: bool) -> Result<Option<bool>, String> {
    let config = match tool.constrained_sampling.as_ref() {
        Some(config) if config.get("type").and_then(Value::as_str) == Some("json_schema") => config,
        _ => return Ok(None),
    };
    if supports_strict_mode {
        match make_strict_json_schema(&tool.parameters) {
            Ok(_) => Ok(Some(true)),
            Err(error) => {
                if config.get("strict").and_then(Value::as_str) == Some("require") {
                    Err(format!("Tool \"{}\" requires JSON-schema constrained sampling, but {error}.", tool.name))
                } else {
                    Ok(None)
                }
            }
        }
    } else if config.get("strict").and_then(Value::as_str) == Some("require") {
        Err(format!(
            "Tool \"{}\" requires JSON-schema constrained sampling, but strict tools are unsupported.",
            tool.name
        ))
    } else {
        Ok(None)
    }
}

/// `convertTools(tools, useParameters, supportsStrictMode)` with `useParameters` false.
fn convert_tools(tools: &[Tool], supports_strict_mode: bool) -> Result<Value, String> {
    let declarations = tools
        .iter()
        .map(|tool| {
            let strict = resolve_json_schema_strict_sampling(tool, supports_strict_mode)?;
            let parameters =
                if strict == Some(true) { make_strict_json_schema(&tool.parameters)? } else { tool.parameters.clone() };
            Ok(obj([
                ("name", Value::from(tool.name.as_str())),
                ("description", Value::from(tool.description.as_str())),
                ("parametersJsonSchema", parameters),
            ]))
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(Value::Array(vec![obj([("functionDeclarations", Value::Array(declarations))])]))
}

/// `mapToolChoice(choice)`.
fn map_tool_choice(choice: &str) -> &'static str {
    match choice {
        "none" => "NONE",
        "any" => "ANY",
        _ => "AUTO",
    }
}

/// `resolveGoogleFunctionCallingMode(tools, toolChoice, supportsStrictMode)`.
pub fn resolve_function_calling_mode(
    tools: &[Tool],
    tool_choice: Option<&str>,
    supports_strict_mode: bool,
) -> Result<Option<&'static str>, String> {
    let mut strict = false;
    for tool in tools {
        if resolve_json_schema_strict_sampling(tool, supports_strict_mode)? == Some(true) {
            strict = true;
            break;
        }
    }
    if matches!(tool_choice, Some("none" | "any")) {
        return Ok(Some(map_tool_choice(tool_choice.unwrap_or_default())));
    }
    if strict {
        return Ok(Some("VALIDATED"));
    }
    Ok(tool_choice.map(map_tool_choice))
}

/// The resolved thinking configuration `streamSimple` hands `stream()`.
#[derive(Debug, Clone, PartialEq)]
enum Thinking {
    Disabled,
    Level(&'static str),
    Budget(f64),
}

fn stream_thinking(model: &Model, options: &SimpleStreamOptions) -> Result<Thinking, String> {
    let Some(reasoning) = options.reasoning.as_deref() else { return Ok(Thinking::Disabled) };
    let clamped = clamp_thinking_level(model, reasoning);
    if clamped == "off" {
        return Ok(Thinking::Disabled);
    }
    let level = resolve_google_thinking_level(model, clamped)?;
    if uses_google_thinking_level(model) {
        Ok(Thinking::Level(level))
    } else {
        Ok(Thinking::Budget(google_budget(model, level, options.thinking_budgets.as_ref())))
    }
}

/// The request body (`generateContentStream` params after the SDK maps `config` to the wire).
pub fn build_body(model: &Model, context: &Context, options: &SimpleStreamOptions) -> Result<Object, String> {
    let thinking = stream_thinking(model, options)?;
    let messages = normalize_context(context);
    let collapsed = collapse_system_messages(&messages);
    let contents = convert_messages(model, context);
    let tools = current_tools(&collapsed);
    let supports_strict = supports_strict_tool_sampling(model);
    let max_tokens =
        crate::options::clamp_max_tokens_to_context(model, &messages, options.max_tokens.unwrap_or(model.max_tokens));

    let mut generation = Object::new();
    if let Some(temperature) = options.temperature {
        generation.insert("temperature", Value::from(temperature));
    }
    generation.insert("maxOutputTokens", Value::from(max_tokens));
    if model.reasoning {
        match thinking {
            Thinking::Disabled => {
                generation.insert("thinkingConfig", disabled_thinking_config(model));
            }
            Thinking::Level(level) => {
                generation.insert(
                    "thinkingConfig",
                    obj([
                        ("includeThoughts", Value::Bool(true)),
                        ("thinkingLevel", Value::from(to_google_thinking_level(level))),
                    ]),
                );
            }
            Thinking::Budget(budget) => {
                generation.insert(
                    "thinkingConfig",
                    obj([("includeThoughts", Value::Bool(true)), ("thinkingBudget", Value::from(budget))]),
                );
            }
        }
    }

    let mode = if tools.is_empty() {
        None
    } else {
        resolve_function_calling_mode(&tools, options.tool_choice.as_deref(), supports_strict)?
    };
    let system_instruction = initial_system_message(&collapsed).map(system_message_text).unwrap_or_default();

    let mut body = Object::new();
    body.insert("contents", Value::Array(contents));
    if !system_instruction.is_empty() {
        body.insert(
            "systemInstruction",
            obj([("parts", Value::Array(vec![text_part(&system_instruction)])), ("role", Value::from("user"))]),
        );
    }
    if !tools.is_empty() {
        body.insert("tools", convert_tools(&tools, supports_strict)?);
    }
    if let Some(mode) = mode {
        body.insert("toolConfig", obj([("functionCallingConfig", obj([("mode", Value::from(mode))]))]));
    }
    if !generation.is_empty() {
        body.insert("generationConfig", Value::Object(generation));
    }
    Ok(body)
}

/// `streamSimple` up to the request: the URL the SDK calls and the body it sends.
pub fn build_request(model: &Model, context: &Context, options: &SimpleStreamOptions) -> Result<HttpRequest, String> {
    let api_key = options
        .api_key
        .as_deref()
        .filter(|key| !key.is_empty())
        .ok_or_else(|| format!("No API key for provider: {}", model.provider))?;
    let body = build_body(model, context, options)?;
    let base = if model.base_url.is_empty() {
        "https://generativelanguage.googleapis.com/v1beta".to_owned()
    } else {
        model.base_url.trim_end_matches('/').to_owned()
    };
    let mut headers = Headers::default();
    headers.set("content-type", Some("application/json"));
    headers.set("user-agent", Some(&options.user_agent.clone().unwrap_or_else(default_user_agent)));
    headers.merge_object(model.headers.as_ref());
    headers.merge_options(&options.headers);
    headers.set("x-goog-api-key", Some(api_key));
    Ok(HttpRequest {
        url: format!("{base}/models/{}:streamGenerateContent?alt=sse", model.id),
        headers: headers.into_vec(),
        body: body_text(&body),
    })
}

/// `mapStopReason(reason)`.
fn map_stop_reason(reason: &str) -> Result<StopReason, String> {
    Ok(match reason {
        "STOP" => StopReason::Stop,
        "MAX_TOKENS" => StopReason::Length,
        "BLOCKLIST"
        | "PROHIBITED_CONTENT"
        | "SPII"
        | "SAFETY"
        | "IMAGE_SAFETY"
        | "IMAGE_PROHIBITED_CONTENT"
        | "IMAGE_RECITATION"
        | "IMAGE_OTHER"
        | "RECITATION"
        | "FINISH_REASON_UNSPECIFIED"
        | "OTHER"
        | "LANGUAGE"
        | "MALFORMED_FUNCTION_CALL"
        | "UNEXPECTED_TOOL_CALL"
        | "TOO_MANY_TOOL_CALLS"
        | "NO_IMAGE"
        | "MISSING_THOUGHT_SIGNATURE"
        | "MALFORMED_RESPONSE"
        | "ESCALATION"
        | "PUP_LIMITED_DISABLED"
        | "MODEL_ARMOR" => StopReason::Error,
        other => return Err(format!("Unhandled stop reason: {other}")),
    })
}

/// `formatGooglePromptBlockError(label, feedback)`: why there are no response candidates.
fn prompt_block_error(label: &str, feedback: &Value) -> Option<String> {
    let text = |value: &Value, key: &str| {
        value.get(key).and_then(Value::as_str).filter(|text| !text.is_empty()).map(str::to_owned)
    };
    let mut details = vec![format!("{label} prompt blocked: {}", text(feedback, "blockReason")?)];
    details.extend(text(feedback, "blockReasonMessage"));
    let ratings: Vec<String> = feedback
        .get("safetyRatings")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|rating| {
            let category = text(rating, "category")?;
            Some(match text(rating, "probability") {
                Some(probability) => format!("{category} ({probability})"),
                None => category,
            })
        })
        .collect();
    if !ratings.is_empty() {
        let plural = if ratings.len() == 1 { "" } else { "s" };
        details.push(format!("Safety rating{plural}: {}", ratings.join(", ")));
    }
    Some(details.join(". "))
}

/// `retainThoughtSignature(existing, incoming)`.
fn retain_thought_signature(existing: Option<String>, incoming: Option<&str>) -> Option<String> {
    match incoming {
        Some(signature) if !signature.is_empty() => Some(signature.to_owned()),
        _ => existing,
    }
}

/// The stream parser over the SDK's `data:` SSE chunks.
pub struct Parser {
    /// Whose stream it is, in an error.
    label: &'static str,
    authorizer: Option<Authorizer>,
    model: Model,
    output: AssistantMessage,
    /// The text or thinking block still receiving deltas (`currentBlock`).
    current: Option<usize>,
    tool_call_counter: u64,
    received_chunks: u64,
    prompt_block_error: Option<String>,
}

impl Parser {
    /// A parser for `model`; `timestamp` stands in for `Date.now()`.
    pub fn new(model: &Model, timestamp: f64) -> Self {
        Self {
            label: "Google",
            authorizer: None,
            model: model.clone(),
            output: AssistantMessage::pending(model, timestamp),
            current: None,
            tool_call_counter: 0,
            received_chunks: 0,
            prompt_block_error: None,
        }
    }

    /// The same stream from Google Cloud, whose requests can need a token first.
    pub(super) fn vertex(model: &Model, timestamp: f64, authorizer: Option<Authorizer>) -> Self {
        Self { label: "Google Vertex", authorizer, ..Self::new(model, timestamp) }
    }

    fn block_index(&self) -> usize {
        self.output.content.len() - 1
    }

    fn close_current(&mut self, events: &mut Vec<AssistantMessageEvent>) {
        let Some(index) = self.current.take() else { return };
        match &self.output.content[index] {
            Content::Text(text) => {
                events.push(AssistantMessageEvent::TextEnd { content_index: index, content: text.text.clone() });
            }
            Content::Thinking(thinking) => {
                events.push(AssistantMessageEvent::ThinkingEnd {
                    content_index: index,
                    content: thinking.thinking.clone(),
                });
            }
            _ => {}
        }
    }

    fn part(&mut self, part: &Value, events: &mut Vec<AssistantMessageEvent>) {
        let Some(object) = part.as_object() else { return };
        if let Some(text) = object.get("text").and_then(Value::as_str) {
            let is_thinking = object.get("thought").and_then(Value::as_bool) == Some(true);
            let switch = match self.current {
                None => true,
                Some(index) => matches!(&self.output.content[index], Content::Thinking(_)) != is_thinking,
            };
            if switch {
                self.close_current(events);
                if is_thinking {
                    self.output.content.push(Content::Thinking(crate::types::ThinkingContent {
                        thinking: String::new(),
                        thinking_signature: None,
                        redacted: None,
                    }));
                    let index = self.block_index();
                    self.current = Some(index);
                    events.push(AssistantMessageEvent::ThinkingStart { content_index: index });
                } else {
                    self.output.content.push(Content::text(""));
                    let index = self.block_index();
                    self.current = Some(index);
                    events.push(AssistantMessageEvent::TextStart { content_index: index });
                }
            }
            let signature = object.get("thoughtSignature").and_then(Value::as_str);
            let index = self.current.unwrap_or(0);
            match &mut self.output.content[index] {
                Content::Thinking(thinking) => {
                    thinking.thinking.push_str(text);
                    thinking.thinking_signature =
                        retain_thought_signature(thinking.thinking_signature.take(), signature);
                    events.push(AssistantMessageEvent::ThinkingDelta { content_index: index, delta: text.to_owned() });
                }
                Content::Text(block) => {
                    block.text.push_str(text);
                    block.text_signature = retain_thought_signature(block.text_signature.take(), signature);
                    events.push(AssistantMessageEvent::TextDelta { content_index: index, delta: text.to_owned() });
                }
                _ => {}
            }
        }
        if let Some(function_call) = object.get("functionCall").filter(|value| value.as_object().is_some()) {
            self.close_current(events);
            let name = function_call.get("name").and_then(Value::as_str).unwrap_or("");
            let provided = function_call.get("id").and_then(Value::as_str).unwrap_or("");
            let duplicate = !provided.is_empty()
                && self
                    .output
                    .content
                    .iter()
                    .any(|block| matches!(block, Content::ToolCall(call) if call.id == provided));
            let id = if provided.is_empty() || duplicate {
                self.tool_call_counter += 1;
                let now = self.output.timestamp as i64;
                format!("{name}_{now}_{}", self.tool_call_counter)
            } else {
                provided.to_owned()
            };
            let arguments = function_call.get("args").and_then(Value::as_object).cloned().unwrap_or_default();
            let call = ToolCall {
                id,
                name: name.to_owned(),
                arguments: arguments.clone(),
                thought_signature: object.get("thoughtSignature").and_then(Value::as_str).map(str::to_owned),
                namespace: None,
                arguments_error: None,
            };
            self.output.content.push(Content::ToolCall(call.clone()));
            let index = self.block_index();
            events.push(AssistantMessageEvent::ToolcallStart {
                content_index: index,
                partial: tool_call_block(&self.output.content, index),
            });
            events.push(AssistantMessageEvent::ToolcallDelta {
                content_index: index,
                delta: aiden_json::to_string(&Value::Object(arguments)),
                partial: call.clone(),
            });
            events.push(AssistantMessageEvent::ToolcallEnd { content_index: index, tool_call: call });
        }
    }

    fn chunk(&mut self, chunk: &Value, events: &mut Vec<AssistantMessageEvent>) -> Result<(), String> {
        self.received_chunks += 1;
        if self.prompt_block_error.is_none() {
            self.prompt_block_error =
                chunk.get("promptFeedback").and_then(|feedback| prompt_block_error(self.label, feedback));
        }
        if self.output.response_id.is_none()
            && let Some(id) = chunk.get("responseId").and_then(Value::as_str).filter(|id| !id.is_empty())
        {
            self.output.response_id = Some(id.to_owned());
        }
        if let Some(candidate) = chunk.get("candidates").and_then(Value::as_array).and_then(|list| list.first()) {
            if let Some(parts) =
                candidate.get("content").and_then(|content| content.get("parts")).and_then(Value::as_array)
            {
                for part in parts {
                    self.part(part, events);
                }
            }
            if let Some(reason) = candidate.get("finishReason").and_then(Value::as_str).filter(|r| !r.is_empty()) {
                self.output.raw_stop_reason = Some(reason.to_owned());
                self.output.stop_reason = map_stop_reason(reason)?;
                if self.output.stop_reason == StopReason::Stop
                    && self.output.content.iter().any(|block| matches!(block, Content::ToolCall(_)))
                {
                    self.output.stop_reason = StopReason::ToolUse;
                }
            }
        }
        if let Some(usage) = chunk.get("usageMetadata").filter(|value| value.as_object().is_some()) {
            let field = |key: &str| usage.get(key).and_then(Value::as_f64).unwrap_or(0.0);
            let cached = field("cachedContentTokenCount");
            let thoughts = field("thoughtsTokenCount");
            self.output.usage = Usage {
                input: field("promptTokenCount") - cached,
                output: field("candidatesTokenCount") + thoughts,
                cache_read: cached,
                cache_write: 0.0,
                cache_write_1h: None,
                reasoning: Some(thoughts),
                image_output: None,
                total_tokens: field("totalTokenCount"),
                cost: Default::default(),
            };
            calculate_cost(&self.model, &mut self.output.usage);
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

    fn authorizer(&self) -> Option<Authorizer> {
        self.authorizer.clone()
    }

    fn flush_trailing_event(&self) -> bool {
        false
    }

    fn frame(&mut self, frame: &SseFrame, events: &mut Vec<AssistantMessageEvent>) -> Result<(), String> {
        let data = frame.data.trim();
        if data.is_empty() {
            return Ok(());
        }
        let chunk = parse_json_with_repair(data)
            .map_err(|error| format!("Could not parse Google stream chunk: {error}; data={data}"))?;
        if let Some(error) = chunk.get("error").filter(|value| !value.is_null()) {
            let status = error.get("status").and_then(Value::as_str).unwrap_or("");
            return Err(format!("got status: {status}. {}", aiden_json::to_string(&chunk)));
        }
        self.chunk(&chunk, events)
    }

    fn end(&mut self, events: &mut Vec<AssistantMessageEvent>) -> Result<(), String> {
        self.close_current(events);
        if self.output.stop_reason == StopReason::Pending {
            return Err(self.prompt_block_error.clone().unwrap_or_else(|| {
                let chunks = if self.received_chunks == 1 { "chunk" } else { "chunks" };
                format!(
                    "{} stream ended without a finish reason after receiving {} {chunks}",
                    self.label, self.received_chunks
                )
            }));
        }
        if matches!(self.output.stop_reason, StopReason::Aborted | StopReason::Error) {
            return Err(self.output.raw_stop_reason.as_deref().map_or_else(
                || "An unknown error occurred".to_owned(),
                |reason| format!("Provider stopped with: {reason}"),
            ));
        }
        events.push(AssistantMessageEvent::Done { reason: self.output.stop_reason, message: self.output.clone() });
        Ok(())
    }

    fn failure_message(&mut self, failure: &RequestFailure) -> String {
        match failure {
            RequestFailure::Http { status, body } => google_http_error(*status, body),
            RequestFailure::Connection(detail) => format!("fetch failed: {detail}"),
            RequestFailure::Body(detail) | RequestFailure::Local(detail) => detail.clone(),
        }
    }
}

/// `formatProviderError(normalizeProviderError(ApiError))`: the genai SDK's `ApiError.message` is
/// `JSON.stringify(errorBody)`, and `normalizeProviderError` keeps it because the message carries
/// the body.
pub fn google_http_error(status: u16, body: &str) -> String {
    match aiden_json::parse(body) {
        Ok(value) => aiden_json::to_string(&value),
        Err(_) => aiden_json::to_string(&obj([(
            "error",
            obj([
                ("message", Value::from(body)),
                ("code", Value::from(f64::from(status))),
                ("status", Value::from("")),
            ]),
        )])),
    }
}
