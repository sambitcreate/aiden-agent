//! Port of Pi's `api/openrouter-images`: image generation over OpenRouter's chat completions
//! endpoint. Never fails; a failure is in the result. A paid request is never retried.

use std::time::Duration;

use aiden_json::{Object, Value};
use aiden_pi_ai::error::{connection_error, format_openai_http_error};
use aiden_pi_ai::{StopReason, Usage, UsageCost};
use async_trait::async_trait;

use crate::abort::{AbortReason, AbortSignal, TimeoutSignal};
use crate::adapter_core::{AdapterDeps, json_request, parse_json_body};
use crate::http::{BodyError, FetchError, send};
use crate::models::{AssistantImages, ImageContent, ImageModel, ImagesApi, ImagesContext, ImagesItem, ImagesOptions};

/// The API id.
pub const OPENROUTER_IMAGES_API: &str = "openrouter-images";
/// The OpenAI SDK's default request limit.
const DEFAULT_TIMEOUT_MS: u64 = 10 * 60_000;
/// Room for several inline images; their own limits are applied by the caller.
const MAX_RESPONSE_BYTES: usize = 64 * 1024 * 1024;

/// `openrouterImagesApi`.
#[derive(Clone)]
pub struct OpenRouterImagesApi {
    deps: AdapterDeps,
}

fn build_params(model: &ImageModel, context: &ImagesContext) -> Value {
    let content: Vec<Value> = context
        .input
        .iter()
        .map(|item| {
            let mut part = Object::new();
            match item {
                ImagesItem::Text(text) => {
                    part.insert("type", "text".into());
                    part.insert("text", text.as_str().into());
                }
                ImagesItem::Image(image) => {
                    let mut url = Object::new();
                    url.insert("url", format!("data:{};base64,{}", image.mime_type, image.data).into());
                    part.insert("type", "image_url".into());
                    part.insert("image_url", Value::Object(url));
                }
            }
            Value::Object(part)
        })
        .collect();
    let mut message = Object::new();
    message.insert("role", "user".into());
    message.insert("content", Value::Array(content));
    let mut body = Object::new();
    body.insert("model", model.id.as_str().into());
    body.insert("messages", Value::Array(vec![Value::Object(message)]));
    body.insert("stream", false.into());
    let modalities: &[&str] = if model.returns_text() { &["image", "text"] } else { &["image"] };
    body.insert("modalities", Value::Array(modalities.iter().map(|modality| Value::from(*modality)).collect()));
    Value::Object(body)
}

/// `parseUsage`.
fn parse_usage(raw: &Value, model: &ImageModel) -> Usage {
    let number = |value: Option<&Value>| value.and_then(Value::as_f64).filter(|n| n.is_finite()).unwrap_or(0.0);
    let details = raw.get("prompt_tokens_details");
    let detail = |name: &str| number(details.and_then(|details| details.get(name)));
    let prompt = number(raw.get("prompt_tokens"));
    let cache_write = detail("cache_write_tokens");
    let cached = detail("cached_tokens");
    let cache_read = if cache_write > 0.0 { (cached - cache_write).max(0.0) } else { cached };
    let input = (prompt - cache_read - cache_write).max(0.0);
    let output = number(raw.get("completion_tokens"));
    let price = |rate: f64, tokens: f64| (rate / 1_000_000.0) * tokens;
    let mut cost = UsageCost {
        input: price(model.cost.input, input),
        output: price(model.cost.output, output),
        cache_read: price(model.cost.cache_read, cache_read),
        cache_write: price(model.cost.cache_write, cache_write),
        total: 0.0,
        total_from_provider: Some(false),
    };
    cost.total = cost.input + cost.output + cost.cache_read + cost.cache_write;
    Usage {
        input,
        output,
        cache_read,
        cache_write,
        total_tokens: input + output + cache_read + cache_write,
        cost,
        ..Usage::default()
    }
}

/// `^data:([^;]+);base64,(.+)$`.
fn inline_image(url: &str) -> Option<ImageContent> {
    let (mime_type, data) = url.strip_prefix("data:")?.split_once(";base64,")?;
    (!mime_type.is_empty() && !mime_type.contains(';') && !data.is_empty())
        .then(|| ImageContent { mime_type: mime_type.to_owned(), data: data.to_owned() })
}

fn read_output(body: &Value) -> Result<Vec<ImagesItem>, String> {
    let choices = body
        .get("choices")
        .and_then(Value::as_array)
        .ok_or_else(|| "The provider returned a response Aiden can't read.".to_owned())?;
    let mut output = Vec::new();
    let Some(message) = choices.first().and_then(|choice| choice.get("message")) else { return Ok(output) };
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

fn fetch_failure(error: FetchError, signal: &AbortSignal) -> String {
    match error {
        FetchError::Aborted if signal.reason() == Some(AbortReason::Timeout) => "Request timed out.".to_owned(),
        FetchError::Aborted => "Request was aborted.".to_owned(),
        FetchError::Network(detail) => connection_error(&detail),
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
        let params = build_params(model, context);
        let params = match options.on_payload.as_ref().and_then(|hook| hook(&params, model)) {
            Some(replaced) => replaced,
            None => params,
        };
        let Value::Object(params) = params else { return Err("The image request body is not an object.".to_owned()) };
        let limit = TimeoutSignal::after(Duration::from_millis(options.timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS)));
        let signal = options.signal.or(limit.signal());
        let url = format!("{}/chat/completions", model.base_url.trim_end_matches('/'));
        let request = json_request("POST", url, params, &signal)
            .header("accept", "application/json")
            .header("authorization", format!("Bearer {key}"));
        let response = send(self.deps.fetch.as_ref(), request).await.map_err(|error| fetch_failure(error, &signal))?;
        let (status, ok) = (response.status, response.ok());
        let bytes = response.read_bounded(MAX_RESPONSE_BYTES, &signal).await.map_err(|error| match error {
            BodyError::TooLarge => "The provider returned an oversized response.".to_owned(),
            BodyError::Missing => "The provider returned an empty response.".to_owned(),
            BodyError::Fetch(error) => fetch_failure(error, &signal),
        })?;
        if !ok {
            return Err(format_openai_http_error(status, &String::from_utf8_lossy(&bytes), None));
        }
        let body =
            parse_json_body(&bytes).ok_or_else(|| "The provider returned a response Aiden can't read.".to_owned())?;
        result.response_id = body.get("id").and_then(Value::as_str).map(str::to_owned);
        result.usage = body.get("usage").filter(|usage| usage.is_object()).map(|usage| parse_usage(usage, model));
        result.output = read_output(&body)?;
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
