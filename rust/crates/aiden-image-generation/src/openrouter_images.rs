//! Port of Pi's `api/openrouter-images.js`, `api/openrouter-chat-images.js` and the parts they
//! share: image generation over OpenRouter's `POST /images` and chat completions endpoints. Never
//! fails; a failure is in the result. A paid request is never retried.

use std::time::Duration;

use aiden_json::{Object, Value};
use aiden_pi_ai::error::{MAX_PROVIDER_ERROR_BODY_CHARS, truncate_error_text};
use aiden_pi_ai::models::{apply_openrouter_reported_cost, calculate_cost_at};
use aiden_pi_ai::{StopReason, Usage};
use async_trait::async_trait;

use crate::abort::{AbortReason, AbortSignal, TimeoutSignal};
use crate::adapter_core::{AdapterDeps, json_request, parse_json_body, requested_aspect_ratio};
use crate::http::{BodyError, FetchError, send};
use crate::models::{AssistantImages, ImageContent, ImageModel, ImagesApi, ImagesContext, ImagesItem, ImagesOptions};

/// The API id of `POST /images`, for models that only return images.
pub const OPENROUTER_IMAGES_API: &str = "openrouter-images";
/// The API id of `POST /chat/completions`, for models that can also return text.
pub const OPENROUTER_CHAT_IMAGES_API: &str = "openrouter-chat-images";
/// Pi leaves the limit to the caller; a request without one still ends.
const DEFAULT_TIMEOUT_MS: u64 = 10 * 60_000;
/// Room for several inline images; their own limits are applied by the caller.
const MAX_RESPONSE_BYTES: usize = 64 * 1024 * 1024;
const UNEXPECTED_RESPONSE: &str = "Provider returned an unexpected response";

/// `openrouterImagesApi` and `openrouterChatImagesApi`; the model's `api` picks the endpoint.
#[derive(Clone)]
pub struct OpenRouterImagesApi {
    deps: AdapterDeps,
}

fn object(pairs: impl IntoIterator<Item = (&'static str, Value)>) -> Value {
    Value::Object(pairs.into_iter().collect())
}

fn image_url(image: &ImageContent) -> Value {
    let url = format!("data:{};base64,{}", image.mime_type, image.data);
    object([("type", "image_url".into()), ("image_url", object([("url", url.into())]))])
}

/// `buildParams`: the `/images` body.
fn images_params(model: &ImageModel, context: &ImagesContext, options: &ImagesOptions) -> Result<Value, String> {
    let mut prompts: Vec<&str> = Vec::new();
    let mut references = Vec::new();
    for item in &context.input {
        match item {
            ImagesItem::Text(text) => prompts.push(text),
            ImagesItem::Image(image) => references.push(image_url(image)),
        }
    }
    let prompt = prompts.join("\n\n");
    let prompt = prompt.trim();
    if prompt.is_empty() {
        return Err("Image generation request requires a text prompt".to_owned());
    }
    let mut body = Object::new();
    body.insert("model", model.id.as_str().into());
    body.insert("prompt", prompt.into());
    body.insert("response_format", "b64_json".into());
    if let Some(ratio) = requested_aspect_ratio(options) {
        body.insert("aspect_ratio", ratio.as_str().into());
    }
    if !references.is_empty() {
        body.insert("input_references", Value::Array(references));
    }
    Ok(Value::Object(body))
}

/// `buildChatParams`: the `/chat/completions` body.
fn chat_params(model: &ImageModel, context: &ImagesContext, options: &ImagesOptions) -> Value {
    let content = context.input.iter().map(|item| match item {
        ImagesItem::Text(text) => object([("type", "text".into()), ("text", text.as_str().into())]),
        ImagesItem::Image(image) => image_url(image),
    });
    let message = object([("role", "user".into()), ("content", Value::Array(content.collect()))]);
    let modalities: &[&str] = if model.returns_text() { &["image", "text"] } else { &["image"] };
    let mut body = Object::new();
    body.insert("model", model.id.as_str().into());
    body.insert("messages", Value::Array(vec![message]));
    body.insert("stream", false.into());
    body.insert("modalities", Value::Array(modalities.iter().map(|modality| Value::from(*modality)).collect()));
    if let Some(ratio) = requested_aspect_ratio(options) {
        body.insert("image_config", object([("aspect_ratio", ratio.as_str().into())]));
    }
    Value::Object(body)
}

/// `finiteNonNegative`, but `None` for anything else.
fn count(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64).filter(|n| n.is_finite() && *n >= 0.0)
}

