//! Direct GitHub REST/GraphQL transport for the main process.
//!
//! Port of `main/services/github/github-api.ts`.

use std::any::Any;
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use aiden_core::{Clock, SystemClock};
use aiden_net_trust::{BoundedBodyError, read_bounded_body_until};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc2822;

use crate::chat_pull_requests::normalize_github_host;
use crate::credentials::{
    GitHubCredential, GitHubCredentialMissingReason, GitHubCredentialProvider, GitHubCredentialResult,
};
use crate::usage_ledger::{GitHubOutcomeKind, GitHubRequestKind};

pub const GITHUB_API_VERSION: &str = "2022-11-28";
const DEFAULT_TIMEOUT_MS: u64 = 30_000;
const DEFAULT_MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
const DEFAULT_CONCURRENCY: usize = 8;
const DEFAULT_INTERACTIVE_RESERVE: usize = 2;
const MAX_MESSAGE_CHARS: usize = 600;

type AbortListeners = Arc<Mutex<Vec<Box<dyn FnOnce() + Send>>>>;

/// Lightweight cancellation token mirroring `AbortSignal`.
#[derive(Clone, Default)]
pub struct CancelToken {
    aborted: Arc<AtomicBool>,
    listeners: AbortListeners,
}

impl std::fmt::Debug for CancelToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CancelToken").field("aborted", &self.is_aborted()).finish()
    }
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn abort(&self) {
        if !self.aborted.swap(true, Ordering::SeqCst) {
            let listeners = {
                let mut guard = self.listeners.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                std::mem::take(&mut *guard)
            };
            for listener in listeners {
                listener();
            }
        }
    }

    pub fn is_aborted(&self) -> bool {
        self.aborted.load(Ordering::SeqCst)
    }

    pub fn on_abort(&self, cb: impl FnOnce() + Send + 'static) {
        if self.is_aborted() {
            cb();
            return;
        }
        let mut guard = self.listeners.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.is_aborted() {
            drop(guard);
            cb();
        } else {
            guard.push(Box::new(cb));
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitHubGraphQlFieldError {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub r#type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<Vec<Value>>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum GitHubApiResult {
    Ok { data: Value, status: u16, etag: Option<String>, errors: Option<Vec<GitHubGraphQlFieldError>> },
    NotModified { etag: Option<String> },
    RateLimited { retry_at: Option<i64>, message: String, sent: bool },
    Unauthorized { message: String },
    NotFound { message: String, data: Option<Value>, errors: Option<Vec<GitHubGraphQlFieldError>> },
    Failed { status: Option<u16>, message: String },
    Unavailable { reason: GitHubCredentialMissingReason, message: String },
}

impl GitHubApiResult {
    pub fn kind(&self) -> GitHubOutcomeKind {
        match self {
            Self::Ok { .. } => GitHubOutcomeKind::Ok,
            Self::NotModified { .. } => GitHubOutcomeKind::NotModified,
            Self::RateLimited { .. } => GitHubOutcomeKind::RateLimited,
            Self::Unauthorized { .. } => GitHubOutcomeKind::Unauthorized,
            Self::NotFound { .. } => GitHubOutcomeKind::NotFound,
            Self::Failed { .. } => GitHubOutcomeKind::Failed,
            Self::Unavailable { .. } => GitHubOutcomeKind::Unavailable,
        }
    }

    pub fn kind_str(&self) -> &'static str {
        match self {
            Self::Ok { .. } => "ok",
            Self::NotModified { .. } => "not-modified",
            Self::RateLimited { .. } => "rate-limited",
            Self::Unauthorized { .. } => "unauthorized",
            Self::NotFound { .. } => "not-found",
            Self::Failed { .. } => "failed",
            Self::Unavailable { .. } => "unavailable",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GitHubApiError {
    #[error("The operation was aborted")]
    Aborted,
    #[error("{0}")]
    InvalidRequest(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitHubApiEndpoints {
    pub rest: String,
    pub graphql: String,
}

/// API roots: `github.com`, `*.ghe.com` data residency, and GHES.
pub fn github_api_endpoints(host: &str) -> GitHubApiEndpoints {
    if host == "github.com" {
        return GitHubApiEndpoints {
            rest: "https://api.github.com".to_owned(),
            graphql: "https://api.github.com/graphql".to_owned(),
        };
    }
    if host.ends_with(".ghe.com") {
        return GitHubApiEndpoints {
            rest: format!("https://api.{host}"),
            graphql: format!("https://api.{host}/graphql"),
        };
    }
    GitHubApiEndpoints { rest: format!("https://{host}/api/v3"), graphql: format!("https://{host}/api/graphql") }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RateLimitHeaders {
    pub limit: Option<i64>,
    pub remaining: Option<i64>,
    /// Epoch ms of the window reset.
    pub reset_at: Option<i64>,
    pub retry_after_ms: Option<i64>,
    pub resource: Option<String>,
}

fn header_get<'a>(headers: &'a BTreeMap<String, String>, name: &str) -> Option<&'a str> {
    let lower = name.to_ascii_lowercase();
    headers.iter().find(|(k, _)| k.to_ascii_lowercase() == lower).map(|(_, v)| v.as_str())
}

fn header_i64(headers: &BTreeMap<String, String>, name: &str) -> Option<i64> {
    let raw = header_get(headers, name)?.trim();
    if raw.is_empty() {
        return None;
    }
    raw.parse::<f64>().ok().filter(|v| v.is_finite()).map(|v| v as i64)
}

fn parse_http_date_ms(raw: &str) -> Option<i64> {
    // RFC 2822 / IMF-fixdate (e.g. "Wed, 07 Oct 2026 20:02:00 GMT")
    let normalized = raw.replace("GMT", "+0000").replace("UTC", "+0000");
    let dt = OffsetDateTime::parse(&normalized, &Rfc2822).ok()?;
    Some((dt.unix_timestamp_nanos() / 1_000_000) as i64)
}

pub fn read_rate_limit_headers(headers: &BTreeMap<String, String>, now_ms: i64) -> RateLimitHeaders {
    let mut result = RateLimitHeaders {
        limit: header_i64(headers, "x-ratelimit-limit"),
        remaining: header_i64(headers, "x-ratelimit-remaining"),
        reset_at: header_i64(headers, "x-ratelimit-reset").map(|s| s * 1_000),
        retry_after_ms: None,
        resource: header_get(headers, "x-ratelimit-resource").filter(|s| !s.is_empty()).map(str::to_owned),
    };
    if let Some(retry_after) = header_get(headers, "retry-after").map(str::trim).filter(|s| !s.is_empty()) {
        if let Ok(seconds) = retry_after.parse::<f64>()
            && seconds.is_finite()
            && seconds >= 0.0
        {
            result.retry_after_ms = Some((seconds * 1_000.0) as i64);
        } else if let Some(date_ms) = parse_http_date_ms(retry_after) {
            result.retry_after_ms = Some((date_ms - now_ms).max(0));
        }
    }
    result
}

pub fn retry_at_from(headers: &RateLimitHeaders, now_ms: i64) -> Option<i64> {
    if let Some(ms) = headers.retry_after_ms {
        return Some(now_ms + ms);
    }
    if headers.remaining == Some(0)
        && let Some(reset_at) = headers.reset_at
        && reset_at > now_ms
    {
        return Some(reset_at);
    }
    None
}

fn bounded_message_str(value: &str) -> Option<String> {
    let mut out = String::with_capacity(value.len());
    let mut prev_ctrl = false;
    for ch in value.chars() {
        if ch.is_control() {
            if !prev_ctrl {
                out.push(' ');
                prev_ctrl = true;
            }
        } else {
            out.push(ch);
            prev_ctrl = false;
        }
    }
    let trimmed = out.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.chars().take(MAX_MESSAGE_CHARS).collect())
}

fn is_rate_limit_message(text: &str) -> bool {
    Regex::new(r"(?i)(?:secondary )?rate limit|abuse detection").map(|re| re.is_match(text)).unwrap_or(false)
}

fn is_untyped_quota_message(text: &str) -> bool {
    Regex::new(r"(?i)rate limit (?:already )?exceeded").map(|re| re.is_match(text)).unwrap_or(false)
}

/// Outbound HTTP request handed to [`GitHubTransport`].
#[derive(Debug, Clone)]
pub struct HttpRequest {
    pub url: String,
    pub method: String,
    pub headers: BTreeMap<String, String>,
    pub body: Option<String>,
    pub timeout_ms: u64,
    pub max_response_bytes: usize,
    pub cancel: Option<CancelToken>,
}

/// Raw HTTP response returned by [`GitHubTransport`].
#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransportError {
    Aborted,
    Timeout,
    ResponseTooLarge,
    Network(String),
}

pub trait GitHubTransport: Send + Sync {
    fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError>;
}

/// Whether `error` is the time limit [`UreqTransport`] set: ureq hands its own error on inside an I/O one.
fn is_time_limit(error: &std::io::Error) -> bool {
    let inner = error.get_ref().and_then(|inner| inner.downcast_ref::<ureq::Error>());
    matches!(inner, Some(ureq::Error::Timeout(_))) || error.kind() == std::io::ErrorKind::TimedOut
}

/// Default production transport built on `ureq` + `aiden_net_trust`.
pub struct UreqTransport;

impl GitHubTransport for UreqTransport {
    fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        if request.cancel.as_ref().is_some_and(CancelToken::is_aborted) {
            return Err(TransportError::Aborted);
        }
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_millis(request.timeout_ms)))
            .http_status_as_error(false)
            .build();
        let agent: ureq::Agent = config.into();
        let mut response = match request.method.as_str() {
            "GET" => {
                let mut req = agent.get(&request.url);
                for (k, v) in &request.headers {
                    req = req.header(k, v);
                }
                req.call()
            }
            "POST" => {
                let mut req = agent.post(&request.url);
                for (k, v) in &request.headers {
                    req = req.header(k, v);
                }
                req.send(request.body.as_deref().unwrap_or(""))
            }
            "PATCH" => {
                let mut req = agent.patch(&request.url);
                for (k, v) in &request.headers {
                    req = req.header(k, v);
                }
                req.send(request.body.as_deref().unwrap_or(""))
            }
            "PUT" => {
                let mut req = agent.put(&request.url);
                for (k, v) in &request.headers {
                    req = req.header(k, v);
                }
                req.send(request.body.as_deref().unwrap_or(""))
            }
            "DELETE" => {
                let mut req = agent.delete(&request.url);
                for (k, v) in &request.headers {
                    req = req.header(k, v);
                }
                req.call()
            }
            other => return Err(TransportError::Network(format!("Unsupported HTTP method {other}"))),
        }
        .map_err(|e| match e {
            ureq::Error::Timeout(_) => TransportError::Timeout,
            other => TransportError::Network(other.to_string()),
        })?;

        let status = response.status().as_u16();
        let mut headers = BTreeMap::new();
        for (name, value) in response.headers() {
            if let Ok(val) = value.to_str() {
                headers.insert(name.as_str().to_ascii_lowercase(), val.to_owned());
            }
        }
        let stopped = || request.cancel.as_ref().is_some_and(CancelToken::is_aborted);
        let body = read_bounded_body_until(response.body_mut(), request.max_response_bytes, &stopped);
        let body = body.map_err(|e| match e {
            BoundedBodyError::TooLarge => TransportError::ResponseTooLarge,
            BoundedBodyError::Stopped => TransportError::Aborted,
            // The time limit is for the whole answer: it may begin and then stall.
            BoundedBodyError::Read(error) if is_time_limit(&error) => TransportError::Timeout,
            BoundedBodyError::Read(error) => TransportError::Network(error.to_string()),
        })?;
        Ok(HttpResponse { status, headers, body: String::from_utf8_lossy(&body).into_owned() })
    }
}

