//! Port of the discovery half of `main/services/models.ts`: list a connection's models with
//! provider-reported metadata (LM Studio and Ollama native routes, the OpenAI-compatible list),
//! URL validation, and the connection test. Runs only on an explicit user action.

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock};

use aiden_core::Clock;
use aiden_json::{Object, Value};
use aiden_provider_prefs::types::ProviderModelMetadata;
use regex::Regex;

use crate::http::{FetchError, FetchRequest, FetchResponse, HttpFetch};

/// Keep a settings request responsive when a local or private server is offline.
pub const MODEL_DISCOVERY_TIMEOUT_MS: u64 = 10_000;
/// Largest catalog body.
pub const MAX_MODEL_DISCOVERY_RESPONSE_BYTES: usize = 1_048_576;
/// Most Google catalog pages read.
pub const MAX_GOOGLE_MODEL_PAGES: usize = 10;
/// Most models kept.
pub const MAX_DISCOVERED_MODELS: usize = 2_000;
/// Longest model id kept.
pub const MAX_DISCOVERED_MODEL_ID_LENGTH: usize = 256;

/// The connection to discover (`StoredProvider` fields discovery reads).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveryProvider {
    /// Provider id.
    pub id: String,
    /// `openai` | `anthropic`.
    pub kind: String,
    /// Base URL.
    pub base_url: String,
}

impl DiscoveryProvider {
    /// A provider.
    pub fn new(id: &str, kind: &str, base_url: &str) -> Self {
        Self { id: id.into(), kind: kind.into(), base_url: base_url.into() }
    }
}

/// `DiscoveredModels`. `model_metadata` keeps the provider's order.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DiscoveredModels {
    /// Chat-capable ids, sorted.
    pub models: Vec<String>,
    /// Everything reported, chat or not.
    pub model_metadata: Vec<(String, ProviderModelMetadata)>,
    /// Ephemeral runtime hint (a loaded LM Studio model).
    pub recommended_model: Option<String>,
}

impl DiscoveredModels {
    /// The metadata of `id`.
    pub fn metadata(&self, id: &str) -> Option<&ProviderModelMetadata> {
        self.model_metadata.iter().find(|(k, _)| k == id).map(|(_, m)| m)
    }
    /// As the `modelMetadata` record.
    pub fn metadata_map(&self) -> BTreeMap<String, ProviderModelMetadata> {
        self.model_metadata.iter().cloned().collect()
    }
}

/// A discovery failure: app-owned copy only, never upstream bodies or credentials.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct DiscoveryError {
    /// The message.
    pub message: String,
    /// HTTP status, when the provider answered.
    pub status: Option<u16>,
}

fn fail(message: impl Into<String>) -> DiscoveryError {
    DiscoveryError { message: message.into(), status: None }
}

fn http_failure_message(status: u16) -> String {
    match status {
        401 => "The provider rejected those credentials.".into(),
        403 => "The provider denied access to its model catalog.".into(),
        429 => "The provider is rate limiting connection checks. Try again later.".into(),
        404 | 405 => "The model catalog endpoint is not supported.".into(),
        s if s >= 500 => "The provider is temporarily unavailable.".into(),
        s => format!("The provider could not list models (HTTP {s})."),
    }
}

fn re(pattern: &str) -> Option<Regex> {
    Regex::new(pattern).ok()
}

static IPV4: LazyLock<Option<Regex>> = LazyLock::new(|| re(r"^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$"));
static FE80: LazyLock<Option<Regex>> = LazyLock::new(|| re(r"^\[fe[89ab][0-9a-f]:"));
static MAPPED_LINK_LOCAL: LazyLock<Option<Regex>> = LazyLock::new(|| re(r"^\[::ffff:(?:169\.254\.|a9fe:)"));

fn is(re: &LazyLock<Option<Regex>>, text: &str) -> bool {
    re.as_ref().is_some_and(|r| r.is_match(text))
}

fn host_of(url: &url::Url) -> String {
    let host = url.host_str().unwrap_or("").to_lowercase();
    host.strip_suffix('.').map(str::to_owned).unwrap_or(host)
}

