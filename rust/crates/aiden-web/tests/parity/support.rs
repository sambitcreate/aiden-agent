//! Loopback-only test servers. Nothing here touches the real network.

#![allow(dead_code, reason = "each parity module uses a different subset")]

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A request as the server saw it.
#[derive(Debug, Clone)]
pub struct RawRequest {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
}

impl RawRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }
}

/// What to do with a connection.
pub enum Reply {
    /// Write these bytes, then close.
    Bytes(Vec<u8>),
    /// Never answer; hold the socket until the client leaves.
    Hang,
    /// Write these bytes, then close after `delay` (a dropped connection).
    WriteThenClose(Vec<u8>, Duration),
    /// Write these bytes, then hold the socket open.
    WriteThenStall(Vec<u8>),
}

/// A raw HTTP/1.1 response.
pub fn http(status: u16, headers: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
    let mut out = format!("HTTP/1.1 {status} X\r\n");
    for (n, v) in headers {
        out.push_str(&format!("{n}: {v}\r\n"));
    }
    out.push_str(&format!("content-length: {}\r\nconnection: close\r\n\r\n", body.len()));
    let mut bytes = out.into_bytes();
    bytes.extend_from_slice(body);
    bytes
}

/// Response head plus one chunk of a chunked body that never finishes.
pub fn chunked_start(headers: &[(&str, &str)], chunk: &[u8]) -> Vec<u8> {
    let mut out = "HTTP/1.1 200 OK\r\n".to_owned();
    for (n, v) in headers {
        out.push_str(&format!("{n}: {v}\r\n"));
    }
    out.push_str("transfer-encoding: chunked\r\n\r\n");
    out.push_str(&format!("{:x}\r\n", chunk.len()));
    let mut bytes = out.into_bytes();
    bytes.extend_from_slice(chunk);
    bytes.extend_from_slice(b"\r\n");
    bytes
}

pub fn gzip(data: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    e.write_all(data).unwrap();
    e.finish().unwrap()
}

pub struct RawServer {
    addr: SocketAddr,
    pub connections: Arc<AtomicUsize>,
    requests: Arc<Mutex<Vec<RawRequest>>>,
}

fn read_request(stream: &mut TcpStream) -> Option<RawRequest> {
    let mut buf = Vec::new();
    let mut byte = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") {
        match stream.read(&mut byte) {
            Ok(1) => buf.push(byte[0]),
            _ => return None,
        }
        if buf.len() > 64 * 1024 {
            return None;
        }
    }
    let text = String::from_utf8_lossy(&buf).into_owned();
    let mut lines = text.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let method = first.next()?.to_owned();
    let path = first.next()?.to_owned();
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(n, v)| (n.trim().to_ascii_lowercase(), v.trim().to_owned()))
        .collect();
    Some(RawRequest { method, path, headers })
}

fn hold(stream: &mut TcpStream) {
    let mut sink = [0u8; 1024];
    while matches!(stream.read(&mut sink), Ok(n) if n > 0) {}
}

impl RawServer {
    pub fn start(handler: impl Fn(&RawRequest) -> Reply + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let connections = Arc::new(AtomicUsize::new(0));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let handler = Arc::new(handler);
        let (c, r) = (connections.clone(), requests.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                c.fetch_add(1, Ordering::SeqCst);
                let (handler, r) = (handler.clone(), r.clone());
                std::thread::spawn(move || {
                    let Some(request) = read_request(&mut stream) else { return };
                    r.lock().unwrap().push(request.clone());
                    match handler(&request) {
                        Reply::Bytes(bytes) => {
                            stream.write_all(&bytes).ok();
                            stream.flush().ok();
                        }
                        Reply::Hang => hold(&mut stream),
                        Reply::WriteThenClose(bytes, delay) => {
                            stream.write_all(&bytes).ok();
                            stream.flush().ok();
                            stream.set_read_timeout(Some(delay)).ok();
                            let mut sink = [0u8; 16];
                            let _read = stream.read(&mut sink);
                            stream.shutdown(std::net::Shutdown::Both).ok();
                        }
                        Reply::WriteThenStall(bytes) => {
                            stream.write_all(&bytes).ok();
                            stream.flush().ok();
                            hold(&mut stream);
                        }
                    }
                });
            }
        });
        Self { addr, connections, requests }
    }

    pub fn origin(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    pub fn requests(&self) -> Vec<RawRequest> {
        self.requests.lock().unwrap().clone()
    }

    pub fn hits(&self) -> usize {
        self.requests.lock().unwrap().len()
    }
}

pub fn fixture(name: &str) -> String {
    aiden_testkit::repo_file(&format!("rust/parity/fixtures/approvals-tools/{name}"))
}