/// Observation handed to [`GitHubRequestGate::settle`].
#[derive(Debug, Clone)]
pub struct GitHubRequestObservation {
    pub scope: String,
    pub host: String,
    pub operation: String,
    pub kind: GitHubRequestKind,
    pub interactive: bool,
    pub status: Option<u16>,
    pub outcome: GitHubOutcomeKind,
    pub retry_at: Option<i64>,
    pub headers: Option<RateLimitHeaders>,
}

pub type GateTicketBox = Box<dyn Any + Send>;

pub enum GitHubAdmission {
    Ok(Option<GateTicketBox>),
    Refused(GitHubApiResult),
}

pub struct GitHubAdmissionRequest<'a> {
    pub scope: &'a str,
    pub host: &'a str,
    pub operation: &'a str,
    pub kind: GitHubRequestKind,
    pub interactive: bool,
    pub query: Option<&'a str>,
}

pub trait GitHubRequestGate: Send + Sync {
    fn prepare_query(&self, query: &str) -> String {
        query.to_owned()
    }
    fn admit(&self, request: &GitHubAdmissionRequest<'_>) -> GitHubAdmission;
    fn settle(&self, observation: &GitHubRequestObservation, ticket: Option<GateTicketBox>, body: Option<&Value>);
    fn cancel(&self, _ticket: Option<GateTicketBox>) {}
}

// ---------------------------------------------------------------------------
// 2-tier Semaphore (interactive headroom + priority)
// ---------------------------------------------------------------------------

struct Waiter {
    id: u64,
    granted: bool,
    aborted: bool,
}

struct SemaphoreState {
    active_total: usize,
    active_background: usize,
    next_id: u64,
    interactive_waiters: VecDeque<Arc<(Mutex<Waiter>, Condvar)>>,
    background_waiters: VecDeque<Arc<(Mutex<Waiter>, Condvar)>>,
}

struct Semaphore {
    limit: usize,
    background_limit: usize,
    state: Mutex<SemaphoreState>,
}

struct SemaphorePermit {
    sem: Arc<Semaphore>,
    interactive: bool,
}

impl Drop for SemaphorePermit {
    fn drop(&mut self) {
        self.sem.release(self.interactive);
    }
}

impl Semaphore {
    fn new(limit: usize, background_limit: usize) -> Arc<Self> {
        let limit = limit.max(1);
        let background_limit = background_limit.clamp(1, limit);
        Arc::new(Self {
            limit,
            background_limit,
            state: Mutex::new(SemaphoreState {
                active_total: 0,
                active_background: 0,
                next_id: 1,
                interactive_waiters: VecDeque::new(),
                background_waiters: VecDeque::new(),
            }),
        })
    }