/// `normalizeProviderBaseUrl`: credentials belong in the key store, never in a URL.
pub fn normalize_provider_base_url(value: &str) -> Result<String, String> {
    let input = aiden_shared::js::trim(value);
    let mut url = url::Url::parse(input).map_err(|_| "Enter a valid HTTP(S) base URL.".to_owned())?;
    if url.scheme() != "http" && url.scheme() != "https" {
        return Err("Provider URLs must use HTTP or HTTPS.".into());
    }
    let hostname = host_of(&url);
    if hostname.is_empty() {
        return Err("Provider URL must include a host.".into());
    }
    let metadata_target = hostname.starts_with("169.254.")
        || is(&MAPPED_LINK_LOCAL, &hostname)
        || hostname == "100.100.100.200"
        || hostname == "0.0.0.0"
        || hostname == "[::]"
        || is(&FE80, &hostname)
        || hostname == "metadata.google.internal"
        || hostname == "metadata";
    if metadata_target {
        return Err("Provider URL cannot target a host-local metadata service.".into());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("Put credentials in the API key field, not the URL.".into());
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err("Provider URL cannot include a query string or fragment.".into());
    }
    let path = url.path().trim_end_matches('/').to_owned();
    url.set_path(&path);
    Ok(url.as_str().strip_suffix('/').unwrap_or(url.as_str()).to_owned())
}

/// `assertOnboardingTailnetBaseUrl`: first-run Tailnet setup accepts Tailscale hosts only.
pub fn assert_onboarding_tailnet_base_url(value: &str) -> Result<(), String> {
    let url = url::Url::parse(value).map_err(|_| "Enter a valid HTTP(S) base URL.".to_owned())?;
    if url.scheme() != "http" && url.scheme() != "https" {
        return Err("Tailscale model URLs must use HTTP or HTTPS.".into());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("Put credentials in the API key field, not the URL.".into());
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err("Provider URL cannot include a query string or fragment.".into());
    }
    let hostname = host_of(&url);
    let cgnat = IPV4.as_ref().and_then(|r| r.captures(&hostname)).is_some_and(|c| {
        let octet = |i: usize| c.get(i).and_then(|m| m.as_str().parse::<u32>().ok()).unwrap_or(0);
        octet(1) == 100 && (64..=127).contains(&octet(2))
    });
    let tailscale_ipv6 = hostname.starts_with("[fd7a:115c:a1e0:");
    if !hostname.ends_with(".ts.net") && !cgnat && !tailscale_ipv6 {
        return Err("Use a Tailscale .ts.net name or Tailnet IP address for this connection.".into());
    }
    Ok(())
}

/// `isLmStudioProviderId`.
pub fn is_lm_studio_provider_id(id: &str) -> bool {
    static NUMBERED: LazyLock<Option<Regex>> = LazyLock::new(|| re(r"^custom:lmstudio-(?:[2-9]|[1-9]\d+)$"));
    id == "lmstudio" || id == "custom:lmstudio" || is(&NUMBERED, id)
}

/// `isOllamaProviderId`.
pub fn is_ollama_provider_id(id: &str) -> bool {
    static NUMBERED: LazyLock<Option<Regex>> = LazyLock::new(|| re(r"^custom:ollama-(?:[2-9]|[1-9]\d+)$"));
    id == "ollama" || id == "custom:ollama" || is(&NUMBERED, id)
}

/// `headersFor`: provider-native credential headers.
pub fn discovery_headers(provider: &DiscoveryProvider, api_key: Option<&str>) -> Vec<(String, String)> {
    let key = api_key.filter(|k| !k.is_empty());
    if provider.kind == "anthropic" {
        let mut headers = Vec::new();
        if let Some(key) = key {
            headers.push(("x-api-key".to_owned(), key.to_owned()));
        }
        headers.push(("anthropic-version".to_owned(), "2023-06-01".to_owned()));
        return headers;
    }
    key.map(|k| vec![("Authorization".to_owned(), format!("Bearer {k}"))]).unwrap_or_default()
}

fn provider_endpoint(provider: &DiscoveryProvider, pathname: &str) -> Result<String, DiscoveryError> {
    let mut url = url::Url::parse(&provider.base_url).map_err(|_| fail("Enter a valid HTTP(S) base URL."))?;
    url.set_path(pathname);
    url.set_query(None);
    url.set_fragment(None);
    Ok(url.to_string())
}

