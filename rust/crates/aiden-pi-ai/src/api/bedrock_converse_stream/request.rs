//! The body of a Converse request. The members are in the order in which the AWS SDK writes them.

use aiden_json::{Object, Value};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};

use super::super::google_generative_ai::{make_strict_json_schema, resolve_json_schema_strict_sampling};
use super::super::resolve_cache_retention;
use super::configured_region;
use crate::options::{adjust_max_tokens_for_thinking, clamp_max_tokens_to_context, clamp_reasoning};
use crate::provider_env::ProviderEnv;
use crate::transcript::{
    collapse_system_messages, current_tools, initial_system_message, normalize_context, system_message_text,
};
use crate::transform::{split_error_tool_result_images, transform_messages};
use crate::types::{
    AssistantMessage, CacheRetention, Content, Context, ImageContent, Message, MessageContent, Model,
    SimpleStreamOptions, ThinkingBudgets, ThinkingContent, Tool, ToolResultMessage,
};

const EMPTY_TEXT_PLACEHOLDER: &str = "<empty>";
const THINKING_BINDING_CONTROLS_BETA: &str = "thinking-binding-controls-2026-08-01";
/// Tokens always left for the answer when the thinking shares the limit with it.
const MIN_ANSWER_TOKENS: f64 = 1024.0;

fn obj<const N: usize>(pairs: [(&'static str, Value); N]) -> Value {
    Value::Object(pairs.into_iter().collect())
}

/// `getModelMatchCandidates`: the id and the name, as they are and with dashes. The id of an
/// application's own inference profile doesn't name the model.
fn candidates(model: &Model) -> Vec<String> {
    [&model.id, &model.name]
        .into_iter()
        .filter(|value| !value.is_empty())
        .flat_map(|value| {
            let lower = value.to_lowercase();
            let mut dashed = String::with_capacity(lower.len());
            let mut replaced = false;
            for char in lower.chars() {
                let separator = char.is_whitespace() || matches!(char, '_' | '.' | ':');
                if !separator {
                    dashed.push(char);
                } else if !replaced {
                    dashed.push('-');
                }
                replaced = separator;
            }
            [lower, dashed]
        })
        .collect()
}

/// What Pi reads out of a model's id and name.
struct Family {
    names: Vec<String>,
    claude: bool,
}

/// Claude models that decide how long they think, and take an effort.
const ADAPTIVE: [&str; 8] =
    ["opus-4-6", "opus-4-7", "opus-4-8", "opus-5", "sonnet-4-6", "sonnet-5", "haiku-5", "fable-5"];
/// Claude models with an `xhigh` effort. They take `thinking.block_binding` too.
const NATIVE_XHIGH: [&str; 6] = ["opus-4-7", "opus-4-8", "opus-5", "sonnet-5", "haiku-5", "fable-5"];
const CACHED: [&str; 7] = ["fable-5", "opus-5", "sonnet-5", "haiku-5", "-4-", "claude-3-7-sonnet", "claude-3-5-haiku"];

impl Family {
    fn of(model: &Model) -> Self {
        let (id, name) = (model.id.to_lowercase(), model.name.to_lowercase());
        let claude = id.contains("anthropic.claude") || id.contains("anthropic/claude") || name.contains("claude");
        Self { names: candidates(model), claude }
    }

    fn any(&self, parts: &[&str]) -> bool {
        self.names.iter().any(|name| parts.iter().any(|part| name.contains(part)))
    }

    /// `supportsPromptCaching`: an own profile without the model's name can be told to.
    fn caches(&self, env: &ProviderEnv) -> bool {
        if self.any(&["claude"]) { self.any(&CACHED) } else { env.get("AWS_BEDROCK_FORCE_CACHE") == Some("1") }
    }
}

fn text_block(text: &str) -> Option<Value> {
    (!text.trim().is_empty()).then(|| obj([("text", Value::from(text))]))
}

fn empty_block() -> Value {
    obj([("text", Value::from(EMPTY_TEXT_PLACEHOLDER))])
}

fn image_block(image: &ImageContent) -> Result<Value, String> {
    let format = match image.mime_type.as_str() {
        "image/jpeg" | "image/jpg" => "jpeg",
        "image/png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        other => return Err(format!("Unknown image type: {other}")),
    };
    let source = obj([("bytes", Value::from(image.data.as_str()))]);
    Ok(obj([("image", obj([("format", Value::from(format)), ("source", source)]))]))
}

/// `sanitizeBedrockDocument`: Bedrock refuses a member without a name.
fn document(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(document).collect()),
        Value::Object(object) => object_document(object),
        other => other.clone(),
    }
}

