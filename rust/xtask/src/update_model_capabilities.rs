//! The models.dev release refresh (port of `scripts/update-model-capabilities.mjs`).
//!
//! `cargo xtask catalog update` fetches the fixed models.dev endpoint with no credentials and
//! writes the validated snapshot atomically. A deadline, a malformed payload or a failed rename
//! all leave the prior snapshot untouched. Tests inject the fetch; only the explicit command
//! opens a connection.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use serde_json::Value;

use crate::model_snapshot::{
    MAX_MODELS_DEV_SNAPSHOT_BYTES, serialize_models_dev_snapshot, validate_models_dev_snapshot, write_file_atomically,
};

/// The only endpoint the release refresh reads.
pub const MODELS_DEV_ENDPOINT: &str = "https://models.dev/api.json";
/// How long the release refresh waits before giving up.
pub const DEFAULT_TIMEOUT_MS: u64 = 30_000;
/// The deadline error the command reports.
pub const DEADLINE_ERROR: &str = "models.dev did not respond before the release refresh deadline.";

/// A cancellation signal handed to the fetch, so a deadline can stop an in-flight read.
#[derive(Debug, Clone, Default)]
pub struct AbortSignal {
    aborted: Arc<AtomicBool>,
}

impl AbortSignal {
    /// A fresh, un-aborted signal.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Mark the request cancelled (idempotent).
    pub fn abort(&self) {
        self.aborted.store(true, Ordering::SeqCst);
    }

    /// Whether the request was cancelled.
    #[must_use]
    pub fn is_aborted(&self) -> bool {
        self.aborted.load(Ordering::SeqCst)
    }
}

/// Redirect policy for the fixed endpoint: never follow one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Redirect {
    /// Refuse a redirect.
    Error,
}

/// Credential policy: never send cookies or HTTP credentials.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Credentials {
    /// Omit credentials.
    Omit,
}

/// Referrer policy: never send a referrer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReferrerPolicy {
    /// No referrer.
    NoReferrer,
}

/// One request the refresh makes.
#[derive(Debug, Clone)]
pub struct FetchRequest {
    /// `GET`.
    pub method: &'static str,
    /// The fixed endpoint.
    pub url: String,
    /// Headers in insertion order.
    pub headers: Vec<(String, String)>,
    /// Redirect policy.
    pub redirect: Redirect,
    /// Credential policy.
    pub credentials: Credentials,
    /// Referrer policy.
    pub referrer_policy: ReferrerPolicy,
    /// The request's cancellation signal.
    pub signal: AbortSignal,
}

impl FetchRequest {
    fn models_dev(signal: AbortSignal) -> Self {
        Self {
            method: "GET",
            url: MODELS_DEV_ENDPOINT.to_owned(),
            headers: vec![("accept".to_owned(), "application/json".to_owned())],
            redirect: Redirect::Error,
            credentials: Credentials::Omit,
            referrer_policy: ReferrerPolicy::NoReferrer,
            signal,
        }
    }
}

/// One response.
#[derive(Debug, Clone, Default)]
pub struct FetchResponse {
    /// HTTP status.
    pub status: u16,
    /// HTTP reason phrase.
    pub status_text: String,
    /// Headers (lower-case names).
    pub headers: Vec<(String, String)>,
    /// Body bytes.
    pub body: Vec<u8>,
}

impl FetchResponse {
    /// A successful response carrying `body`.
    #[must_use]
    pub fn ok(body: impl Into<Vec<u8>>) -> Self {
        Self { status: 200, status_text: "OK".to_owned(), headers: Vec::new(), body: body.into() }
    }

    /// A header value, case-insensitively.
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str())
    }

    fn is_ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

/// Why a fetch failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchError {
    /// The body exceeded the configured limit.
    TooLarge,
    /// The transport timed out.
    Timeout,
    /// Anything else (DNS, TLS, reset).
    Transport(String),
}

/// The fetch seam: production uses [`UreqFetch`], tests a fake. Nothing here runs on its own.
pub trait Fetch: Send + Sync {
    /// Send one request.
    ///
    /// # Errors
    /// The transport failure.
    fn fetch(&self, request: &FetchRequest) -> Result<FetchResponse, FetchError>;
}

/// The release refresh's HTTP client: no redirects, bounded body, the app's trust store.
#[derive(Debug, Default, Clone, Copy)]
pub struct UreqFetch;

impl Fetch for UreqFetch {
    fn fetch(&self, request: &FetchRequest) -> Result<FetchResponse, FetchError> {
        let agent: ureq::Agent = aiden_net_trust::agent_config_for(&request.url)
            .http_status_as_error(false)
            .max_redirects(0)
            .timeout_global(Some(Duration::from_millis(DEFAULT_TIMEOUT_MS)))
            .build()
            .into();
        let mut builder = agent.get(&request.url);
        for (name, value) in &request.headers {
            builder = builder.header(name.as_str(), value.as_str());
        }
        let mut response = builder.call().map_err(map_ureq_error)?;
        let status = response.status().as_u16();
        let status_text = response.status().canonical_reason().unwrap_or("").to_owned();
        let headers = response
            .headers()
            .iter()
            .filter_map(|(name, value)| {
                value.to_str().ok().map(|value| (name.as_str().to_ascii_lowercase(), value.to_owned()))
            })
            .collect();
        let body = response
            .body_mut()
            .with_config()
            .limit(MAX_MODELS_DEV_SNAPSHOT_BYTES as u64)
            .read_to_vec()
            .map_err(map_ureq_error)?;
        Ok(FetchResponse { status, status_text, headers, body })
    }
}

