//! Port of `main/services/image-generation/adapter-core.ts`: shared plumbing for the Replicate and
//! fal adapters. Bounded reads, host-allowlisted downloads, redacted errors, and the never-fail
//! result contract of [`crate::models::ImagesApi`].

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use aiden_core::Clock;
use aiden_core::{utf16_len, utf16_prefix};
use aiden_json::{Object, Value};
use aiden_pi_ai::StopReason;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use url::Url;

use crate::abort::{AbortSignal, TimeoutSignal};
use crate::aspect_ratio::ImageAspectRatio;
use crate::http::{BodyError, FetchError, FetchRequest, FetchResponse, ImageFetch, send};
use crate::ids::{encode_uri_component, single_line};
use crate::image_output::{
    ImageOverflow, MAX_GENERATED_IMAGE_BYTES, MAX_GENERATED_IMAGES, base64_byte_length, parse_generated_images,
};
use crate::models::{AssistantImages, ImageContent, ImagesContext, ImagesItem, ImagesOptions};

/// `IMAGE_REQUEST_TIMEOUT_MS`.
pub const IMAGE_REQUEST_TIMEOUT_MS: u64 = 5 * 60_000;
/// `MAX_PROVIDER_JSON_BYTES`.
pub const MAX_PROVIDER_JSON_BYTES: usize = 1024 * 1024;
const MAX_FAILURE_JSON_BYTES: usize = 64 * 1024;
/// `MAX_ERROR_MESSAGE`: longest error message shown to the user, applied only after credentials
/// are redacted.
pub const MAX_ERROR_MESSAGE: usize = 360;
/// Shortest trailing credential fragment a truncated message may not end with.
const MIN_SECRET_FRAGMENT: usize = 4;
const REDACTED: &str = "[redacted]";
/// `MAX_POLL_RETRIES`: consecutive transient failures tolerated while polling one queued job.
pub const MAX_POLL_RETRIES: u32 = 6;
const MAX_POLL_BACKOFF_MS: u64 = 15_000;
const DEFAULT_POLL_INTERVAL_MS: u64 = 1_500;
const CANCEL_LIMIT: Duration = Duration::from_secs(10);
pub(crate) const NO_REFERENCES: &str = "This model doesn't accept reference images.";

/// `AdapterDeps`.
#[derive(Clone)]
pub struct AdapterDeps {
    /// The network.
    pub fetch: Arc<dyn ImageFetch>,
    /// Stamps results.
    pub clock: Arc<dyn Clock>,
    /// Poll interval for queued work; 1500 ms when absent.
    pub poll_interval_ms: Option<u64>,
}

impl AdapterDeps {
    pub(crate) fn poll_interval(&self) -> u64 {
        self.poll_interval_ms.unwrap_or(DEFAULT_POLL_INTERVAL_MS)
    }
}

/// Why an adapter gave up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AdapterError {
    /// `ImageAdapterError`. The message may carry untruncated provider text and is shown only
    /// through [`failure_result`], which redacts credentials and then bounds it.
    Shown {
        message: String,
        /// A retry of the same idempotent read may succeed (429, 5xx, garbled body).
        transient: bool,
    },
    /// The network failed or the request was stopped.
    Transport,
}

impl AdapterError {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self::Shown { message: message.into(), transient: false }
    }

    pub(crate) fn transient(message: impl Into<String>) -> Self {
        Self::Shown { message: message.into(), transient: true }
    }

    const fn is_transient(&self) -> bool {
        match self {
            Self::Shown { transient, .. } => *transient,
            Self::Transport => true,
        }
    }
}

impl From<FetchError> for AdapterError {
    fn from(_: FetchError) -> Self {
        Self::Transport
    }
}

/// `RequestScope`: one generation's signal, limit and network.
pub(crate) struct RequestScope {
    pub(crate) signal: AbortSignal,
    limit_ms: u64,
    caller: AbortSignal,
    fetch: Arc<dyn ImageFetch>,
    _timeout: TimeoutSignal,
}

impl RequestScope {
    pub(crate) fn new(options: &ImagesOptions, deps: &AdapterDeps) -> Self {
        let limit_ms = options
            .timeout_ms
            .filter(|limit| *limit > 0)
            .map_or(IMAGE_REQUEST_TIMEOUT_MS, |limit| limit.min(IMAGE_REQUEST_TIMEOUT_MS));
        let timeout = TimeoutSignal::after(Duration::from_millis(limit_ms));
        Self {
            signal: options.signal.or(timeout.signal()),
            limit_ms,
            caller: options.signal.clone(),
            fetch: Arc::clone(&deps.fetch),
            _timeout: timeout,
        }
    }

    pub(crate) async fn fetch(&self, request: FetchRequest) -> Result<FetchResponse, AdapterError> {
        Ok(send(self.fetch.as_ref(), request).await?)
    }