fn object_document(object: &Object) -> Value {
    let named = object.iter().filter(|(name, _)| !name.is_empty());
    Value::Object(named.map(|(name, value)| (name.clone(), document(value))).collect())
}

fn tool_call_id(id: &str) -> String {
    id.chars()
        .take(64)
        .map(|char| if char.is_ascii_alphanumeric() || "_-".contains(char) { char } else { '_' })
        .collect()
}

fn blocks_of(content: &[Content]) -> Result<Vec<Value>, String> {
    let mut out = Vec::new();
    for block in content {
        match block {
            Content::Text(text) => out.extend(text_block(&text.text)),
            Content::Image(image) => out.push(image_block(image)?),
            Content::Thinking(_) | Content::ToolCall(_) => {}
        }
    }
    if out.is_empty() {
        out.push(empty_block());
    }
    Ok(out)
}

/// The stored payload of hidden reasoning, unless it is not one.
fn redacted_content(signature: Option<&str>) -> Option<String> {
    let kept: String = signature?.chars().filter(|char| !char.is_ascii_whitespace()).collect();
    let bytes = STANDARD_NO_PAD.decode(kept.trim_end_matches('=')).ok().filter(|bytes| !bytes.is_empty())?;
    Some(STANDARD.encode(bytes))
}

fn thinking_block(thinking: &ThinkingContent, claude: bool) -> Option<Value> {
    if thinking.redacted == Some(true) {
        let content = redacted_content(thinking.thinking_signature.as_deref())?;
        return Some(obj([("reasoningContent", obj([("redactedContent", Value::from(content))]))]));
    }
    let text = text_block(&thinking.thinking)?;
    let reasoning = |text: Value| obj([("reasoningContent", obj([("reasoningText", text)]))]);
    if !claude {
        // Only Claude takes a signature.
        return Some(reasoning(text));
    }
    let Some(signature) = thinking.thinking_signature.as_deref().filter(|signature| !signature.trim().is_empty())
    else {
        // Bedrock refuses thinking of Claude's without one, as an interrupted answer leaves it.
        return Some(text);
    };
    let signed = [("text", Value::from(thinking.thinking.as_str())), ("signature", Value::from(signature))];
    Some(reasoning(obj(signed)))
}

fn assistant_blocks(assistant: &AssistantMessage, model: &Model, claude: bool) -> Vec<Value> {
    let replays = model.compat_bool("supportsReasoningReplay") != Some(false);
    let blocks = assistant.content.iter().filter_map(|block| match block {
        Content::Text(text) => text_block(&text.text),
        Content::ToolCall(call) => Some(obj([(
            "toolUse",
            obj([
                ("toolUseId", Value::from(call.id.as_str())),
                ("name", Value::from(call.name.as_str())),
                ("input", object_document(&call.arguments)),
            ]),
        )])),
        Content::Thinking(thinking) if replays => thinking_block(thinking, claude),
        Content::Thinking(_) | Content::Image(_) => None,
    });
    blocks.collect()
}

/// The results of one turn, which Bedrock wants in one message. Claude takes only text in a failed
/// result, so for Claude the images of those come after all results.
fn tool_results(results: &[&ToolResultMessage], claude: bool) -> Result<Vec<Value>, String> {
    let (mut out, mut error_images) = (Vec::new(), Vec::new());
    for result in results {
        let split = if claude { split_error_tool_result_images(result) } else { None };
        let content = split.as_ref().map_or(&result.content, |(content, _, _)| content);
        out.push(obj([(
            "toolResult",
            obj([
                ("toolUseId", Value::from(result.tool_call_id.as_str())),
                ("content", Value::Array(blocks_of(content)?)),
                ("status", Value::from(if result.is_error { "error" } else { "success" })),
            ]),
        )]));
        if let Some((_, caption, images)) = &split {
            error_images.push(obj([("text", Value::from(caption.as_str()))]));
            error_images.extend(blocks_of(images)?);
        }
    }
    out.extend(error_images);
    Ok(out)
}

fn cache_point(retention: CacheRetention) -> Value {
    let mut point = Object::new();
    point.insert("type", Value::from("default"));
    if retention == CacheRetention::Long {
        point.insert("ttl", Value::from("1h"));
    }
    obj([("cachePoint", Value::Object(point))])
}

