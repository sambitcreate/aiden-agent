//! Shared seams for the provider-adapter parity suites (`web-search-adapter-test-support.ts`).
//!
//! Nothing here touches the network: every adapter runs over [`FakeTransport`], the Rust
//! equivalent of TS's injected `fetch`.

#![allow(dead_code, reason = "each parity module uses a different subset")]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::Value;
use aiden_web::search::AdapterRequest;
use aiden_web::search::adapters::{HttpRequest, HttpResponse, HttpTransport, TransportError};
use aiden_web::search::registry::CredentialMode;

use crate::support::fixture;

pub const PRIVATE_KEY: &str = "wave1-provider-key-4e3d9c";
pub const PRIVATE_BODY: &str = "WAVE1_PRIVATE_UPSTREAM_BODY_4e3d9c";

pub fn fixture_text(name: &str) -> String {
    fixture(name)
}

pub fn fixture_json(name: &str) -> Value {
    aiden_json::parse(&fixture(name)).unwrap_or_else(|error| panic!("{name}: {error}"))
}

/// One canned reply or failure.
#[derive(Clone)]
pub enum Reply {
    Body(u16, Vec<u8>),
    Fail(TransportError),
    Hang(Duration),
}

/// A transport that records requests and answers from a canned reply.
#[derive(Clone)]
pub struct FakeTransport {
    reply: Reply,
    requests: Arc<Mutex<Vec<HttpRequest>>>,
    cancelled: Option<Arc<AtomicBool>>,
}

impl FakeTransport {
    pub fn reply(status: u16, body: &str) -> Self {
        Self::reply_bytes(status, body.as_bytes().to_vec())
    }

    pub fn reply_bytes(status: u16, body: Vec<u8>) -> Self {
        Self { reply: Reply::Body(status, body), requests: Arc::default(), cancelled: None }
    }

    pub fn fail(error: TransportError) -> Self {
        Self { reply: Reply::Fail(error), requests: Arc::default(), cancelled: None }
    }

    /// Hold the request until the flag is set, then fail with `Cancelled`.
    pub fn hang_until(flag: Arc<AtomicBool>) -> Self {
        Self { reply: Reply::Hang(Duration::from_secs(5)), requests: Arc::default(), cancelled: Some(flag) }
    }

    /// Hold the request for longer than any test deadline allows.
    pub fn hang() -> Self {
        Self { reply: Reply::Hang(Duration::from_secs(2)), requests: Arc::default(), cancelled: None }
    }

    pub fn requests(&self) -> Vec<HttpRequest> {
        self.requests.lock().unwrap().clone()
    }
}

impl HttpTransport for FakeTransport {
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, TransportError> {
        self.requests.lock().unwrap().push(request.clone());
        match &self.reply {
            Reply::Body(status, body) => Ok(HttpResponse {
                status: *status,
                body: body.clone(),
                content_type: Some("application/json".to_owned()),
            }),
            Reply::Fail(error) => Err(*error),
            Reply::Hang(limit) => {
                // Wait through a channel (the workspace forbids `Instant::now`/`thread::sleep`).
                let (_tx, rx) = std::sync::mpsc::channel::<()>();
                let polls = (limit.as_millis() / 5).max(1);
                for _ in 0..polls {
                    if self.cancelled.as_ref().is_some_and(|flag| flag.load(Ordering::SeqCst)) {
                        return Err(TransportError::Cancelled);
                    }
                    rx.recv_timeout(Duration::from_millis(5)).ok();
                }
                Err(TransportError::Timeout)
            }
        }
    }
}

/// `adapterTestSupport.createAdapterRequest`: `numResults: 2`, API-key mode.
pub fn api_key_request(query: &str) -> AdapterRequest {
    AdapterRequest {
        query: query.to_owned(),
        num_results: 2,
        credential_mode: CredentialMode::ApiKey,
        credential: Some(PRIVATE_KEY.to_owned()),
        existing_auth: None,
    }
}

/// `assertSecureRequest`: no ambient credentials, no cookie/referer/origin header, and the
/// provider body never appears in a header.
pub fn secure_headers(request: &HttpRequest) {
    for (name, value) in &request.headers {
        let lower = name.to_ascii_lowercase();
        assert!(!lower.contains("cookie"), "cookie header on {name}");
        assert!(!lower.contains("referer"), "referer header on {name}");
        assert!(!lower.contains("client"), "client header on {name}");
        assert!(!value.contains(PRIVATE_BODY), "{name} leaked the upstream body");
        assert!(!value.contains('\n') && !value.contains('\r'), "{name} carries a line break");
    }
    if let Some(body) = &request.body {
        assert!(!body.contains(PRIVATE_BODY), "the upstream body leaked into the request");
    }
}
