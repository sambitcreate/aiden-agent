//! A loopback MCP server over Streamable HTTP that behaves like a real one, or badly.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use aiden_json::{Value, json};
use aiden_server::daemon_turns::atomic_json;

/// How it treats its clients.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mcp {
    /// Answers, and keeps the event stream open without sending anything, as such servers do.
    KeepsItsStreamOpen,
    /// Takes the connection and never says a word.
    NeverAnswers,
}

#[derive(Default)]
struct Streams {
    open: Mutex<usize>,
    changed: Condvar,
}

impl Streams {
    fn change(&self, by: impl FnOnce(&mut usize)) {
        by(&mut self.open.lock().unwrap());
        self.changed.notify_all();
    }
}

/// The server, with one tool: `echo`.
#[derive(Clone)]
pub struct HttpMcp {
    url: String,
    /// Event streams that are open now.
    streams: Arc<Streams>,
    asked: Arc<Asked>,
}

/// What clients sent, and which tokens it takes.
#[derive(Default)]
pub struct Asked {
    /// The path and `authorization` header of each request that got past the sign-in check.
    calls: Mutex<Vec<String>>,
    /// The tokens it takes; every request passes while there are none.
    tokens: Mutex<Vec<String>>,
    /// Each refresh token presented to `/token`.
    refreshes: Mutex<Vec<String>>,
    /// What `/token` answers: a status and a body.
    renewal: Mutex<Option<(u16, Value)>>,
}

impl HttpMcp {
    pub fn start(mcp: Mcp) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://127.0.0.1:{}/mcp", listener.local_addr().unwrap().port());
        let streams = Arc::new(Streams::default());
        let open = Arc::clone(&streams);
        let asked = Arc::new(Asked::default());
        let log = Arc::clone(&asked);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { break };
                let (open, log) = (Arc::clone(&open), Arc::clone(&log));
                std::thread::spawn(move || serve(stream, mcp, &open, &log));
            }
        });
        Self { url, streams, asked }
    }

    /// Makes it the one connector of this profile.
    pub fn connect(&self, agent_dir: &Path) {
        let server = json!([{ "id": "web", "name": "Web", "enabled": true, "transport": "http", "url": self.url }]);
        atomic_json(&agent_dir.join("aiden-mcp.json"), &server).unwrap();
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    /// The path and `authorization` header of each `tools/call` it ran.
    pub fn calls(&self) -> Vec<String> {
        self.asked.calls.lock().unwrap().clone()
    }

    /// Takes only these access tokens from now on.
    pub fn accept(&self, tokens: &[&str]) {
        *self.asked.tokens.lock().unwrap() = tokens.iter().map(|token| format!("Bearer {token}")).collect();
    }

    /// What its authorization server answers to a refresh.
    pub fn renews_with(&self, status: u16, body: Value) {
        *self.asked.renewal.lock().unwrap() = Some((status, body));
    }

    /// Each refresh token its authorization server was shown.
    pub fn refreshes(&self) -> Vec<String> {
        self.asked.refreshes.lock().unwrap().clone()
    }

    pub fn open_streams(&self) -> usize {
        *self.streams.open.lock().unwrap()
    }

    /// Waits until a client has its event stream open. `false` after 5 s without one.
    pub fn wait_for_a_stream(&self) -> bool {
        let open = self.streams.open.lock().unwrap();
        let none = |open: &mut usize| *open == 0;
        !self.streams.changed.wait_timeout_while(open, Duration::from_secs(5), none).unwrap().1.timed_out()
    }
}

fn wait_until_the_client_leaves(mut stream: TcpStream) {
    while stream.read(&mut [0; 1024]).is_ok_and(|read| read > 0) {}
}

fn respond(stream: &mut TcpStream, status: &str, body: &str) {
    let length = body.len();
    let head = format!("content-type: application/json\r\ncontent-length: {length}\r\nconnection: close");
    stream.write_all(format!("HTTP/1.1 {status}\r\n{head}\r\n\r\n{body}").as_bytes()).ok();
}

fn serve(mut stream: TcpStream, mcp: Mcp, streams: &Streams, asked: &Asked) {
    if mcp == Mcp::NeverAnswers {
        return wait_until_the_client_leaves(stream);
    }
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let (mut head, mut line) = (String::new(), String::new());
    let mut authorization = String::new();
    while reader.read_line(&mut line).is_ok_and(|read| read > 0) && line != "\r\n" {
        head.push_str(&line.to_ascii_lowercase());
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("authorization")
        {
            authorization = value.trim().to_owned();
        }
        line.clear();
    }
    let path = head.split(' ').nth(1).unwrap_or_default().to_owned();
    let tokens = asked.tokens.lock().unwrap().clone();
    let refused = path != "/token" && !tokens.is_empty() && !tokens.contains(&authorization);
    if head.starts_with("get ") && !refused {
        stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n").ok();
        streams.change(|open| *open += 1);
        wait_until_the_client_leaves(stream);
        streams.change(|open| *open -= 1);
        return;
    }
    let length = head.lines().find_map(|line| line.strip_prefix("content-length:")?.trim().parse().ok()).unwrap_or(0);
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok();
    if path == "/token" {
        let form = url::form_urlencoded::parse(&body).into_owned();
        let token = form.into_iter().find(|(name, _)| name == "refresh_token").map(|(_, token)| token);
        asked.refreshes.lock().unwrap().push(token.unwrap_or_default());
        let (status, answer) = asked.renewal.lock().unwrap().clone().unwrap_or((500, json!({})));
        return respond(&mut stream, &format!("{status} Answer"), &aiden_json::to_string(&answer));
    }
    if refused {
        return respond(&mut stream, "401 Unauthorized", "{}");
    }
    let message = aiden_json::parse(&String::from_utf8_lossy(&body)).unwrap_or(Value::Null);
    let result = match message.get("method").and_then(Value::as_str) {
        Some("initialize") => json!({
            "protocolVersion": message.get("params").and_then(|p| p.get("protocolVersion")).cloned().unwrap(),
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "web", "version": "1" },
        }),
        Some("tools/list") => json!({ "tools": [{ "name": "echo", "inputSchema": { "type": "object" } }] }),
        Some("tools/call") => {
            asked.calls.lock().unwrap().push(format!("{path} {authorization}").trim().to_owned());
            json!({ "content": [{ "type": "text", "text": "echoed" }] })
        }
        _ => json!({}),
    };
    let (status, body) = match message.get("id") {
        Some(id) => ("200 OK", aiden_json::to_string(&json!({ "jsonrpc": "2.0", "id": id.clone(), "result": result }))),
        None => ("202 Accepted", String::new()),
    };
    respond(&mut stream, status, &body);
}