/// `parseOpenRouterImageUsage`. `POST /images` may report `usage.cost` without `is_byok`.
fn parse_usage(raw: &Value, model: &ImageModel, direct_cost: bool) -> Usage {
    let prompt_details = raw.get("prompt_tokens_details");
    let detail = |name: &str| count(prompt_details.and_then(|details| details.get(name))).unwrap_or(0.0);
    let prompt = count(raw.get("prompt_tokens")).unwrap_or(0.0);
    let cache_write = detail("cache_write_tokens");
    let cached = detail("cached_tokens");
    let cache_read = if cache_write > 0.0 { (cached - cache_write).max(0.0) } else { cached };
    let input = (prompt - cache_read - cache_write).max(0.0);
    let output = count(raw.get("completion_tokens")).unwrap_or(0.0);
    let completion_detail = |name: &str| count(raw.get("completion_tokens_details").and_then(|d| d.get(name)));
    let mut usage = Usage {
        input,
        output,
        cache_read,
        cache_write,
        reasoning: Some(completion_detail("reasoning_tokens").unwrap_or(0.0)),
        // Absent, not 0, when OpenRouter omits the split: 0 would claim no image tokens.
        image_output: completion_detail("image_tokens"),
        total_tokens: (input + output + cache_read + cache_write).max(count(raw.get("total_tokens")).unwrap_or(0.0)),
        ..Usage::default()
    };
    calculate_cost_at(&model.cost, &mut usage);
    if raw.get("is_byok").and_then(Value::as_bool).is_some() {
        apply_openrouter_reported_cost(&mut usage, raw);
    } else if let Some(cost) = count(raw.get("cost")).filter(|_| direct_cost) {
        usage.cost.total = cost;
        usage.cost.total_from_provider = Some(true);
    }
    usage
}

/// `parseOpenRouterError`.
fn response_error(error: Option<&Value>) -> Option<String> {
    let error = error?;
    let text = |value: &str| Some(value.trim().to_owned()).filter(|text| !text.is_empty());
    error.get("message").and_then(Value::as_str).and_then(text).or_else(|| {
        let code = match error.get("code")? {
            Value::String(code) => text(code)?,
            code @ Value::Number(_) => aiden_json::to_string(code),
            _ => return None,
        };
        Some(format!("Provider error ({code})"))
    })
}

/// `parseDataUrl`: `^data:([^;]+);base64,(.+)$`.
fn inline_image(url: &str) -> Option<ImageContent> {
    let (mime_type, data) = url.strip_prefix("data:")?.split_once(";base64,")?;
    (!mime_type.is_empty() && !mime_type.contains(';') && !data.is_empty())
        .then(|| ImageContent { mime_type: mime_type.to_owned(), data: data.to_owned() })
}

/// `parseResponse`: the images of a `/images` response.
fn read_images(body: &Value) -> Result<Vec<ImagesItem>, String> {
    if let Some(error) = response_error(body.get("error")) {
        return Err(error);
    }
    let data = body.get("data").and_then(Value::as_array).filter(|data| !data.is_empty());
    let mut images = Vec::new();
    for item in data.ok_or("Provider returned no images")? {
        let Some(data) = item.get("b64_json").and_then(Value::as_str).filter(|data| !data.is_empty()) else { continue };
        if let Some(image) = inline_image(data) {
            images.push(ImagesItem::Image(image));
            continue;
        }
        // OpenRouter omits `media_type` when it can't tell the format; a guess would mislabel it.
        let mime_type = item.get("media_type").and_then(Value::as_str).map(str::trim).unwrap_or_default();
        if mime_type.is_empty() {
            return Err("Provider returned an image without a media type".to_owned());
        }
        images.push(ImagesItem::Image(ImageContent { mime_type: mime_type.to_owned(), data: data.to_owned() }));
    }
    if images.is_empty() { Err("Provider returned no inline image data".to_owned()) } else { Ok(images) }
}

/// `parseChatResponse`: the text and images of a chat completion.
fn read_chat(body: &Value) -> Result<Vec<ImagesItem>, String> {
    let body_error = || response_error(body.get("error"));
    let choice = body.get("choices").and_then(Value::as_array).and_then(|choices| choices.first());
    let Some(choice) = choice.filter(|choice| choice.is_object()) else {
        return Err(body_error().unwrap_or_else(|| "Provider returned no choices".to_owned()));
    };
    if let Some(error) = response_error(choice.get("error")).or_else(body_error) {
        return Err(error);
    }
    let reason = |name: &str| choice.get(name).and_then(Value::as_str).filter(|reason| !reason.is_empty());
    if let Some(finish) = reason("finish_reason").filter(|finish| !matches!(*finish, "stop" | "end")) {
        return Err(match reason("native_finish_reason").filter(|native| *native != finish) {
            Some(native) => format!("Provider finish_reason: {finish} (native_finish_reason: {native})"),
            None => format!("Provider finish_reason: {finish}"),
        });
    }
    let mut output = Vec::new();
    let Some(message) = choice.get("message") else { return Ok(output) };
    if let Some(text) = message.get("content").and_then(Value::as_str).filter(|text| !text.is_empty()) {
        output.push(ImagesItem::Text(text.to_owned()));
    }
    for image in message.get("images").and_then(Value::as_array).into_iter().flatten() {
        let Some(url) = image.get("image_url") else { continue };
        let url = url.as_str().or_else(|| url.get("url").and_then(Value::as_str));
        output.extend(url.and_then(inline_image).map(ImagesItem::Image));
    }
    Ok(output)
}

