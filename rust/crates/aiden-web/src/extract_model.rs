//! Ports main/services/web-extract-models.ts and the model seam of web-extract-core.ts: the
//! extraction models `web_fetch` extract mode calls.
//!
//! Each adapter turns one request into one provider call. Clairic runs on the person's own
//! Cloudflare account at a fixed origin (`api.cloudflare.com`); keys rotate through the
//! main-owned key pool and never reach the request log, an error or the tool result.

use std::sync::Arc;
use std::time::Duration;

use aiden_json::{Object, Value};
use aiden_net_trust::{BoundedBodyError, read_bounded_body};

use crate::search::key_pool::{CooldownReason, KeyPool, KeyPoolError, KeyPoolTracker, run_with_key_pool};

/// `WebExtractErrorKind`: why extraction failed for a page (the page itself may still have loaded).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtractErrorKind {
    /// The model is not set up.
    Setup,
    /// Every saved key was rejected.
    Auth,
    /// Rate-limited or out of quota.
    Quota,
    /// No answer in time.
    Timeout,
    /// Could not be reached.
    Unavailable,
    /// An answer Aiden could not read.
    InvalidResponse,
}

impl ExtractErrorKind {
    /// The wire form (`"invalid-response"`, ...).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Setup => "setup",
            Self::Auth => "auth",
            Self::Quota => "quota",
            Self::Timeout => "timeout",
            Self::Unavailable => "unavailable",
            Self::InvalidResponse => "invalid-response",
        }
    }

    /// `WEB_EXTRACT_ERROR_MESSAGES[kind]`.
    pub fn message(self) -> &'static str {
        match self {
            Self::Setup => "the extraction model is not set up",
            Self::Auth => "the extraction model rejected every saved key",
            Self::Quota => "the extraction model is rate-limited or out of quota",
            Self::Timeout => "the extraction model did not answer in time",
            Self::Unavailable => "the extraction model could not be reached",
            Self::InvalidResponse => "the extraction model sent an answer Aiden could not read",
        }
    }

    /// `isWebExtractErrorKind`.
    pub fn parse(value: &str) -> Option<Self> {
        [Self::Setup, Self::Auth, Self::Quota, Self::Timeout, Self::Unavailable, Self::InvalidResponse]
            .into_iter()
            .find(|kind| kind.as_str() == value)
    }
}

/// Why a model call failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtractModelError {
    /// A classified extraction failure.
    Kind(ExtractErrorKind),
    /// The caller cancelled.
    Cancelled,
}

/// `WebExtractModelRequest`.
pub struct ExtractModelRequest<'a> {
    /// The page text (already cut to [`ExtractModel::max_page_chars`]).
    pub page: &'a str,
    /// The field specs as the model receives them (`{name: {type, ...}}`).
    pub fields: &'a Object,
    /// ISO date that anchors relative dates and dates without a year.
    pub reference_date: &'a str,
    /// The caller's cancellation.
    pub cancelled: &'a (dyn Fn() -> bool + Sync),
}

/// `WebExtractModelResponse`.
#[derive(Debug, Clone, PartialEq)]
pub struct ExtractModelResponse {
    /// One answer per field name (`{ value, confidence }`), as sent.
    pub answers: Value,
    /// The model read only part of the page.
    pub truncated: bool,
}

/// `WebExtractModel`: a pluggable extraction model.
pub trait ExtractModel: Send + Sync {
    /// `id`.
    fn id(&self) -> &str;
    /// Longest page text (UTF-16 units) the model accepts; longer pages are cut and say so.
    fn max_page_chars(&self) -> usize;
    /// One extraction.
    fn run(&self, request: &ExtractModelRequest<'_>) -> Result<ExtractModelResponse, ExtractModelError>;
}

/// One HTTP request an adapter sends. `Debug` never prints the authorization.
#[derive(Clone)]
pub struct ExtractHttpRequest {
    /// The fixed endpoint.
    pub url: String,
    /// `Bearer <key>`.
    pub authorization: String,
    /// The JSON body.
    pub body: String,
}

impl std::fmt::Debug for ExtractHttpRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExtractHttpRequest").field("url", &self.url).finish_non_exhaustive()
    }
}