fn object(value: Option<&Value>) -> Option<&Object> {
    value.and_then(Value::as_object)
}

fn finite_positive(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64).filter(|n| n.is_finite() && *n > 0.0)
}

#[derive(Debug, Default, Clone, Copy)]
struct Flags {
    vision: Option<bool>,
    tool_call: Option<bool>,
    reasoning: Option<bool>,
    embedding: Option<bool>,
    reranking: Option<bool>,
    image_output: Option<bool>,
    audio_output: Option<bool>,
    video_output: Option<bool>,
    completion: Option<bool>,
}

fn capability_flags(value: Option<&Value>) -> Flags {
    if let Some(Value::Array(list)) = value {
        let caps: Vec<String> = list.iter().filter_map(Value::as_str).map(str::to_lowercase).collect();
        let has = |names: &[&str]| Some(names.iter().any(|n| caps.iter().any(|c| c == n)));
        return Flags {
            vision: has(&["vision"]),
            tool_call: has(&["tools", "tool_use"]),
            reasoning: has(&["reasoning", "thinking"]),
            embedding: has(&["embedding", "embeddings"]),
            reranking: has(&["rerank", "reranking"]),
            image_output: has(&["image_generation", "text_to_image"]),
            audio_output: has(&["audio_generation", "speech", "tts"]),
            video_output: has(&["video_generation", "text_to_video"]),
            completion: has(&["completion"]),
        };
    }
    let Some(caps) = object(value) else { return Flags::default() };
    let boolean = |k: &str| caps.get(k).and_then(Value::as_bool);
    Flags {
        vision: boolean("vision"),
        tool_call: boolean("trained_for_tool_use").or_else(|| boolean("tool_use")),
        reasoning: match caps.get("reasoning") {
            Some(v) => Some(aiden_shared::js::truthy(Some(v))),
            None => boolean("thinking"),
        },
        embedding: boolean("embedding"),
        reranking: boolean("reranking"),
        image_output: boolean("image_generation"),
        audio_output: boolean("audio_generation"),
        video_output: boolean("video_generation"),
        completion: None,
    }
}

fn provider_model_type(raw: Option<&str>, flags: Flags) -> Option<&'static str> {
    let t = raw.map(|t| {
        let lower = aiden_shared::js::trim(t).to_lowercase();
        let mut out = String::new();
        let mut in_run = false;
        for c in lower.chars() {
            if c.is_whitespace() || c == '_' {
                if !in_run {
                    out.push('-');
                }
                in_run = true;
            } else {
                out.push(c);
                in_run = false;
            }
        }
        out
    });
    let t = t.as_deref();
    let contains = |s: &str| t.is_some_and(|t| t.contains(s));
    if flags.embedding == Some(true) || contains("embed") {
        return Some("embedding");
    }
    if flags.reranking == Some(true) || contains("rerank") {
        return Some("reranker");
    }
    if flags.video_output == Some(true) {
        return Some("video");
    }
    if flags.audio_output == Some(true) {
        return Some("audio");
    }
    if flags.image_output == Some(true) {
        return Some("image");
    }
    if matches!(
        t,
        Some("llm" | "vlm" | "chat" | "chat-completion" | "text-generation" | "text-to-text" | "image-text-to-text")
    ) {
        return Some("llm");
    }
    if contains("video") {
        return Some("video");
    }
    if contains("audio") || contains("speech") || t == Some("tts") || contains("transcription") {
        return Some("audio");
    }
    if contains("image") || contains("diffusion") {
        return Some("image");
    }
    (flags.completion == Some(true)).then_some("llm")
}

fn is_non_chat(t: Option<&str>) -> bool {
    t.is_some_and(|t| t != "llm")
}

fn str_of<'a>(entry: &'a Object, key: &str) -> Option<&'a str> {
    entry.get(key).and_then(Value::as_str)
}