    pub(crate) async fn sleep(&self, ms: u64) -> Result<(), AdapterError> {
        let wait = tokio::time::sleep(Duration::from_millis(ms));
        self.signal.race(wait).await.map_err(|_| AdapterError::Transport)
    }

    /// Ask the provider to stop paid work. Best effort, and outside the request's own signal,
    /// which is often already raised.
    pub(crate) async fn cancel(&self, method: &'static str, url: String, authorization: String) {
        let limit = TimeoutSignal::after(CANCEL_LIMIT);
        let request = FetchRequest::new(method, url, crate::http::FetchBody::Empty, limit.signal())
            .header("authorization", authorization);
        send(self.fetch.as_ref(), request).await.ok();
    }
}

/// `requestedAspectRatio`.
pub fn requested_aspect_ratio(options: &ImagesOptions) -> Option<ImageAspectRatio> {
    options.aspect_ratio.as_deref().and_then(ImageAspectRatio::parse)
}

/// `promptFromContext`.
pub(crate) fn prompt_from_context(context: &ImagesContext) -> String {
    let texts: Vec<&str> = context
        .input
        .iter()
        .filter_map(|item| match item {
            ImagesItem::Text(text) => Some(text.as_str()),
            ImagesItem::Image(_) => None,
        })
        .collect();
    texts.join("\n\n").trim().to_owned()
}

/// `referencesFromContext`.
pub(crate) fn references_from_context(context: &ImagesContext) -> Vec<&ImageContent> {
    context
        .input
        .iter()
        .filter_map(|item| match item {
            ImagesItem::Image(image) => Some(image),
            ImagesItem::Text(_) => None,
        })
        .collect()
}

/// `dataUri`.
pub(crate) fn data_uri(image: &ImageContent) -> String {
    format!("data:{};base64,{}", image.mime_type, image.data)
}

/// `sniffImageMime`: the four output formats Aiden accepts, from their magic bytes.
pub fn sniff_image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF8") {
        Some("image/gif")
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        Some("image/webp")
    } else {
        None
    }
}

/// `imageFromDataUri`.
pub(crate) fn image_from_data_uri(value: &str, provider: &str) -> Result<ImageContent, AdapterError> {
    if value.len() > MAX_GENERATED_IMAGE_BYTES.div_ceil(3) * 4 + 256 {
        return Err(AdapterError::new(format!("{provider} returned an image larger than 8 MiB.")));
    }
    let unreadable = || AdapterError::new(format!("{provider} returned an image Aiden can't read."));
    let (head, data) = value.split_once(',').ok_or_else(unreadable)?;
    let prefix = head.get(..5).filter(|prefix| prefix.eq_ignore_ascii_case("data:")).ok_or_else(unreadable)?;
    let mut parts = head[prefix.len()..].split(';');
    let mime = parts.next().unwrap_or_default();
    let parameters: Vec<&str> = parts.collect();
    let (encoding, parameters) = parameters.split_last().ok_or_else(unreadable)?;
    let named = |text: &str, extra: &[u8]| {
        !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_alphanumeric() || extra.contains(&byte))
    };
    let payload = data.strip_suffix("==").or_else(|| data.strip_suffix('=')).unwrap_or(data);
    if !encoding.eq_ignore_ascii_case("base64")
        || !named(mime, b".+/-")
        || !parameters.iter().all(|parameter| named(parameter, b"=._-"))
        || !named(payload, b"+/")
    {
        return Err(unreadable());
    }
    let start = STANDARD.decode(data.get(..24).unwrap_or(data)).unwrap_or_default();
    let mime_type = sniff_image_mime(&start).map_or_else(|| mime.to_ascii_lowercase(), str::to_owned);
    Ok(ImageContent { mime_type, data: data.to_owned() })
}

/// `readJson`.
pub(crate) async fn read_json(
    response: FetchResponse,
    provider: &str,
    signal: &AbortSignal,
    max_bytes: usize,
) -> Result<Value, AdapterError> {
    let bytes = response.read_bounded(max_bytes, signal).await.map_err(|error| match error {
        BodyError::TooLarge => AdapterError::new(format!("{provider} returned an oversized response.")),
        BodyError::Missing => AdapterError::transient(format!("{provider} returned an empty response.")),
        BodyError::Fetch(error) => error.into(),
    })?;
    parse_json_body(&bytes)
        .ok_or_else(|| AdapterError::transient(format!("{provider} returned an unreadable response.")))
}

/// `JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(bytes))`.
pub(crate) fn parse_json_body(bytes: &[u8]) -> Option<Value> {
    aiden_json::parse_bytes(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes)).ok()
}