    fn acquire(
        self: &Arc<Self>,
        cancel: Option<&CancelToken>,
        interactive: bool,
    ) -> Result<SemaphorePermit, GitHubApiError> {
        if cancel.is_some_and(CancelToken::is_aborted) {
            return Err(GitHubApiError::Aborted);
        }
        let waiter = {
            let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let can_acquire = if interactive {
                st.active_total < self.limit
            } else {
                st.active_total < self.limit && st.active_background < self.background_limit
            };
            if can_acquire {
                st.active_total += 1;
                if !interactive {
                    st.active_background += 1;
                }
                return Ok(SemaphorePermit { sem: Arc::clone(self), interactive });
            }
            let id = st.next_id;
            st.next_id += 1;
            let entry = Arc::new((Mutex::new(Waiter { id, granted: false, aborted: false }), Condvar::new()));
            if interactive {
                st.interactive_waiters.push_back(Arc::clone(&entry));
            } else {
                st.background_waiters.push_back(Arc::clone(&entry));
            }
            entry
        };

        if let Some(tok) = cancel {
            let waiter_cb = Arc::clone(&waiter);
            let sem_cb = Arc::clone(self);
            tok.on_abort(move || {
                let id = {
                    let (lock, cvar) = &*waiter_cb;
                    let mut w = lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    if w.granted {
                        return;
                    }
                    w.aborted = true;
                    cvar.notify_all();
                    w.id
                };
                let mut st = sem_cb.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                let queue = if interactive { &mut st.interactive_waiters } else { &mut st.background_waiters };
                queue.retain(|e| e.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).id != id);
            });
        }