fn generic_metadata(entry: &Object) -> ProviderModelMetadata {
    let flags = capability_flags(entry.get("capabilities"));
    let quantization = match entry.get("quantization") {
        Some(Value::String(s)) => Some(s.as_str().to_owned()),
        Some(Value::Object(q)) => q.get("name").and_then(Value::as_str).map(str::to_owned),
        _ => None,
    };
    ProviderModelMetadata {
        name: str_of(entry, "display_name").or_else(|| str_of(entry, "name")).map(str::to_owned),
        model_type: provider_model_type(str_of(entry, "type"), flags).map(str::to_owned),
        vision: flags.vision,
        tool_call: flags.tool_call,
        reasoning: flags.reasoning,
        context_length: finite_positive(
            entry.get("max_context_length").filter(|v| !v.is_null()).or_else(|| entry.get("context_length")),
        ),
        parameter_count: str_of(entry, "params_string").map(str::to_owned),
        format: quantization.or_else(|| str_of(entry, "format").map(str::to_owned)),
        ..ProviderModelMetadata::new("provider")
    }
}

fn insert_last(list: &mut Vec<(String, ProviderModelMetadata)>, id: String, metadata: ProviderModelMetadata) {
    // `Object.fromEntries`: a repeated id keeps the first position with the last value.
    if let Some(slot) = list.iter_mut().find(|(k, _)| *k == id) {
        slot.1 = metadata;
    } else {
        list.push((id, metadata));
    }
}

fn chat_models(list: &[(String, ProviderModelMetadata)]) -> Vec<String> {
    let mut models: Vec<String> =
        list.iter().filter(|(_, m)| !is_non_chat(m.model_type.as_deref())).map(|(k, _)| k.clone()).collect();
    models.sort();
    models.dedup();
    models
}

fn normalize_discovery(entries: &[Value]) -> DiscoveredModels {
    let mut list = Vec::new();
    for entry in entries.iter().take(MAX_DISCOVERED_MODELS) {
        let Some(entry) = entry.as_object() else { continue };
        let candidate = entry
            .get("id")
            .filter(|v| !v.is_null())
            .or_else(|| entry.get("key").filter(|v| !v.is_null()))
            .or_else(|| entry.get("name"));
        let Some(candidate) = candidate.and_then(Value::as_str) else { continue };
        let id = aiden_shared::js::trim(candidate);
        if id.is_empty() || id.encode_utf16().count() > MAX_DISCOVERED_MODEL_ID_LENGTH {
            continue;
        }
        insert_last(&mut list, id.to_owned(), generic_metadata(entry));
    }
    DiscoveredModels { models: chat_models(&list), model_metadata: list, recommended_model: None }
}

fn parse_generic_response(value: &Value) -> Option<DiscoveredModels> {
    let response = value.as_object()?;
    let entries = response.get("data").filter(|v| !v.is_null()).or_else(|| response.get("models"))?;
    entries.as_array().map(|e| normalize_discovery(e))
}

fn parse_lm_studio_response(value: &Value) -> Option<DiscoveredModels> {
    let models = value.as_object()?.get("models")?.as_array()?;
    let mut list = Vec::new();
    let mut recommended: Option<String> = None;
    for entry in models.iter().filter_map(Value::as_object).take(MAX_DISCOVERED_MODELS) {
        let Some(key) = str_of(entry, "key")
            .filter(|k| !k.is_empty() && k.encode_utf16().count() <= MAX_DISCOVERED_MODEL_ID_LENGTH)
        else {
            continue;
        };
        let flags = capability_flags(entry.get("capabilities"));
        let model_type = provider_model_type(str_of(entry, "type"), flags);
        let loaded = entry.get("loaded_instances").and_then(Value::as_array).is_some_and(|a| !a.is_empty())
            || str_of(entry, "state") == Some("loaded");
        if recommended.is_none() && !is_non_chat(model_type) && loaded {
            recommended = Some(key.to_owned());
        }
        let quantization = object(entry.get("quantization")).and_then(|q| q.get("name")).and_then(Value::as_str);
        insert_last(
            &mut list,
            key.to_owned(),
            ProviderModelMetadata {
                name: str_of(entry, "display_name").map(str::to_owned),
                model_type: model_type.map(str::to_owned),
                vision: flags.vision,
                tool_call: flags.tool_call,
                reasoning: flags.reasoning,
                context_length: finite_positive(entry.get("max_context_length")),
                parameter_count: str_of(entry, "params_string").map(str::to_owned),
                format: quantization.or_else(|| str_of(entry, "format")).map(str::to_owned),
                ..ProviderModelMetadata::new("lmstudio")
            },
        );
    }
    let models = chat_models(&list);
    let recommended_model = recommended.filter(|r| models.contains(r));
    Some(DiscoveredModels { models, model_metadata: list, recommended_model })
}

