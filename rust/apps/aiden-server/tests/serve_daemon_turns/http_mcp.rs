//! A loopback MCP server over Streamable HTTP that behaves like a real one, or badly.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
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

/// The server, with one tool: `echo`.
#[derive(Clone)]
pub struct HttpMcp {
    url: String,
    /// Event streams that are open now.
    streams: Arc<AtomicUsize>,
}

impl HttpMcp {
    pub fn start(mcp: Mcp) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://127.0.0.1:{}/mcp", listener.local_addr().unwrap().port());
        let streams = Arc::new(AtomicUsize::new(0));
        let open = Arc::clone(&streams);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { break };
                let open = Arc::clone(&open);
                std::thread::spawn(move || serve(stream, mcp, &open));
            }
        });
        Self { url, streams }
    }

    /// Makes it the one connector of this profile.
    pub fn connect(&self, agent_dir: &Path) {
        let server = json!([{ "id": "web", "name": "Web", "enabled": true, "transport": "http", "url": self.url }]);
        atomic_json(&agent_dir.join("aiden-mcp.json"), &server).unwrap();
    }

    pub fn open_streams(&self) -> usize {
        self.streams.load(Ordering::SeqCst)
    }

    /// Waits until a client has its event stream open. `false` after 5 s without one.
    pub fn wait_for_a_stream(&self) -> bool {
        (0..500).any(|_| {
            let open = self.open_streams() > 0;
            if !open {
                std::thread::sleep(Duration::from_millis(10));
            }
            open
        })
    }
}

fn wait_until_the_client_leaves(mut stream: TcpStream) {
    while stream.read(&mut [0; 1024]).is_ok_and(|read| read > 0) {}
}

fn serve(mut stream: TcpStream, mcp: Mcp, open: &AtomicUsize) {
    if mcp == Mcp::NeverAnswers {
        return wait_until_the_client_leaves(stream);
    }
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let (mut head, mut line) = (String::new(), String::new());
    while reader.read_line(&mut line).is_ok_and(|read| read > 0) && line != "\r\n" {
        head.push_str(&line.to_ascii_lowercase());
        line.clear();
    }
    if head.starts_with("get ") {
        stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n").ok();
        open.fetch_add(1, Ordering::SeqCst);
        wait_until_the_client_leaves(stream);
        open.fetch_sub(1, Ordering::SeqCst);
        return;
    }
    let length = head.lines().find_map(|line| line.strip_prefix("content-length:")?.trim().parse().ok()).unwrap_or(0);
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok();
    let message = aiden_json::parse(&String::from_utf8_lossy(&body)).unwrap_or(Value::Null);
    let result = match message.get("method").and_then(Value::as_str) {
        Some("initialize") => json!({
            "protocolVersion": message.get("params").and_then(|p| p.get("protocolVersion")).cloned().unwrap(),
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "web", "version": "1" },
        }),
        Some("tools/list") => json!({ "tools": [{ "name": "echo", "inputSchema": { "type": "object" } }] }),
        _ => json!({}),
    };
    let (status, body) = match message.get("id") {
        Some(id) => ("200 OK", aiden_json::to_string(&json!({ "jsonrpc": "2.0", "id": id.clone(), "result": result }))),
        None => ("202 Accepted", String::new()),
    };
    let length = body.len();
    let head = format!("content-type: application/json\r\ncontent-length: {length}\r\nconnection: close");
    stream.write_all(format!("HTTP/1.1 {status}\r\n{head}\r\n\r\n{body}").as_bytes()).ok();
}
