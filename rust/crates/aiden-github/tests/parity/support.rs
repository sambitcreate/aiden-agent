//! Shared test helpers for `aiden-github` parity tests.

#![allow(dead_code)]

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_core::Clock;
use aiden_github::api::{GitHubTransport, HttpRequest, HttpResponse, TransportError};
use aiden_github::credentials::FixedCredentials;
use serde_json::Value;

pub struct ManualClock {
    now_ms: AtomicI64,
}

impl ManualClock {
    pub fn new(start_ms: i64) -> Arc<Self> {
        Arc::new(Self { now_ms: AtomicI64::new(start_ms) })
    }

    pub fn set(&self, ms: i64) {
        self.now_ms.store(ms, Ordering::SeqCst);
    }

    pub fn advance(&self, delta_ms: i64) {
        self.now_ms.fetch_add(delta_ms, Ordering::SeqCst);
    }
}

impl Clock for ManualClock {
    fn now_ms(&self) -> i64 {
        self.now_ms.load(Ordering::SeqCst)
    }
    fn monotonic(&self) -> std::time::Duration {
        std::time::Duration::from_millis(self.now_ms.load(Ordering::SeqCst).max(0) as u64)
    }
}

#[derive(Debug, Clone)]
pub struct RecordedRequest {
    pub url: String,
    pub method: String,
    pub headers: BTreeMap<String, String>,
    pub body: Option<String>,
    pub json: Option<Value>,
}

pub type ResponderFn =
    Box<dyn Fn(&RecordedRequest, &HttpRequest) -> Result<HttpResponse, TransportError> + Send + Sync>;

pub struct RecordingTransport {
    responder: ResponderFn,
    requests: Mutex<Vec<RecordedRequest>>,
}

impl RecordingTransport {
    pub fn new(
        responder: impl Fn(&RecordedRequest, &HttpRequest) -> Result<HttpResponse, TransportError> + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self { responder: Box::new(responder), requests: Mutex::new(Vec::new()) })
    }

    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.requests.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }
}

impl GitHubTransport for RecordingTransport {
    fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        let json = request.body.as_deref().and_then(|b| serde_json::from_str::<Value>(b).ok());
        let recorded = RecordedRequest {
            url: request.url.clone(),
            method: request.method.clone(),
            headers: request.headers.clone(),
            body: request.body.clone(),
            json,
        };
        self.requests.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(recorded.clone());
        (self.responder)(&recorded, &request)
    }
}

pub fn json_response(body: Value, status: u16, headers: &[(&str, &str)]) -> Result<HttpResponse, TransportError> {
    let mut map = BTreeMap::new();
    map.insert("content-type".to_owned(), "application/json".to_owned());
    for (k, v) in headers {
        map.insert(k.to_ascii_lowercase(), (*v).to_owned());
    }
    Ok(HttpResponse { status, headers: map, body: body.to_string() })
}

pub fn fixed_creds(pairs: &[(&str, &str)]) -> Arc<FixedCredentials> {
    let map: HashMap<String, String> = pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
    Arc::new(FixedCredentials::new(map))
}

pub fn env_map(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
}