        let (lock, cvar) = &*waiter;
        let mut w = lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        while !w.granted && !w.aborted {
            w = cvar.wait(w).unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        if w.granted {
            Ok(SemaphorePermit { sem: Arc::clone(self), interactive })
        } else {
            Err(GitHubApiError::Aborted)
        }
    }

    fn release(&self, interactive: bool) {
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        st.active_total = st.active_total.saturating_sub(1);
        if !interactive {
            st.active_background = st.active_background.saturating_sub(1);
        }
        while st.active_total < self.limit {
            if let Some(next) = st.interactive_waiters.pop_front() {
                let (lock, cvar) = &*next;
                let mut w = lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if w.aborted {
                    continue;
                }
                w.granted = true;
                st.active_total += 1;
                cvar.notify_all();
                break;
            }
            if st.active_background < self.background_limit
                && let Some(next) = st.background_waiters.pop_front()
            {
                let (lock, cvar) = &*next;
                let mut w = lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if w.aborted {
                    continue;
                }
                w.granted = true;
                st.active_total += 1;
                st.active_background += 1;
                cvar.notify_all();
                break;
            }
            break;
        }
    }
}

// ---------------------------------------------------------------------------
// Requests & Client
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct GitHubRestRequest {
    pub host: String,
    pub operation: String,
    pub method: String,
    pub path: String,
    pub body: Option<Value>,
    pub accept: Option<String>,
    pub if_none_match: Option<String>,
    pub text: bool,
    pub interactive: bool,
    pub cancel: Option<CancelToken>,
    pub timeout_ms: Option<u64>,
}

impl GitHubRestRequest {
    pub fn get(host: impl Into<String>, operation: impl Into<String>, path: impl Into<String>) -> Self {
        Self {
            host: host.into(),
            operation: operation.into(),
            method: "GET".to_owned(),
            path: path.into(),
            body: None,
            accept: None,
            if_none_match: None,
            text: false,
            interactive: false,
            cancel: None,
            timeout_ms: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct GitHubGraphQlRequest {
    pub host: String,
    pub operation: String,
    pub query: String,
    pub variables: Option<Value>,
    pub interactive: bool,
    pub cancel: Option<CancelToken>,
    pub timeout_ms: Option<u64>,
}

impl GitHubGraphQlRequest {
    pub fn new(host: impl Into<String>, operation: impl Into<String>, query: impl Into<String>) -> Self {
        Self {
            host: host.into(),
            operation: operation.into(),
            query: query.into(),
            variables: None,
            interactive: false,
            cancel: None,
            timeout_ms: None,
        }
    }
}

pub struct GitHubApiOptions {
    pub credentials: Arc<dyn GitHubCredentialProvider>,
    pub gate: Option<Arc<dyn GitHubRequestGate>>,
    pub transport: Option<Arc<dyn GitHubTransport>>,
    pub clock: Option<Arc<dyn Clock>>,
    pub concurrency: Option<usize>,
    pub background_concurrency: Option<usize>,
    pub timeout_ms: Option<u64>,
    pub max_response_bytes: Option<usize>,
    pub user_agent: Option<String>,
}

pub struct GitHubApi {
    credentials: Arc<dyn GitHubCredentialProvider>,
    gate: Option<Arc<dyn GitHubRequestGate>>,
    transport: Arc<dyn GitHubTransport>,
    clock: Arc<dyn Clock>,
    semaphore: Arc<Semaphore>,
    timeout_ms: u64,
    max_response_bytes: usize,
    user_agent: String,
}

impl GitHubApi {
    pub fn new(options: GitHubApiOptions) -> Self {
        let concurrency = options.concurrency.unwrap_or(DEFAULT_CONCURRENCY).max(1);
        let default_reserve = DEFAULT_INTERACTIVE_RESERVE.min(concurrency / 2);
        let bg =
            options.background_concurrency.unwrap_or(concurrency.saturating_sub(default_reserve)).clamp(1, concurrency);
        Self {
            credentials: options.credentials,
            gate: options.gate,
            transport: options.transport.unwrap_or_else(|| Arc::new(UreqTransport)),
            clock: options.clock.unwrap_or_else(|| Arc::new(SystemClock::new())),
            semaphore: Semaphore::new(concurrency, bg),
            timeout_ms: options.timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS),
            max_response_bytes: options.max_response_bytes.unwrap_or(DEFAULT_MAX_RESPONSE_BYTES),
            user_agent: options.user_agent.unwrap_or_else(|| "aiden-agent".to_owned()),
        }
    }

    pub fn rest(&self, request: GitHubRestRequest) -> Result<GitHubApiResult, GitHubApiError> {
        let host = require_host(&request.host)?;
        let path = &request.path;
        if !path.starts_with('/')
            || path.starts_with("//")
            || path.contains("://")
            || path.split('/').any(|seg| seg == "..")
        {
            return Err(GitHubApiError::InvalidRequest("GitHub REST paths must be relative to the API root.".into()));
        }
        let credential = match self.credential(&host) {
            Ok(c) => c,
            Err(res) => return Ok(res),
        };
        let mut headers = BTreeMap::new();
        headers.insert(
            "Accept".to_owned(),
            request.accept.clone().unwrap_or_else(|| "application/vnd.github+json".to_owned()),
        );
        if let Some(etag) = &request.if_none_match {
            headers.insert("If-None-Match".to_owned(), etag.clone());
        }
        let body = request.body.as_ref().map(|v| v.to_string());
        if body.is_some() {
            headers.insert("Content-Type".to_owned(), "application/json".to_owned());
        }
        let url = format!("{}{}", github_api_endpoints(&host).rest, path);
        let method = if request.method.is_empty() { "GET".to_owned() } else { request.method.clone() };
        self.exchange(
            &host,
            &request.operation,
            GitHubRequestKind::Rest,
            request.interactive,
            None,
            request.cancel.as_ref(),
            request.timeout_ms,
            &credential,
            url,
            method,
            headers,
            body,
            |outcome| self.classify_rest(outcome, &request),
        )
    }

    pub fn graphql(&self, request: GitHubGraphQlRequest) -> Result<GitHubApiResult, GitHubApiError> {
        let host = require_host(&request.host)?;
        let credential = match self.credential(&host) {
            Ok(c) => c,
            Err(res) => return Ok(res),
        };
        let prepared_query = match &self.gate {
            Some(gate) => gate.prepare_query(&request.query),
            None => request.query.clone(),
        };
        let payload = match &request.variables {
            Some(vars) => json!({ "query": prepared_query, "variables": vars }),
            None => json!({ "query": prepared_query }),
        };
        let mut headers = BTreeMap::new();
        headers.insert("Accept".to_owned(), "application/vnd.github+json".to_owned());
        headers.insert("Content-Type".to_owned(), "application/json".to_owned());
        let url = github_api_endpoints(&host).graphql;
        self.exchange(
            &host,
            &request.operation,
            GitHubRequestKind::GraphQl,
            request.interactive,
            Some(&request.query),
            request.cancel.as_ref(),
            request.timeout_ms,
            &credential,
            url,
            "POST".to_owned(),
            headers,
            Some(payload.to_string()),
            |outcome| self.classify_graphql(outcome),
        )
    }

    fn credential(&self, host: &str) -> Result<GitHubCredential, GitHubApiResult> {
        match self.credentials.resolve(host) {
            GitHubCredentialResult::Ok(cred) => {
                if cred.host != host {
                    return Err(GitHubApiResult::Unavailable {
                        reason: GitHubCredentialMissingReason::Unauthenticated,
                        message: "The GitHub credential belongs to another host.".to_owned(),
                    });
                }
                Ok(cred)
            }
            GitHubCredentialResult::Missing(missing) => {
                Err(GitHubApiResult::Unavailable { reason: missing.reason, message: missing.message })
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn exchange(
        &self,
        host: &str,
        operation: &str,
        kind: GitHubRequestKind,
        interactive: bool,
        raw_query: Option<&str>,
        cancel: Option<&CancelToken>,
        timeout_override: Option<u64>,
        credential: &GitHubCredential,
        url: String,
        method: String,
        mut headers: BTreeMap<String, String>,
        body: Option<String>,
        classify: impl FnOnce(&HttpResponse) -> GitHubApiResult,
    ) -> Result<GitHubApiResult, GitHubApiError> {
        if cancel.is_some_and(CancelToken::is_aborted) {
            return Err(GitHubApiError::Aborted);
        }
        let scope = credential.fingerprint.clone();
        let ticket = if let Some(gate) = &self.gate {
            match gate.admit(&GitHubAdmissionRequest {
                scope: &scope,
                host,
                operation,
                kind,
                interactive,
                query: raw_query,
            }) {
                GitHubAdmission::Ok(ticket) => ticket,
                GitHubAdmission::Refused(res) => return Ok(res),
            }
        } else {
            None
        };

        let _permit = match self.semaphore.acquire(cancel, interactive) {
            Ok(p) => p,
            Err(e) => {
                if let Some(gate) = &self.gate {
                    gate.cancel(ticket);
                }
                return Err(e);
            }
        };

        if cancel.is_some_and(CancelToken::is_aborted) {
            if let Some(gate) = &self.gate {
                gate.cancel(ticket);
            }
            return Err(GitHubApiError::Aborted);
        }

        let timeout_ms = timeout_override.unwrap_or(self.timeout_ms);
        headers.insert("Authorization".to_owned(), format!("Bearer {}", credential.token));
        headers.insert("User-Agent".to_owned(), self.user_agent.clone());
        headers.insert("X-GitHub-Api-Version".to_owned(), GITHUB_API_VERSION.to_owned());

        let send_res = self.transport.send(HttpRequest {
            url,
            method,
            headers,
            body,
            timeout_ms,
            max_response_bytes: self.max_response_bytes,
            cancel: cancel.cloned(),
        });

        let observe = |result: GitHubApiResult,
                       outcome: Option<&HttpResponse>,
                       parsed: Option<&Value>,
                       ticket: Option<GateTicketBox>|
         -> GitHubApiResult {
            if let Some(gate) = &self.gate {
                let retry_at = match &result {
                    GitHubApiResult::RateLimited { retry_at, .. } => *retry_at,
                    _ => None,
                };
                gate.settle(
                    &GitHubRequestObservation {
                        scope: scope.clone(),
                        host: host.to_owned(),
                        operation: operation.to_owned(),
                        kind,
                        interactive,
                        status: outcome.map(|o| o.status),
                        outcome: result.kind(),
                        retry_at,
                        headers: outcome.map(|o| read_rate_limit_headers(&o.headers, self.clock.now_ms())),
                    },
                    ticket,
                    parsed,
                );
            }
            result
        };

        match send_res {
            Ok(response) => {
                let result = classify(&response);
                if matches!(result, GitHubApiResult::Unauthorized { .. }) {
                    self.credentials.invalidate(host, Some(&credential.fingerprint));
                }
                let parsed_for_gate = if kind == GitHubRequestKind::GraphQl {
                    serde_json::from_str::<Value>(&response.body).ok()
                } else {
                    None
                };
                Ok(observe(result, Some(&response), parsed_for_gate.as_ref(), ticket))
            }
            Err(TransportError::Aborted) => {
                if cancel.is_some_and(CancelToken::is_aborted) {
                    if let Some(gate) = &self.gate {
                        gate.cancel(ticket);
                    }
                    return Err(GitHubApiError::Aborted);
                }
                let secs = ((timeout_ms as f64) / 1000.0).round().max(1.0) as u64;
                Ok(observe(
                    GitHubApiResult::Failed {
                        status: None,
                        message: format!("GitHub did not answer within {secs} seconds."),
                    },
                    None,
                    None,
                    ticket,
                ))
            }
            Err(TransportError::ResponseTooLarge) => Ok(observe(
                GitHubApiResult::Failed {
                    status: None,
                    message: "GitHub returned a response larger than Aiden accepts.".to_owned(),
                },
                None,
                None,
                ticket,
            )),
            Err(TransportError::Timeout) => {
                let secs = ((timeout_ms as f64) / 1000.0).round().max(1.0) as u64;
                Ok(observe(
                    GitHubApiResult::Failed {
                        status: None,
                        message: format!("GitHub did not answer within {secs} seconds."),
                    },
                    None,
                    None,
                    ticket,
                ))
            }
            Err(TransportError::Network(_)) => Ok(observe(
                GitHubApiResult::Failed {
                    status: None,
                    message: "Aiden could not reach GitHub. Check the network connection.".to_owned(),
                },
                None,
                None,
                ticket,
            )),
        }
    }

    fn classify_rest(&self, outcome: &HttpResponse, request: &GitHubRestRequest) -> GitHubApiResult {
        let etag = header_get(&outcome.headers, "etag").map(str::to_owned);
        if outcome.status == 304 && request.if_none_match.is_some() {
            return GitHubApiResult::NotModified { etag };
        }
        let parsed = serde_json::from_str::<Value>(&outcome.body).ok();
        let message = parsed
            .as_ref()
            .and_then(|v| v.as_object())
            .and_then(|o| o.get("message"))
            .and_then(Value::as_str)
            .and_then(bounded_message_str);
        if let Some(rate) =
            self.rate_limited(outcome.status, &outcome.headers, message.as_deref().unwrap_or(&outcome.body))
        {
            return rate;
        }
        if outcome.status == 401 {
            return GitHubApiResult::Unauthorized {
                message: message.unwrap_or_else(|| "GitHub rejected the saved credential.".to_owned()),
            };
        }
        if outcome.status == 404 {
            return GitHubApiResult::NotFound {
                message: message.unwrap_or_else(|| "GitHub could not find that resource.".to_owned()),
                data: None,
                errors: None,
            };
        }
        if (200..300).contains(&outcome.status) {
            let as_text = request.text || request.accept.as_deref().is_some_and(|a| a.contains("diff"));
            let data = if as_text { Value::String(outcome.body.clone()) } else { parsed.unwrap_or(Value::Null) };
            return GitHubApiResult::Ok { data, status: outcome.status, etag, errors: None };
        }
        GitHubApiResult::Failed {
            status: Some(outcome.status),
            message: message.unwrap_or_else(|| format!("GitHub answered with HTTP {}.", outcome.status)),
        }
    }

    fn classify_graphql(&self, outcome: &HttpResponse) -> GitHubApiResult {
        let parsed = serde_json::from_str::<Value>(&outcome.body).ok();
        let errors_raw: Vec<&serde_json::Map<String, Value>> = parsed
            .as_ref()
            .and_then(|v| v.get("errors"))
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(Value::as_object).collect())
            .unwrap_or_default();
        let first_message = errors_raw
            .iter()
            .filter_map(|e| e.get("message").and_then(Value::as_str).and_then(bounded_message_str))
            .next()
            .or_else(|| {
                parsed.as_ref().and_then(|v| v.get("message")).and_then(Value::as_str).and_then(bounded_message_str)
            });

        if let Some(rate) =
            self.rate_limited(outcome.status, &outcome.headers, first_message.as_deref().unwrap_or(&outcome.body))
        {
            return rate;
        }
        if outcome.status == 401 {
            return GitHubApiResult::Unauthorized {
                message: first_message.unwrap_or_else(|| "GitHub rejected the saved credential.".to_owned()),
            };
        }
        if !(200..300).contains(&outcome.status) {
            return GitHubApiResult::Failed {
                status: Some(outcome.status),
                message: first_message.unwrap_or_else(|| format!("GitHub answered with HTTP {}.", outcome.status)),
            };
        }

        let data = parsed.as_ref().and_then(|v| v.get("data")).filter(|v| !v.is_null()).cloned();
        if !errors_raw.is_empty() {
            let limited_headers = read_rate_limit_headers(&outcome.headers, self.clock.now_ms());
            let is_rate_limited =
                errors_raw.iter().any(|e| e.get("type").and_then(Value::as_str) == Some("RATE_LIMITED"))
                    || limited_headers.remaining == Some(0)
                    || errors_raw
                        .iter()
                        .any(|e| e.get("message").and_then(Value::as_str).is_some_and(is_untyped_quota_message));
            if is_rate_limited {
                return self.rate_limited_result(&limited_headers, first_message.as_deref());
            }
            let field_errors: Vec<GitHubGraphQlFieldError> = errors_raw
                .iter()
                .map(|e| GitHubGraphQlFieldError {
                    r#type: e.get("type").and_then(Value::as_str).map(str::to_owned),
                    message: e.get("message").and_then(Value::as_str).and_then(bounded_message_str),
                    path: e
                        .get("path")
                        .and_then(Value::as_array)
                        .map(|arr| arr.iter().filter(|p| p.is_string() || p.is_number()).cloned().collect()),
                })
                .collect();
            if errors_raw.iter().all(|e| e.get("type").and_then(Value::as_str) == Some("NOT_FOUND")) {
                return GitHubApiResult::NotFound {
                    message: first_message.unwrap_or_else(|| "GitHub could not find that resource.".to_owned()),
                    data,
                    errors: Some(field_errors),
                };
            }
            if let Some(d) = data
                && field_errors.iter().all(|e| e.path.as_ref().is_some_and(|p| !p.is_empty()))
            {
                return GitHubApiResult::Ok { data: d, status: outcome.status, etag: None, errors: Some(field_errors) };
            }
            return GitHubApiResult::Failed {
                status: Some(outcome.status),
                message: first_message.unwrap_or_else(|| "GitHub returned a GraphQL error.".to_owned()),
            };
        }

        let Some(d) = data else {
            return GitHubApiResult::Failed {
                status: Some(outcome.status),
                message: "GitHub returned an empty GraphQL response.".to_owned(),
            };
        };
        GitHubApiResult::Ok { data: d, status: outcome.status, etag: None, errors: None }
    }

    fn rate_limited(&self, status: u16, headers: &BTreeMap<String, String>, body: &str) -> Option<GitHubApiResult> {
        let limits = read_rate_limit_headers(headers, self.clock.now_ms());
        let limited = status == 429
            || (status == 403
                && (limits.remaining == Some(0) || limits.retry_after_ms.is_some() || is_rate_limit_message(body)));
        limited.then(|| self.rate_limited_result(&limits, bounded_message_str(body).as_deref()))
    }

    fn rate_limited_result(&self, limits: &RateLimitHeaders, message: Option<&str>) -> GitHubApiResult {
        let retry_at = retry_at_from(limits, self.clock.now_ms());
        let msg = match message {
            Some(m) if is_rate_limit_message(m) => m.to_owned(),
            _ => "GitHub's API rate limit was reached.".to_owned(),
        };
        GitHubApiResult::RateLimited { retry_at, message: msg, sent: true }
    }
}

fn require_host(value: &str) -> Result<String, GitHubApiError> {
    normalize_github_host(value).ok_or_else(|| GitHubApiError::InvalidRequest("The GitHub host is invalid.".into()))
}

#[allow(dead_code)]
fn _assert_send_sync() {
    fn assert_ss<T: Send + Sync>() {}
    assert_ss::<GitHubApi>();
}