/// `convertMessages`, without the system message at the start.
fn messages(
    transcript: &[Message],
    model: &Model,
    claude: bool,
    cache: Option<CacheRetention>,
) -> Result<Vec<Value>, String> {
    let rest = if initial_system_message(transcript).is_some() { &transcript[1..] } else { transcript };
    let normalize = |id: &str, _: &AssistantMessage| tool_call_id(id);
    let transformed = transform_messages(rest, model, Some(&normalize), 0.0);
    let mut out: Vec<(&'static str, Vec<Value>)> = Vec::new();
    let mut index = 0;
    while let Some(message) = transformed.get(index) {
        index += 1;
        match message {
            Message::User(user) => {
                let content = match &user.content {
                    MessageContent::Text(text) => vec![text_block(text).unwrap_or_else(empty_block)],
                    MessageContent::Blocks(blocks) => blocks_of(blocks)?,
                };
                out.push(("user", content));
            }
            Message::Assistant(assistant) => {
                let content = assistant_blocks(assistant, model, claude);
                if !content.is_empty() {
                    out.push(("assistant", content));
                }
            }
            Message::ToolResult(first) => {
                let mut results = vec![first];
                while let Some(Message::ToolResult(next)) = transformed.get(index) {
                    results.push(next);
                    index += 1;
                }
                out.push(("user", tool_results(&results, claude)?));
            }
            Message::System(_) => {}
        }
    }
    if let (Some(retention), Some(("user", content))) = (cache, out.last_mut()) {
        content.push(cache_point(retention));
    }
    let message = |(role, content)| obj([("role", Value::from(role)), ("content", Value::Array(content))]);
    Ok(out.into_iter().map(message).collect())
}

fn tool_config(tools: &[Tool], choice: Option<&str>, supports_strict_mode: bool) -> Result<Option<Value>, String> {
    if tools.is_empty() || choice == Some("none") {
        return Ok(None);
    }
    let tools = tools.iter().map(|tool| {
        let strict = resolve_json_schema_strict_sampling(tool, supports_strict_mode)? == Some(true);
        let schema = if strict { make_strict_json_schema(&tool.parameters)? } else { tool.parameters.clone() };
        let mut spec = Object::new();
        spec.insert("name", Value::from(tool.name.as_str()));
        spec.insert("inputSchema", obj([("json", schema)]));
        spec.insert("description", Value::from(tool.description.as_str()));
        if strict {
            spec.insert("strict", Value::Bool(true));
        }
        Ok(obj([("toolSpec", Value::Object(spec))]))
    });
    let mut config = Object::new();
    config.insert("tools", Value::Array(tools.collect::<Result<_, String>>()?));
    match choice {
        Some("auto") => drop(config.insert("toolChoice", obj([("auto", Value::Object(Object::new()))]))),
        Some("any") => drop(config.insert("toolChoice", obj([("any", Value::Object(Object::new()))]))),
        _ => {}
    }
    Ok(Some(Value::Object(config)))
}

/// `isGovCloudBedrockTarget`.
fn is_gov_cloud(model: &Model, env: &ProviderEnv) -> bool {
    let id = model.id.to_lowercase();
    configured_region(env).is_some_and(|region| region.to_lowercase().starts_with("us-gov-"))
        || id.starts_with("us-gov.")
        || id.starts_with("arn:aws-us-gov:")
}

/// `mapThinkingLevelToEffort`.
fn claude_effort<'m>(model: &'m Model, family: &Family, level: &str) -> &'m str {
    if level == "xhigh" && family.any(&NATIVE_XHIGH) {
        return "xhigh";
    }
    if let Some(mapped) = model.thinking_map(level).and_then(Value::as_str) {
        return mapped;
    }
    match level {
        "minimal" | "low" => "low",
        "medium" => "medium",
        _ => "high",
    }
}

