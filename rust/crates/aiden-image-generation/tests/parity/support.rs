//! `main/services/image-generation/test-support.ts`.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use aiden_core::SystemClock;
use aiden_image_generation::adapter_core::AdapterDeps;
use aiden_image_generation::credential_view::CredentialStore;
use aiden_image_generation::http::{FetchBody, FetchError, FetchRequest, FetchResponse, ImageFetch};
use aiden_image_generation::models::{
    AssistantImages, ImageContent, ImageModality, ImageModel, ImagesContext, ImagesOptions,
};
use aiden_json::Value;
use aiden_pi_ai::{ModelCost, StopReason};
use aiden_secrets::pi_store::{Credential, CredentialInfo, Modifier};
use aiden_secrets::{AbortSignal, SecretsError};
use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use futures_util::future::BoxFuture;

/// `pngBytes(8, 8, seed)`: a minimal valid PNG.
pub fn png(seed: u8) -> Vec<u8> {
    let chunk = |kind: &[u8; 4], data: &[u8]| {
        let length = u32::try_from(data.len()).unwrap().to_be_bytes();
        [&length, kind.as_slice(), data, &[0; 4]].concat()
    };
    let header = [0, 0, 0, 8, 0, 0, 0, 8, 8, 6, 0, 0, 0];
    [b"\x89PNG\r\n\x1a\n".as_slice(), &chunk(b"IHDR", &header), &chunk(b"IDAT", &[seed, 0]), &chunk(b"IEND", &[])]
        .concat()
}

pub fn png_base64(seed: u8) -> String {
    STANDARD.encode(png(seed))
}

pub fn png_uri(seed: u8) -> String {
    format!("data:image/png;base64,{}", png_base64(seed))
}

/// A PNG content item.
pub fn png_content(seed: u8) -> ImageContent {
    ImageContent { mime_type: "image/png".to_owned(), data: png_base64(seed) }
}

/// A PNG padded to `size` bytes.
pub fn padded_png(seed: u8, size: usize) -> ImageContent {
    let mut bytes = png(seed);
    bytes.resize(size, 0);
    ImageContent { mime_type: "image/png".to_owned(), data: STANDARD.encode(bytes) }
}

pub struct RecordedRequest {
    pub method: &'static str,
    pub url: String,
    pub headers: Vec<(&'static str, String)>,
    pub body: FetchBody,
}

impl RecordedRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(header, _)| *header == name).map(|(_, value)| value.as_str())
    }

    pub fn json(&self) -> Value {
        match &self.body {
            FetchBody::Text(text) => aiden_json::parse(text).unwrap(),
            other => panic!("not a JSON body: {other:?}"),
        }
    }

    pub fn line(&self) -> String {
        format!("{} {}", self.method, self.url)
    }
}

/// How the fake network answers.
pub enum Answer {
    Reply(FetchResponse),
    /// `throw new TypeError("fetch failed")`.
    Fail,
    /// Never answers; only the signal ends it.
    Hang,
    Later(BoxFuture<'static, FetchResponse>),
}

impl From<FetchResponse> for Answer {
    fn from(response: FetchResponse) -> Self {
        Self::Reply(response)
    }
}

type Route = Box<dyn Fn(&RecordedRequest) -> Answer + Send + Sync>;

/// A fetch double that records each request and answers from `route`.
pub struct FakeFetch {
    route: Route,
    pub requests: Mutex<Vec<Arc<RecordedRequest>>>,
}

pub fn fake_fetch<A: Into<Answer>>(route: impl Fn(&RecordedRequest) -> A + Send + Sync + 'static) -> Arc<FakeFetch> {
    Arc::new(FakeFetch { route: Box::new(move |request| route(request).into()), requests: Mutex::default() })
}

impl FakeFetch {
    pub fn requests(&self) -> Vec<Arc<RecordedRequest>> {
        self.requests.lock().unwrap().clone()
    }