fn map_ureq_error(error: ureq::Error) -> FetchError {
    match error {
        ureq::Error::Timeout(_) => FetchError::Timeout,
        ureq::Error::BodyExceedsLimit(_) => FetchError::TooLarge,
        other => FetchError::Transport(other.to_string()),
    }
}

/// One bounded body plus the status check.
fn decode_body(response: &FetchResponse) -> Result<String, String> {
    if let Some(declared) = response.header("content-length")
        && let Ok(length) = declared.parse::<f64>()
        && length.is_finite()
        && length > MAX_MODELS_DEV_SNAPSHOT_BYTES as f64
    {
        return Err("models.dev returned more data than the release refresh can safely process.".to_owned());
    }
    if response.body.len() > MAX_MODELS_DEV_SNAPSHOT_BYTES {
        return Err("models.dev returned more data than the release refresh can safely process.".to_owned());
    }
    let body = String::from_utf8_lossy(&response.body).into_owned();
    if !response.is_ok() {
        let detail = if body.is_empty() {
            String::new()
        } else {
            let clipped: String = body.chars().take(240).collect();
            format!(" — {clipped}")
        };
        return Err(format!("models.dev request failed: {} {}{detail}", response.status, response.status_text));
    }
    Ok(body)
}

/// Fetch and validate the snapshot, giving up after `timeout_ms`.
///
/// The fetch runs on its own thread so a transport that ignores the signal can never hold the
/// release refresh past its deadline.
fn fetch_models_dev(fetch: Arc<dyn Fetch>, timeout_ms: u64) -> Result<Value, String> {
    if timeout_ms == 0 {
        return Err("models.dev refresh timeout must be positive.".to_owned());
    }
    let signal = AbortSignal::new();
    let request = FetchRequest::models_dev(signal.clone());
    let (sender, receiver) = mpsc::channel::<Result<Value, String>>();
    std::thread::spawn(move || {
        let result = fetch.fetch(&request).map_err(|error| match error {
            FetchError::TooLarge => {
                "models.dev returned more data than the release refresh can safely process.".to_owned()
            }
            FetchError::Timeout => DEADLINE_ERROR.to_owned(),
            FetchError::Transport(message) => message,
        });
        let result = result.and_then(|response| {
            let body = decode_body(&response)?;
            let payload: Value =
                serde_json::from_str(&body).map_err(|_| "models.dev returned malformed JSON.".to_owned())?;
            validate_models_dev_snapshot(&payload).cloned()
        });
        // A closed receiver means the deadline already fired; the result is dropped.
        drop(sender.send(result));
    });
    match receiver.recv_timeout(Duration::from_millis(timeout_ms)) {
        Ok(result) => result,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            signal.abort();
            Err(DEADLINE_ERROR.to_owned())
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => Err(DEADLINE_ERROR.to_owned()),
    }
}

/// Write a validated snapshot to `destination`, bounded by `maximum_bytes` of pretty JSON.
///
/// # Errors
/// A serialization over the limit, or the write failure.
pub fn write_snapshot(snapshot: &Value, destination: &Path, maximum_bytes: usize) -> Result<(), String> {
    let serialized = serialize_models_dev_snapshot(snapshot, maximum_bytes)?;
    write_file_atomically(&serialized, destination)
}

/// What a refresh operates on.
pub struct UpdateOptions {
    /// Where the snapshot is written.
    pub destination: PathBuf,
    /// The injected fetch.
    pub fetch: Arc<dyn Fetch>,
    /// The deadline.
    pub timeout_ms: u64,
    /// The diagnostic sink. A panic here cannot fail an already committed refresh.
    pub log: Box<dyn Fn(&str) + Send + Sync>,
}

impl UpdateOptions {
    /// A refresh of `destination` through `fetch`, with the release deadline and console logging.
    #[must_use]
    pub fn new(fetch: Arc<dyn Fetch>, destination: PathBuf) -> Self {
        Self { destination, fetch, timeout_ms: DEFAULT_TIMEOUT_MS, log: Box::new(|message| println!("{message}")) }
    }
}

/// The packaged snapshot location under a repository root.
#[must_use]
pub fn default_destination(repo_root: &Path) -> PathBuf {
    repo_root.join("resources").join("model-capabilities.json")
}

/// Fetch, validate, write, then report the provider count.
///
/// # Errors
/// The fetch, validation or write error; the prior snapshot stays in place.
pub fn update_model_capabilities(options: &UpdateOptions) -> Result<Value, String> {
    let snapshot = fetch_models_dev(options.fetch.clone(), options.timeout_ms)?;
    write_snapshot(&snapshot, &options.destination, MAX_MODELS_DEV_SNAPSHOT_BYTES)?;
    let providers = snapshot.as_object().map_or(0, serde_json::Map::len);
    let message = format!("Updated models.dev capability snapshot for {providers} providers.");
    let log = &options.log;
    // A diagnostic failure cannot turn an already committed snapshot into a failed refresh.
    drop(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| log(&message))));
    Ok(snapshot)
}