/// `buildAdditionalModelRequestFields`: how each family is told to think.
fn thinking_fields(
    model: &Model,
    family: &Family,
    level: Option<&str>,
    budget: Option<f64>,
    env: &ProviderEnv,
) -> Option<Value> {
    if !model.reasoning {
        return None;
    }
    let effort = |effort: &str| obj([("reasoning_effort", Value::from(effort))]);
    if !family.claude && !family.any(&["gpt-"]) {
        // Only what the model's own list has: Bedrock passes it on without a look. Off is sent too,
        // as some of these models think as hard as they can without a value.
        return model.thinking_map(level.unwrap_or("off")).and_then(Value::as_str).map(effort);
    }
    let level = level?;
    if family.claude {
        // GovCloud refuses these two members.
        let gov_cloud = is_gov_cloud(model, env);
        let binding = !gov_cloud && family.any(&NATIVE_XHIGH);
        let mut thinking = Object::new();
        let mut fields = Object::new();
        let adaptive = family.any(&ADAPTIVE);
        thinking.insert("type", Value::from(if adaptive { "adaptive" } else { "enabled" }));
        if let Some(budget) = budget {
            thinking.insert("budget_tokens", Value::from(budget));
        }
        if !gov_cloud {
            thinking.insert("display", Value::from("summarized"));
        }
        if !adaptive {
            fields.insert("thinking", Value::Object(thinking));
            fields.insert("anthropic_beta", Value::Array(vec![Value::from("interleaved-thinking-2025-05-14")]));
            return Some(Value::Object(fields));
        }
        if binding {
            // Thinking of an earlier turn is bound to the prompt and tools it had. Without this,
            // Bedrock refuses it once either has changed.
            thinking.insert("block_binding", obj([("prefix_mismatch_behavior", Value::from("drop_block"))]));
        }
        fields.insert("thinking", Value::Object(thinking));
        fields.insert("output_config", obj([("effort", Value::from(claude_effort(model, family, level)))]));
        if binding {
            fields.insert("anthropic_beta", Value::Array(vec![Value::from(THINKING_BINDING_CONTROLS_BETA)]));
        }
        return Some(Value::Object(fields));
    }
    let known = if level == "minimal" { "low" } else { level };
    if family.any(&["gpt-oss"]) {
        return Some(effort(clamp_reasoning(known)));
    }
    let mapped = model.thinking_map(level).and_then(Value::as_str).unwrap_or(known);
    Some(obj([("reasoning", obj([("effort", Value::from(mapped))]))]))
}

/// The thinking budget of an older Claude and the limit of the whole answer around it.
fn with_budget(
    model: &Model,
    messages: &[Message],
    limit: f64,
    level: &str,
    own: Option<&ThinkingBudgets>,
) -> (f64, f64) {
    let (limit, budget) = adjust_max_tokens_for_thinking(Some(limit), model.max_tokens, level, own);
    let limit = clamp_max_tokens_to_context(model, messages, limit);
    (limit, budget.min((limit - MIN_ANSWER_TOKENS).max(0.0)))
}

/// `streamSimple` and `stream` up to the command.
pub(super) fn build_body(model: &Model, context: &Context, options: &SimpleStreamOptions) -> Result<Object, String> {
    let family = Family::of(model);
    let normalized = normalize_context(context);
    let transcript = collapse_system_messages(&normalized);
    let level = options.reasoning.as_deref();
    let limit = clamp_max_tokens_to_context(model, &normalized, options.max_tokens.unwrap_or(model.max_tokens));
    let (limit, budget) = match level {
        Some(level) if family.claude && !family.any(&ADAPTIVE) => {
            let (limit, budget) = with_budget(model, &normalized, limit, level, options.thinking_budgets.as_ref());
            (limit, Some(budget))
        }
        _ => (limit, None),
    };
    let retention = resolve_cache_retention(options);
    let cache = (retention != CacheRetention::None && family.caches(&options.env)).then_some(retention);

    let mut body = Object::new();
    body.insert("messages", Value::Array(messages(&transcript, model, family.claude, cache)?));
    let prompt = initial_system_message(&transcript).map(system_message_text).filter(|prompt| !prompt.is_empty());
    if let Some(prompt) = prompt {
        let mut system = vec![obj([("text", Value::from(prompt))])];
        system.extend(cache.map(cache_point));
        body.insert("system", Value::Array(system));
    }
    let mut inference = Object::new();
    inference.insert("maxTokens", Value::from(limit));
    if let Some(temperature) = options.temperature {
        inference.insert("temperature", Value::from(temperature));
    }
    body.insert("inferenceConfig", Value::Object(inference));
    let strict = model.compat_bool("supportsStrictMode").unwrap_or(false);
    if let Some(tools) = tool_config(&current_tools(&transcript), options.tool_choice.as_deref(), strict)? {
        body.insert("toolConfig", tools);
    }
    if let Some(fields) = thinking_fields(model, &family, level, budget, &options.env) {
        body.insert("additionalModelRequestFields", fields);
    }
    Ok(body)
}