fn ollama_context_length(model_info: Option<&Object>) -> Option<f64> {
    model_info?
        .iter()
        .filter(|(k, v)| k.ends_with(".context_length") && finite_positive(Some(v)).is_some())
        .filter_map(|(_, v)| v.as_f64())
        .reduce(f64::max)
}

/// `ConnectionTestResult`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ConnectionTestResult {
    /// Chat model count.
    pub model_count: usize,
    /// The discovery.
    pub discovered: DiscoveredModels,
}

/// Discovery over an injected HTTP seam and clock.
#[derive(Clone)]
pub struct ModelDiscovery {
    http: Arc<dyn HttpFetch>,
    clock: Arc<dyn Clock>,
}

impl std::fmt::Debug for ModelDiscovery {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModelDiscovery").finish_non_exhaustive()
    }
}

impl ModelDiscovery {
    /// Over `http`, with `clock` bounding shared deadlines.
    pub fn new(http: Arc<dyn HttpFetch>, clock: Arc<dyn Clock>) -> Self {
        Self { http, clock }
    }

    fn fetch_json(&self, request: &FetchRequest) -> Result<Value, DiscoveryError> {
        let response: FetchResponse = self.http.fetch(request).map_err(|e| match e {
            FetchError::TooLarge => fail("The provider's model catalog is too large."),
            FetchError::Timeout => fail(format!(
                "Connection timed out after {} seconds.",
                aiden_json::js_number_to_string(request.timeout_ms as f64 / 1000.0)
            )),
            FetchError::Cancelled => fail("Connection check cancelled."),
            // Transport errors can echo credential material; callers get app-owned copy only.
            FetchError::Transport(_) => fail("Couldn't reach the provider model endpoint."),
        })?;
        if (300..400).contains(&response.status) {
            // `redirect: "error"`: a credential-bearing request never follows a redirect.
            return Err(fail("Couldn't reach the provider model endpoint."));
        }
        if !(200..300).contains(&response.status) {
            return Err(DiscoveryError {
                message: http_failure_message(response.status),
                status: Some(response.status),
            });
        }
        let declared = response.header("content-length").and_then(|v| v.trim().parse::<usize>().ok());
        if declared.is_some_and(|n| n > request.max_bytes) || response.body.len() > request.max_bytes {
            return Err(fail("The provider's model catalog is too large."));
        }
        let text = String::from_utf8_lossy(&response.body);
        aiden_json::parse(&text).map_err(|_| fail("The provider returned an invalid model catalog."))
    }

    fn get(&self, url: String, headers: &[(String, String)], timeout_ms: u64) -> Result<Value, DiscoveryError> {
        self.fetch_json(&FetchRequest::get(url, headers.to_vec(), timeout_ms, MAX_MODEL_DISCOVERY_RESPONSE_BYTES))
    }

