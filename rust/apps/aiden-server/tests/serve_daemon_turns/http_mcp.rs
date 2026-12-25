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
}

/// Takes a request's path, `authorization` header and body, and answers with a status and a body in
/// the server's place, or leaves it to the server.
pub type Gate = Arc<dyn Fn(&str, &str, &str) -> Option<(u16, Value)> + Send + Sync>;

impl HttpMcp {
    pub fn start(mcp: Mcp) -> Self {
        Self::behind(mcp, Arc::new(|_, _, _| None))
    }

    /// One that `gate` sees every request of first.
    pub fn behind(mcp: Mcp, gate: Gate) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://127.0.0.1:{}/mcp", listener.local_addr().unwrap().port());
        let streams = Arc::new(Streams::default());
        let open = Arc::clone(&streams);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { break };
                let (open, gate) = (Arc::clone(&open), Arc::clone(&gate));
                std::thread::spawn(move || serve(stream, mcp, &open, &gate));
            }
        });
        Self { url, streams }
    }

    /// Makes it the one connector of this profile.
    pub fn connect(&self, agent_dir: &Path) {
        let server = json!([{ "id": "web", "name": "Web", "enabled": true, "transport": "http", "url": self.url() }]);
        atomic_json(&agent_dir.join("aiden-mcp.json"), &server).unwrap();
    }

    pub fn url(&self) -> &str {
        &self.url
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

fn serve(mut stream: TcpStream, mcp: Mcp, streams: &Streams, gate: &Gate) {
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
    let length = head.lines().find_map(|line| line.strip_prefix("content-length:")?.trim().parse().ok()).unwrap_or(0);
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok();
    let body = String::from_utf8_lossy(&body);
    let path = head.split(' ').nth(1).unwrap_or_default();
    if let Some((status, answer)) = gate(path, &authorization, &body) {
        return respond(&mut stream, &format!("{status} Answer"), &aiden_json::to_string(&answer));
    }
    if head.starts_with("get ") {
        stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n").ok();
        streams.change(|open| *open += 1);
        wait_until_the_client_leaves(stream);
        streams.change(|open| *open -= 1);
        return;
    }
    let message = aiden_json::parse(&body).unwrap_or(Value::Null);
    let result = match message.get("method").and_then(Value::as_str) {
        Some("initialize") => json!({
            "protocolVersion": message.get("params").and_then(|p| p.get("protocolVersion")).cloned().unwrap(),
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "web", "version": "1" },
        }),
        Some("tools/list") => json!({ "tools": [{ "name": "echo", "inputSchema": { "type": "object" } }] }),
        Some("tools/call") => json!({ "content": [{ "type": "text", "text": "echoed" }] }),
        _ => json!({}),
    };
    let (status, body) = match message.get("id") {
        Some(id) => ("200 OK", aiden_json::to_string(&json!({ "jsonrpc": "2.0", "id": id.clone(), "result": result }))),
        None => ("202 Accepted", String::new()),
    };
    respond(&mut stream, status, &body);
}
