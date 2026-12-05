//! Shared helpers for the ported tests.

use std::sync::{Arc, Mutex};

use aiden_json::Value;
use aiden_providers::http::{FetchError, FetchRequest, FetchResponse, HttpFetch};

/// Parse JSON text.
pub fn json(text: &str) -> Value {
    aiden_json::parse(text).unwrap()
}

type Handler = Box<dyn Fn(&FetchRequest) -> Result<FetchResponse, FetchError> + Send + Sync>;

/// The TS tests' `globalThis.fetch` stub: a handler plus every request it saw. No network.
#[derive(Clone)]
pub struct FakeFetch {
    handler: Arc<Mutex<Handler>>,
    /// Requests in order.
    pub requests: Arc<Mutex<Vec<FetchRequest>>>,
}

impl FakeFetch {
    /// Answers with `handler`.
    pub fn new(handler: impl Fn(&FetchRequest) -> Result<FetchResponse, FetchError> + Send + Sync + 'static) -> Self {
        Self { handler: Arc::new(Mutex::new(Box::new(handler))), requests: Arc::default() }
    }
    /// Replaces the handler.
    pub fn set(&self, handler: impl Fn(&FetchRequest) -> Result<FetchResponse, FetchError> + Send + Sync + 'static) {
        *self.handler.lock().unwrap() = Box::new(handler);
    }
    /// Requested URLs.
    pub fn urls(&self) -> Vec<String> {
        self.requests.lock().unwrap().iter().map(|r| r.url.clone()).collect()
    }
}

impl HttpFetch for FakeFetch {
    fn fetch(&self, request: &FetchRequest) -> Result<FetchResponse, FetchError> {
        self.requests.lock().unwrap().push(request.clone());
        (self.handler.lock().unwrap())(request)
    }
}

/// A discovery over `fetch` with a fixed clock.
pub fn discovery(fetch: &FakeFetch) -> aiden_providers::discovery::ModelDiscovery {
    aiden_providers::discovery::ModelDiscovery::new(Arc::new(fetch.clone()), Arc::new(aiden_testkit::FakeClock::new(0)))
}