/// `providerDetail`: a single-line provider detail. It is deliberately not truncated here: a cut
/// before redaction could split a credential, so [`failure_result`] redacts the whole text first
/// and only then bounds its length.
pub(crate) fn provider_detail(value: &Value) -> Option<String> {
    let text = match value.as_str() {
        Some(text) => text,
        None => {
            let field = |name: &str| value.get(name).filter(|entry| !entry.is_null());
            let detail = field("detail").or_else(|| field("error")).or_else(|| field("message"))?;
            match (detail.as_str(), detail.as_array()) {
                (Some(text), _) => text,
                (None, Some(list)) => list.first()?.get("msg")?.as_str()?,
                (None, None) => detail.get("message")?.as_str()?,
            }
        }
    };
    Some(single_line(text)).filter(|text| !text.is_empty())
}

/// `httpFailure`: friendly status mapping; never includes request headers or keys.
pub(crate) async fn http_failure(response: FetchResponse, provider: &str, signal: &AbortSignal) -> AdapterError {
    let status = response.status;
    let detail = read_json(response, provider, signal, MAX_FAILURE_JSON_BYTES)
        .await
        .ok()
        .and_then(|body| provider_detail(&body));
    let suffix = detail.map_or_else(|| ".".to_owned(), |detail| format!(": {detail}"));
    match status {
        401 | 403 => AdapterError::new(format!("The {provider} image key was rejected.")),
        402 => AdapterError::new(format!("{provider} needs billing set up or more credit on this account.")),
        429 => AdapterError::transient(format!("{provider} is rate limiting requests. Try again shortly.")),
        404 => AdapterError::new(format!("{provider} doesn't have this model.")),
        400..500 => AdapterError::new(format!("{provider} rejected the request{suffix}")),
        _ => AdapterError::Shown {
            message: format!("{provider} had a problem ({status}){suffix}"),
            transient: status >= 500,
        },
    }
}

/// `withPollRetries`: one idempotent poll read, retrying transient failures (429, 5xx, network
/// errors, unreadable bodies) with exponential backoff inside the request's overall time budget.
pub(crate) async fn with_poll_retries<T, F>(
    scope: &RequestScope,
    base_delay_ms: u64,
    mut attempt: impl FnMut() -> F,
) -> Result<T, AdapterError>
where
    F: Future<Output = Result<T, AdapterError>>,
{
    let mut failures = 0_u32;
    loop {
        match attempt().await {
            Ok(value) => return Ok(value),
            Err(error) if scope.signal.aborted() || !error.is_transient() || failures >= MAX_POLL_RETRIES => {
                return Err(error);
            }
            Err(_) => {
                scope.sleep((base_delay_ms.max(1) << failures).min(MAX_POLL_BACKOFF_MS)).await?;
                failures += 1;
            }
        }
    }
}

/// `hostIs`: `domain` or any subdomain of it.
pub(crate) fn host_is(host: &str, domain: &str) -> bool {
    host.strip_suffix(domain).is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
}

/// The address is `https://<host>` on the usual port, without credentials.
pub(crate) fn is_https_origin(url: &Url, host: &str) -> bool {
    url.scheme() == "https" && url.host_str() == Some(host) && url.port().is_none()
}

/// The address carries a user name or password.
pub(crate) fn has_credentials(url: &Url) -> bool {
    !url.username().is_empty() || url.password().is_some()
}

/// `downloadImage`: one generated image from an allowlisted HTTPS host, without credentials and
/// without following redirects.
async fn download_image(
    scope: &RequestScope,
    raw_url: &str,
    provider: &str,
    domain: &str,
) -> Result<ImageContent, AdapterError> {
    let url =
        Url::parse(raw_url).map_err(|_| AdapterError::new(format!("{provider} returned an invalid image address.")))?;
    let allowed = url.host_str().is_some_and(|host| host_is(&host.to_ascii_lowercase(), domain));
    if url.scheme() != "https" || has_credentials(&url) || !allowed {
        return Err(AdapterError::new(format!("{provider} returned an image from an unexpected address.")));
    }
    let response = scope.fetch(FetchRequest::get(url, &scope.signal).header("accept", "image/*")).await?;
    if !response.ok() {
        return Err(AdapterError::new(format!("{provider} image download failed ({}).", response.status)));
    }
    let bytes = response.read_bounded(MAX_GENERATED_IMAGE_BYTES, &scope.signal).await.map_err(|error| match error {
        BodyError::TooLarge => AdapterError::new(format!("{provider} returned an image larger than 8 MiB.")),
        BodyError::Missing => AdapterError::new(format!("{provider} returned an empty image.")),
        BodyError::Fetch(error) => error.into(),
    })?;
    let mime_type = sniff_image_mime(&bytes)
        .ok_or_else(|| AdapterError::new(format!("{provider} returned an image format Aiden can't use.")))?;
    Ok(ImageContent { mime_type: mime_type.to_owned(), data: STANDARD.encode(bytes) })
}