/// The answer to one [`ExtractHttpRequest`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractHttpResponse {
    /// HTTP status.
    pub status: u16,
    /// Body bytes, at most [`CLAIRIC_MAX_RESPONSE_BYTES`] + 1.
    pub body: Vec<u8>,
}

/// Why a transport call failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtractTransportError {
    /// The deadline passed.
    Timeout,
    /// Anything else (DNS, TLS, a redirect, a reset).
    Network,
}

/// Sends one request (the fixed-origin HTTPS client by default; a fake in tests).
pub type ExtractFetch =
    Arc<dyn Fn(&ExtractHttpRequest) -> Result<ExtractHttpResponse, ExtractTransportError> + Send + Sync>;

/// `WEB_EXTRACT_TIMEOUT_MS`.
pub const WEB_EXTRACT_TIMEOUT: Duration = Duration::from_millis(30_000);
/// Clairic accepts 64k tokens; pi-web-access found 200,000 characters reliable.
pub const CLAIRIC_MAX_PAGE_CHARS: usize = 200_000;
/// `CLAIRIC_MAX_RESPONSE_BYTES`.
pub const CLAIRIC_MAX_RESPONSE_BYTES: usize = 1024 * 1024;
/// The pooled credential Clairic's keys live under.
pub const CLAIRIC_KEY_POOL_ID: &str = "cloudflare-workers-ai";
const CLAIRIC_ORIGIN: &str = "https://api.cloudflare.com";

/// The production transport: POST to the fixed endpoint, no redirects, the extraction deadline,
/// the body read up to the response bound.
pub fn https_extract_fetch() -> ExtractFetch {
    Arc::new(|request| {
        if !request.url.starts_with(CLAIRIC_ORIGIN) {
            return Err(ExtractTransportError::Network);
        }
        let config = aiden_net_trust::agent_config_for(&request.url)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_global(Some(WEB_EXTRACT_TIMEOUT))
            .build();
        let agent = ureq::Agent::new_with_config(config);
        let mut response = agent
            .post(&request.url)
            .header("Authorization", &request.authorization)
            .header("Content-Type", "application/json")
            .send(request.body.as_bytes())
            .map_err(|error| match error {
                ureq::Error::Timeout(_) => ExtractTransportError::Timeout,
                _ => ExtractTransportError::Network,
            })?;
        let status = response.status().as_u16();
        // The status decides first, so an oversized body is reported by its length.
        let body = match read_bounded_body(response.body_mut(), CLAIRIC_MAX_RESPONSE_BYTES) {
            Err(BoundedBodyError::TooLarge) => vec![0; CLAIRIC_MAX_RESPONSE_BYTES + 1],
            read => read.map_err(|_| ExtractTransportError::Network)?,
        };
        Ok(ExtractHttpResponse { status, body })
    })
}