    /// `discoverOllamaModels`: tags, then `/api/show` details under one shared deadline. A
    /// detail that fails or runs out of time keeps the safe tag metadata.
    pub fn discover_ollama_models(
        &self,
        provider: &DiscoveryProvider,
        headers: &[(String, String)],
        timeout_ms: Option<u64>,
    ) -> Result<Option<DiscoveredModels>, DiscoveryError> {
        let budget = timeout_ms.filter(|t| *t > 0).unwrap_or(MODEL_DISCOVERY_TIMEOUT_MS);
        let started = self.clock.monotonic();
        let remaining = || budget.saturating_sub(self.clock.monotonic().saturating_sub(started).as_millis() as u64);
        let tags = self.get(provider_endpoint(provider, "/api/tags")?, headers, budget)?;
        let Some(tags) = tags.as_object().and_then(|t| t.get("models")).and_then(Value::as_array) else {
            return Ok(None);
        };
        let tags: Vec<&Object> = tags
            .iter()
            .take(MAX_DISCOVERED_MODELS)
            .filter_map(Value::as_object)
            .filter(|t| {
                str_of(t, "model")
                    .or_else(|| str_of(t, "name"))
                    .is_some_and(|id| !id.is_empty() && id.encode_utf16().count() <= MAX_DISCOVERED_MODEL_ID_LENGTH)
            })
            .collect();
        let show = provider_endpoint(provider, "/api/show")?;
        let mut aborted = false;
        let mut list = Vec::new();
        for tag in tags {
            let id = str_of(tag, "model").or_else(|| str_of(tag, "name")).unwrap_or_default().to_owned();
            let mut detail = Object::new();
            if !aborted && remaining() > 0 {
                let mut body = Object::new();
                body.insert("model", Value::from(id.as_str()));
                body.insert("verbose", Value::Bool(false));
                let mut request_headers = headers.to_vec();
                request_headers.push(("content-type".into(), "application/json".into()));
                let request = FetchRequest {
                    method: "POST",
                    url: show.clone(),
                    headers: request_headers,
                    body: Some(aiden_json::to_string(&Value::Object(body))),
                    timeout_ms: remaining(),
                    max_bytes: MAX_MODEL_DISCOVERY_RESPONSE_BYTES,
                    redirect: None,
                };
                match self.fetch_json(&request) {
                    Ok(Value::Object(o)) => detail = o,
                    Ok(_) => {}
                    Err(e) if e.message.starts_with("Connection timed out") => aborted = true,
                    // A damaged detail entry must not hide the rest of a healthy local catalog.
                    Err(_) => {}
                }
            } else {
                aborted = true;
            }
            let flags = capability_flags(detail.get("capabilities"));
            let details = object(detail.get("details")).or_else(|| object(tag.get("details")));
            let detail_str = |k: &str| details.and_then(|d| d.get(k)).and_then(Value::as_str).map(str::to_owned);
            insert_last(
                &mut list,
                id.clone(),
                ProviderModelMetadata {
                    name: str_of(tag, "name").or_else(|| str_of(tag, "model")).map(str::to_owned),
                    model_type: provider_model_type(None, flags).map(str::to_owned),
                    vision: flags.vision,
                    tool_call: flags.tool_call,
                    reasoning: flags.reasoning,
                    context_length: ollama_context_length(object(detail.get("model_info"))),
                    parameter_count: detail_str("parameter_size"),
                    format: detail_str("quantization_level").or_else(|| detail_str("format")),
                    ..ProviderModelMetadata::new("ollama")
                },
            );
        }
        let mut models: Vec<String> =
            list.iter().filter(|(_, m)| m.model_type.as_deref() == Some("llm")).map(|(k, _)| k.clone()).collect();
        models.sort();
        Ok(Some(DiscoveredModels { models, model_metadata: list, recommended_model: None }))
    }

