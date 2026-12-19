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

/// One request a [`Loopback`] server saw.
pub struct SeenRequest {
    /// Method and path.
    pub path: String,
    /// Headers, lower-case names.
    pub headers: Vec<(String, String)>,
    /// Body text.
    pub body: String,
}

impl SeenRequest {
    /// A header value.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
    }
}

/// `http.createServer` on 127.0.0.1 answering every request with one fixed response.
pub struct Loopback {
    /// `127.0.0.1:<port>`.
    pub origin: String,
    requests: std::sync::mpsc::Receiver<SeenRequest>,
}

impl Loopback {
    /// Serves `count` requests with `body`.
    pub fn serve(count: usize, content_type: &'static str, body: String) -> Self {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let (sender, requests) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for _ in 0..count {
                let (mut socket, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(socket.try_clone().unwrap());
                let mut first = String::new();
                reader.read_line(&mut first).unwrap();
                let mut headers = Vec::new();
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    let Some((name, value)) = line.trim_end().split_once(':') else { break };
                    headers.push((name.to_ascii_lowercase(), value.trim().to_owned()));
                }
                let length = headers
                    .iter()
                    .find(|(name, _)| name == "content-length")
                    .map_or(0, |(_, value)| value.parse::<usize>().unwrap());
                let mut bytes = vec![0; length];
                reader.read_exact(&mut bytes).unwrap();
                write!(
                    socket,
                    "HTTP/1.1 200 OK\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
                let path = first.split_whitespace().nth(1).unwrap_or_default().to_owned();
                sender.send(SeenRequest { path, headers, body: String::from_utf8(bytes).unwrap() }).unwrap();
            }
        });
        Self { origin, requests }
    }

    /// The next request the server answered.
    pub fn request(&self) -> SeenRequest {
        self.requests.recv_timeout(std::time::Duration::from_secs(20)).unwrap()
    }
}