/// `encodeURIComponent`.
fn encode_uri_component(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// What one key's attempt failed with.
enum Attempt {
    Cooldown(CooldownReason),
    Kind(ExtractErrorKind),
}

/// `createClairicExtractModel`: Cloudflare's Clairic (`@cf/cloudflare/clairic`) on the person's
/// own account. A rejected key (401/403) or a rate limit (429) cools that key down and tries the
/// next one.
pub struct ClairicModel {
    endpoint: String,
    pool: KeyPool,
    tracker: Arc<KeyPoolTracker>,
    fetch: ExtractFetch,
}

impl ClairicModel {
    /// The model for one account, pool and tracker.
    pub fn new(account_id: &str, pool: KeyPool, tracker: Arc<KeyPoolTracker>, fetch: ExtractFetch) -> Self {
        Self {
            endpoint: format!(
                "{CLAIRIC_ORIGIN}/client/v4/accounts/{}/ai/run/@cf/cloudflare/clairic",
                encode_uri_component(account_id)
            ),
            pool,
            tracker,
            fetch,
        }
    }

    fn attempt(&self, key: &str, body: &str) -> Result<ExtractModelResponse, Attempt> {
        let response = (self.fetch)(&ExtractHttpRequest {
            url: self.endpoint.clone(),
            authorization: format!("Bearer {key}"),
            body: body.to_owned(),
        })
        .map_err(|error| match error {
            ExtractTransportError::Timeout => Attempt::Kind(ExtractErrorKind::Timeout),
            ExtractTransportError::Network => Attempt::Kind(ExtractErrorKind::Unavailable),
        })?;
        match response.status {
            401 | 403 => return Err(Attempt::Cooldown(CooldownReason::Auth)),
            429 => return Err(Attempt::Cooldown(CooldownReason::Quota)),
            200..=299 => {}
            _ => return Err(Attempt::Kind(ExtractErrorKind::Unavailable)),
        }
        if response.body.len() > CLAIRIC_MAX_RESPONSE_BYTES {
            return Err(Attempt::Kind(ExtractErrorKind::InvalidResponse));
        }
        let invalid = || Attempt::Kind(ExtractErrorKind::InvalidResponse);
        let parsed = aiden_json::parse_bytes(&response.body).map_err(|_| invalid())?;
        let result =
            parsed.as_object().filter(|o| o.get("success") == Some(&Value::Bool(true))).and_then(|o| o.get("result"));
        let Some(result) = result.and_then(Value::as_object) else { return Err(invalid()) };
        let Some(answers) = result.get("answers").filter(|a| a.is_object()) else { return Err(invalid()) };
        Ok(ExtractModelResponse {
            answers: answers.clone(),
            truncated: result.get("truncated") == Some(&Value::Bool(true)),
        })
    }
}

impl ExtractModel for ClairicModel {
    fn id(&self) -> &str {
        "cloudflare-clairic"
    }

    fn max_page_chars(&self) -> usize {
        CLAIRIC_MAX_PAGE_CHARS
    }

    fn run(&self, request: &ExtractModelRequest<'_>) -> Result<ExtractModelResponse, ExtractModelError> {
        let mut body = Object::new();
        body.insert("model", Value::from("clairic"));
        body.insert("state", Value::from(request.page));
        body.insert("fields", Value::Object(request.fields.clone()));
        body.insert("reference_date", Value::from(request.reference_date));
        let body = aiden_json::to_string(&Value::Object(body));
        let outcome = run_with_key_pool(
            CLAIRIC_KEY_POOL_ID,
            &self.pool,
            &self.tracker,
            request.cancelled,
            |attempt: &Attempt| match attempt {
                Attempt::Cooldown(reason) => Some(*reason),
                Attempt::Kind(_) => None,
            },
            |key| self.attempt(key, &body),
        );
        if (request.cancelled)() {
            return Err(ExtractModelError::Cancelled);
        }
        outcome.map_err(|error| match error {
            KeyPoolError::Cancelled => ExtractModelError::Cancelled,
            KeyPoolError::Exhausted(CooldownReason::Auth)
            | KeyPoolError::Failed(Attempt::Cooldown(CooldownReason::Auth)) => {
                ExtractModelError::Kind(ExtractErrorKind::Auth)
            }
            KeyPoolError::Exhausted(CooldownReason::Quota)
            | KeyPoolError::Failed(Attempt::Cooldown(CooldownReason::Quota)) => {
                ExtractModelError::Kind(ExtractErrorKind::Quota)
            }
            KeyPoolError::Failed(Attempt::Kind(kind)) => ExtractModelError::Kind(kind),
        })
    }
}