    pub fn count(&self) -> usize {
        self.requests.lock().unwrap().len()
    }
}

#[async_trait]
impl ImageFetch for FakeFetch {
    async fn fetch(&self, request: FetchRequest) -> Result<FetchResponse, FetchError> {
        let FetchRequest { method, url, headers, body, signal } = request;
        let recorded = Arc::new(RecordedRequest { method, url, headers, body });
        self.requests.lock().unwrap().push(Arc::clone(&recorded));
        signal.check().map_err(|_| FetchError::Aborted)?;
        match (self.route)(&recorded) {
            Answer::Reply(response) => Ok(response),
            Answer::Fail => Err(FetchError::Network("fetch failed".to_owned())),
            Answer::Hang => std::future::pending().await,
            Answer::Later(response) => Ok(response.await),
        }
    }
}

pub fn json_status(value: &Value, status: u16) -> FetchResponse {
    let headers = vec![("content-type".to_owned(), "application/json".to_owned())];
    FetchResponse::from_bytes(status, headers, aiden_json::to_string(value).into_bytes())
}

pub fn json(value: &Value) -> FetchResponse {
    json_status(value, 200)
}

pub fn empty(status: u16) -> FetchResponse {
    json_status(&aiden_json::json!({}), status)
}

pub fn bytes(value: Vec<u8>) -> FetchResponse {
    FetchResponse::from_bytes(200, vec![("content-type".to_owned(), "image/png".to_owned())], value)
}

pub fn adapter_deps(fetch: &Arc<FakeFetch>) -> AdapterDeps {
    AdapterDeps {
        fetch: Arc::clone(fetch) as Arc<dyn ImageFetch>,
        clock: Arc::new(SystemClock::default()),
        poll_interval_ms: Some(1),
    }
}

pub fn image_model(provider: &str, id: &str, api: &str, input: &[ImageModality]) -> ImageModel {
    ImageModel {
        id: id.to_owned(),
        name: id.to_owned(),
        api: api.to_owned(),
        provider: provider.to_owned(),
        base_url: "https://example.invalid".to_owned(),
        input: input.to_vec(),
        output: vec![ImageModality::Image],
        cost: ModelCost::default(),
        max_images_per_request: None,
    }
}

pub const TEXT_AND_IMAGE: [ImageModality; 2] = [ImageModality::Text, ImageModality::Image];

pub fn context(prompt: &str, references: &[&ImageContent]) -> ImagesContext {
    ImagesContext::new(prompt, references.iter().map(|image| (*image).clone()))
}

pub fn with_key(key: &str) -> ImagesOptions {
    ImagesOptions { api_key: Some(key.to_owned()), ..ImagesOptions::default() }
}

pub fn message(result: &AssistantImages) -> &str {
    result.error_message.as_deref().unwrap_or_default()
}

#[track_caller]
pub fn assert_stopped(result: &AssistantImages) {
    assert_eq!(result.stop_reason, StopReason::Stop, "{}", message(result));
}

/// The first fragment of `secret` at least 4 characters long that `text` contains.
pub fn secret_fragment_in<'a>(text: &str, secret: &'a str) -> Option<&'a str> {
    (0..=secret.len() - 4).map(|start| &secret[start..start + 4]).find(|fragment| text.contains(fragment))
}

/// Padding lengths that put a secret across every plausible truncation boundary.
pub fn straddling_pads(secret_length: usize) -> std::ops::RangeInclusive<usize> {
    (200 - secret_length)..=520
}

pub fn api_key(key: &str) -> Credential {
    aiden_json::json!({ "type": "api_key", "key": key }).as_object().unwrap().clone()
}

/// `MemoryCredentialStore`.
#[derive(Default)]
pub struct MemoryCredentialStore {
    pub entries: Mutex<BTreeMap<String, Credential>>,
    pub touched: Mutex<Vec<String>>,
}

impl MemoryCredentialStore {
    pub fn new<'a>(initial: impl IntoIterator<Item = (&'a str, &'a str)>) -> Arc<Self> {
        let entries = initial.into_iter().map(|(id, key)| (id.to_owned(), api_key(key))).collect();
        Arc::new(Self { entries: Mutex::new(entries), touched: Mutex::default() })
    }

    pub fn entry(&self, id: &str) -> Option<Credential> {
        self.entries.lock().unwrap().get(id).cloned()
    }

    fn touch(&self, id: &str) {
        self.touched.lock().unwrap().push(id.to_owned());
    }
}

impl CredentialStore for MemoryCredentialStore {
    fn read(&self, id: &str, _signal: Option<&AbortSignal>) -> Result<Option<Credential>, SecretsError> {
        self.touch(id);
        Ok(self.entry(id))
    }

    fn list(&self, _signal: Option<&AbortSignal>) -> Result<Vec<CredentialInfo>, SecretsError> {
        let entries = self.entries.lock().unwrap();
        Ok(entries
            .iter()
            .map(|(id, credential)| CredentialInfo {
                provider_id: id.clone(),
                credential_type: credential.get("type").and_then(Value::as_str).unwrap().to_owned(),
            })
            .collect())
    }

    fn modify(
        &self,
        id: &str,
        modifier: Modifier,
        _signal: Option<&AbortSignal>,
    ) -> Result<Option<Credential>, SecretsError> {
        self.touch(id);
        if let Some(next) = modifier(self.entry(id))? {
            self.entries.lock().unwrap().insert(id.to_owned(), next);
        }
        Ok(self.entry(id))
    }

    fn delete(&self, id: &str, _signal: Option<&AbortSignal>) -> Result<(), SecretsError> {
        self.touch(id);
        self.entries.lock().unwrap().remove(id);
        Ok(())
    }
}