/// `collectImages` and `validatedOutput`: at most 4 images from the provider's output entries
/// (inline data, or addresses on `domain`), checked with the shared image-output rules.
pub(crate) async fn collect_output(
    scope: &RequestScope,
    sources: &[String],
    provider: &str,
    domain: &str,
) -> Result<Vec<ImagesItem>, AdapterError> {
    let mut images = Vec::new();
    for source in sources.iter().take(MAX_GENERATED_IMAGES) {
        let image = if source.starts_with("data:") {
            image_from_data_uri(source, provider)?
        } else {
            download_image(scope, source, provider, domain).await?
        };
        images.push(ImagesItem::Image(image));
    }
    if images.is_empty() {
        return Err(AdapterError::new(format!("{provider} returned no images.")));
    }
    let parsed =
        parse_generated_images(&images, "Generated image", ImageOverflow::Truncate).map_err(AdapterError::new)?;
    Ok(parsed.images.into_iter().map(ImagesItem::Image).collect())
}

/// `durationLabel`.
pub(crate) fn duration_label(ms: u64) -> String {
    let plural = |count: u64, unit: &str| if count == 1 { format!("1 {unit}") } else { format!("{count} {unit}s") };
    if ms >= 60_000 && ms.is_multiple_of(60_000) {
        return plural(ms / 60_000, "minute");
    }
    plural(((ms + 500) / 1_000).max(1), "second")
}

/// `redactAndTruncate`: every occurrence of each secret (and its URL-encoded form) is removed from
/// the full text, which is then bounded to `max` UTF-16 units. The cut can never leave a partial
/// secret behind: a trailing fragment that starts a secret is dropped.
pub fn redact_and_truncate(text: &str, secrets: &[&str], max: usize) -> String {
    let forms: BTreeSet<String> = secrets
        .iter()
        .filter(|secret| secret.len() >= MIN_SECRET_FRAGMENT)
        .flat_map(|secret| [(*secret).to_owned(), encode_uri_component(secret)])
        .collect();
    let mut ordered: Vec<String> = forms.into_iter().collect();
    ordered.sort_by_key(|secret| std::cmp::Reverse(secret.len()));
    let mut out = ordered.iter().fold(text.to_owned(), |text, secret| text.replace(secret.as_str(), REDACTED));
    if utf16_len(&out) <= max {
        return out;
    }
    out.truncate(utf16_prefix(&out, max).len());
    while let Some(fragment) = ordered.iter().find_map(|secret| trailing_fragment(&out, secret)) {
        out.truncate(out.len() - fragment);
    }
    format!("{}…", out.trim_end())
}

/// The longest proper prefix of `secret`, at least 4 bytes, that ends `text`.
fn trailing_fragment(text: &str, secret: &str) -> Option<usize> {
    let longest = (secret.len() - 1).min(text.len());
    (MIN_SECRET_FRAGMENT..=longest)
        .rev()
        .find(|length| secret.get(..*length).is_some_and(|fragment| text.ends_with(fragment)))
}

/// `failureResult`: any failure as a result.
pub(crate) fn failure_result(
    mut result: AssistantImages,
    error: AdapterError,
    provider: &str,
    scope: &RequestScope,
    key: &str,
) -> AssistantImages {
    result.output = Vec::new();
    if scope.caller.aborted() {
        result.stop_reason = StopReason::Aborted;
        result.error_message = Some("Image generation was cancelled.".to_owned());
        return result;
    }
    result.stop_reason = StopReason::Error;
    result.error_message = Some(match error {
        _ if scope.signal.aborted() => format!("{provider} took longer than {}.", duration_label(scope.limit_ms)),
        // Provider details are echoed only after the key is scrubbed from the full text.
        AdapterError::Shown { message, .. } => redact_and_truncate(&message, &[key], MAX_ERROR_MESSAGE),
        AdapterError::Transport => format!("Aiden couldn't reach {provider}."),
    });
    result
}

/// `referenceLimitError`.
pub(crate) fn reference_limit_error(max: usize) -> AdapterError {
    AdapterError::new(if max == 1 {
        "This model accepts one reference image.".to_owned()
    } else {
        format!("This model accepts at most {max} reference images.")
    })
}

/// Decoded bytes of every reference together.
pub(crate) fn reference_bytes(references: &[&ImageContent]) -> usize {
    references.iter().map(|image| base64_byte_length(&image.data)).sum()
}

/// A JSON request with a body.
pub(crate) fn json_request(
    method: &'static str,
    url: impl Into<String>,
    body: Object,
    signal: &AbortSignal,
) -> FetchRequest {
    let body = crate::http::FetchBody::Text(aiden_json::to_string(&Value::Object(body)));
    FetchRequest::new(method, url, body, signal).header("content-type", "application/json")
}