    /// `discoverGoogle`: paged native Google catalog intersected with Pi's bundled Google catalog,
    /// with Pi's model metadata (reasoning/vision/thinking) for the survivors.
    fn discover_google(
        &self,
        provider: &DiscoveryProvider,
        api_key: Option<&str>,
    ) -> Result<DiscoveredModels, DiscoveryError> {
        let key = aiden_shared::js::trim(api_key.unwrap_or("")).to_owned();
        if key.is_empty() {
            return Err(fail("Enter a Gemini API key before discovering models."));
        }
        let mut available = std::collections::BTreeSet::new();
        let mut seen_page_tokens = std::collections::BTreeSet::new();
        let mut page_token: Option<String> = None;
        let mut page_count = 0usize;
        loop {
            page_count += 1;
            if page_count > MAX_GOOGLE_MODEL_PAGES {
                return Err(fail("Google's model endpoint returned too many pages."));
            }
            let mut url = url::Url::parse(&provider.base_url).map_err(|_| fail("Enter a valid HTTP(S) base URL."))?;
            url.set_path("/v1beta/models");
            url.set_fragment(None);
            url.query_pairs_mut().clear().append_pair("pageSize", "1000");
            if let Some(token) = &page_token {
                url.query_pairs_mut().append_pair("pageToken", token);
            }
            let request = FetchRequest {
                method: "GET",
                url: url.to_string(),
                headers: vec![("x-goog-api-key".to_owned(), key.clone())],
                body: None,
                timeout_ms: MODEL_DISCOVERY_TIMEOUT_MS,
                max_bytes: MAX_MODEL_DISCOVERY_RESPONSE_BYTES,
                redirect: Some("error"),
            };
            let value = self.fetch_json(&request)?;
            let Some(response) = value.as_object() else {
                return Err(fail("Google's model endpoint returned an unexpected response."));
            };
            let Some(models) = response.get("models").and_then(Value::as_array) else {
                return Err(fail("Google's model endpoint returned an unexpected response."));
            };
            for model in models {
                let Some(model) = model.as_object() else { continue };
                if let Some(methods) = model.get("supportedGenerationMethods").and_then(Value::as_array)
                    && !methods.iter().any(|method| method.as_str() == Some("generateContent"))
                {
                    continue;
                }
                if let Some(name) = model.get("name").and_then(Value::as_str)
                    && let Some(id) = name.strip_prefix("models/").filter(|id| !id.is_empty())
                {
                    available.insert(id.to_owned());
                }
            }
            let next = response.get("nextPageToken").and_then(Value::as_str).map(aiden_shared::js::trim);
            let next = next.filter(|token| !token.is_empty());
            match next {
                Some(token) => {
                    if !seen_page_tokens.insert(token.to_owned()) {
                        return Err(fail("Google's model endpoint repeated a pagination token."));
                    }
                    page_token = Some(token.to_owned());
                }
                None => break,
            }
        }
        let models: Vec<String> = crate::pi_remote_catalog::google_provider_models()
            .into_iter()
            .map(|model| model.id)
            .filter(|id| available.contains(id))
            .collect();
        let metadata = crate::pi_metadata::google_provider_model_metadata();
        let model_metadata = models
            .iter()
            .filter_map(|id| metadata.iter().find(|(key, _)| key == id).map(|(_, value)| (id.clone(), value.clone())))
            .collect();
        Ok(DiscoveredModels { models, model_metadata, recommended_model: None })
    }

    /// `discoverModels`.
    pub fn discover_models(
        &self,
        provider: &DiscoveryProvider,
        api_key: Option<&str>,
    ) -> Result<DiscoveredModels, DiscoveryError> {
        if provider.id == aiden_shared::google_provider::GOOGLE_PROVIDER_ID {
            return self.discover_google(provider, api_key);
        }
        let headers = discovery_headers(provider, api_key);
        let falls_back = |e: &DiscoveryError| matches!(e.status, Some(404 | 405));
        if is_lm_studio_provider_id(&provider.id) {
            match self.get(provider_endpoint(provider, "/api/v1/models")?, &headers, MODEL_DISCOVERY_TIMEOUT_MS) {
                Ok(value) => {
                    if let Some(native) = parse_lm_studio_response(&value) {
                        return Ok(native);
                    }
                }
                Err(e) if falls_back(&e) => {}
                Err(e) => return Err(e),
            }
        }
        if is_ollama_provider_id(&provider.id) {
            match self.discover_ollama_models(provider, &headers, None) {
                Ok(Some(native)) => return Ok(native),
                Ok(None) => {}
                Err(e) if falls_back(&e) => {}
                Err(e) => return Err(e),
            }
        }
        let base = provider.base_url.strip_suffix('/').unwrap_or(&provider.base_url);
        let value = self.get(format!("{base}/models"), &headers, MODEL_DISCOVERY_TIMEOUT_MS)?;
        parse_generic_response(&value).ok_or_else(|| fail("Model endpoint returned an unexpected response."))
    }

    /// `testConnection`: a connectivity and auth check.
    pub fn test_connection(
        &self,
        provider: &DiscoveryProvider,
        api_key: Option<&str>,
    ) -> Result<ConnectionTestResult, DiscoveryError> {
        let discovered = self.discover_models(provider, api_key)?;
        Ok(ConnectionTestResult { model_count: discovered.models.len(), discovered })
    }
}