/// `formatProviderError(normalizeProviderError(httpError))`.
fn http_error(status: u16, body: &str) -> String {
    match body.trim() {
        "" => format!("OpenRouter Images returned {status}"),
        body => format!("{status}: {}", truncate_error_text(body, MAX_PROVIDER_ERROR_BODY_CHARS)),
    }
}

fn fetch_failure(error: FetchError, signal: &AbortSignal, timeout_ms: u64) -> String {
    match error {
        FetchError::Aborted if signal.reason() == Some(AbortReason::Timeout) => {
            format!("Request timed out after {timeout_ms}ms")
        }
        FetchError::Aborted => "Request was aborted.".to_owned(),
        FetchError::Network(detail) if detail.is_empty() => "fetch failed".to_owned(),
        FetchError::Network(detail) => format!("fetch failed: {detail}"),
    }
}

impl OpenRouterImagesApi {
    /// The API over a network.
    pub fn new(deps: AdapterDeps) -> Self {
        Self { deps }
    }

    async fn run(
        &self,
        model: &ImageModel,
        context: &ImagesContext,
        options: &ImagesOptions,
        result: &mut AssistantImages,
    ) -> Result<(), String> {
        let key = options
            .api_key
            .as_deref()
            .filter(|key| !key.is_empty())
            .ok_or_else(|| format!("No API key for provider: {}", model.provider))?;
        let chat = model.api == OPENROUTER_CHAT_IMAGES_API;
        let params = if chat { chat_params(model, context, options) } else { images_params(model, context, options)? };
        let params = match options.on_payload.as_ref().and_then(|hook| hook(&params, model)) {
            Some(replaced) => replaced,
            None => params,
        };
        let Value::Object(params) = params else { return Err("The image request body is not an object.".to_owned()) };
        let timeout_ms = options.timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS);
        let limit = TimeoutSignal::after(Duration::from_millis(timeout_ms));
        let signal = options.signal.or(limit.signal());
        let endpoint = if chat { "chat/completions" } else { "images" };
        let url = format!("{}/{endpoint}", model.base_url.trim_end_matches('/'));
        let request = json_request("POST", url, params, &signal)
            .header("accept", "application/json")
            .header("authorization", format!("Bearer {key}"));
        let failure = |error| fetch_failure(error, &signal, timeout_ms);
        let response = send(self.deps.fetch.as_ref(), request).await.map_err(failure)?;
        let (status, ok) = (response.status, response.ok());
        let bytes = response.read_bounded(MAX_RESPONSE_BYTES, &signal).await.map_err(|error| match error {
            BodyError::TooLarge => "The provider returned an oversized response.".to_owned(),
            BodyError::Missing => "The provider returned an empty response.".to_owned(),
            BodyError::Fetch(error) => failure(error),
        })?;
        if !ok {
            return Err(http_error(status, &String::from_utf8_lossy(&bytes)));
        }
        let body = parse_json_body(&bytes).filter(Value::is_object).ok_or(UNEXPECTED_RESPONSE)?;
        let usage = body.get("usage").filter(|usage| usage.is_object());
        result.usage = usage.map(|usage| parse_usage(usage, model, !chat));
        if chat {
            let id = body.get("id").and_then(Value::as_str).filter(|id| !id.is_empty());
            result.response_id = id.map(str::to_owned);
        }
        result.output = if chat { read_chat(&body)? } else { read_images(&body)? };
        Ok(())
    }
}

#[async_trait]
impl ImagesApi for OpenRouterImagesApi {
    async fn generate_images(
        &self,
        model: &ImageModel,
        context: &ImagesContext,
        options: &ImagesOptions,
    ) -> AssistantImages {
        let mut result = AssistantImages::empty(model, self.deps.clock.now_ms());
        if let Err(message) = self.run(model, context, options, &mut result).await {
            result.stop_reason = if options.signal.aborted() { StopReason::Aborted } else { StopReason::Error };
            result.error_message = Some(message);
        }
        result
    }
}
