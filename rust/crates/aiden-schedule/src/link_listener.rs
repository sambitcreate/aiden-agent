//! The loopback listener behind a link task: `POST /hooks/tasks/<token>` on `127.0.0.1`
//! (the hook route of `main/services/aiden-remote-router.ts`).
//!
//! The order is the router's: the path, the method and the query first, then
//! [`ScheduledTaskTriggers::admit`] before one byte of a body is read (an unknown link, too many
//! calls or the wrong type costs the caller nothing more), then at most 256 KB of body counted as
//! it arrives, whatever its headers promised. Answers carry no body and say nothing about the task.

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinSet;

use crate::link_trigger::LinkAdmission;
use crate::trigger::LINK_BODY_BYTES;
use crate::triggers_runtime::ScheduledTaskTriggers;

/// Where the listener's port is kept, so a saved link still works after a restart.
pub const LINK_LISTENER_FILE: &str = "link-listener.json";

/// A request line and headers longer than this are refused (Node's `maxHeaderSize`).
const HEAD_BYTES: usize = 16 * 1024;
/// How long a caller may take to send its headers, and then its body.
const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// Connections open at once; more are closed unanswered.
const CONNECTIONS: usize = 64;
/// What is read and thrown away after an early answer, so the caller sees it instead of a reset.
const LINGER_BYTES: usize = 1024 * 1024;
const LINGER: Duration = Duration::from_secs(1);

/// The running listener. Stopping (or dropping) it frees the port and ends every open call.
pub struct LinkListener {
    port: u16,
    stop: watch::Sender<bool>,
    accepting: tokio::task::JoinHandle<()>,
}

impl LinkListener {
    /// Binds the port `state_dir` remembers, or a free one when there is none yet or another
    /// program has it now, and starts answering calls.
    pub async fn open(state_dir: &Path, triggers: Arc<ScheduledTaskTriggers>) -> io::Result<Self> {
        let file = state_dir.join(LINK_LISTENER_FILE);
        let saved = saved_port(&file);
        let kept = match saved {
            Some(port) => {
                aiden_core::spawn_lock::bind_nonblocking(("127.0.0.1", port)).and_then(TcpListener::from_std).ok()
            }
            None => None,
        };
        let listener = match kept {
            Some(listener) => listener,
            None => aiden_core::spawn_lock::bind_nonblocking(("127.0.0.1", 0)).and_then(TcpListener::from_std)?,
        };
        let port = listener.local_addr()?.port();
        if saved != Some(port) {
            save_port(&file, port)?;
        }
        let (stop, stopped) = watch::channel(false);
        let accepting = tokio::spawn(accept(listener, triggers, stopped));
        Ok(Self { port, stop, accepting })
    }

    /// `http://127.0.0.1:<port>`: what every link starts with.
    pub fn base(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// Frees the port and ends the calls still open. An accepted call's receipt is already saved.
    pub fn stop(&self) {
        self.stop.send_replace(true);
        self.accepting.abort();
    }
}

impl Drop for LinkListener {
    fn drop(&mut self) {
        self.stop();
    }
}

fn saved_port(file: &Path) -> Option<u16> {
    let value: serde_json::Value = serde_json::from_slice(&std::fs::read(file).ok()?).ok()?;
    value.get("port")?.as_u64().and_then(|port| u16::try_from(port).ok()).filter(|port| *port >= 1_024)
}

fn save_port(file: &Path, port: u16) -> io::Result<()> {
    let options = aiden_fs::WriteAtomic { mode: Some(0o600), mkdir_mode: Some(0o700), ..Default::default() };
    aiden_fs::write_file_atomic(file, format!("{{\"port\":{port}}}\n").as_bytes(), options)
        .map_err(|error| io::Error::other(error.to_string()))
}

async fn accept(listener: TcpListener, triggers: Arc<ScheduledTaskTriggers>, mut stopped: watch::Receiver<bool>) {
    // Dropped with this future, which ends every call still open.
    let mut calls = JoinSet::new();
    let slots = Arc::new(Semaphore::new(CONNECTIONS));
    loop {
        tokio::select! {
            biased;
            () = stop_asked(&mut stopped) => return,
            Some(_) = calls.join_next(), if !calls.is_empty() => {}
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    if let Ok(slot) = Arc::clone(&slots).try_acquire_owned() {
                        let triggers = Arc::clone(&triggers);
                        calls.spawn(async move {
                            let _slot = slot;
                            answer_call(stream, &triggers).await;
                        });
                    }
                }
                // Out of descriptors, say: the next call may get through.
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            },
        }
    }
}

/// Ends when a stop is asked for, or the listener itself is gone.
async fn stop_asked(stopped: &mut watch::Receiver<bool>) {
    drop(stopped.wait_for(|stopped| *stopped).await);
}

/// One connection carries one call.
async fn answer_call(stream: TcpStream, triggers: &ScheduledTaskTriggers) {
    let mut call = Call { stream, buffer: Vec::new() };
    let Some(answer) = serve(&mut call, triggers).await else { return };
    let (status, extra) = answer;
    let reason = match status {
        202 => "Accepted",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        413 => "Payload Too Large",
        415 => "Unsupported Media Type",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        _ => "",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\ncontent-length: 0\r\ncache-control: no-store\r\n{extra}connection: close\r\n\r\n"
    );
    if call.stream.write_all(head.as_bytes()).await.is_err() || call.stream.shutdown().await.is_err() {
        return;
    }
    drop(tokio::time::timeout(LINGER, call.discard(LINGER_BYTES)).await);
}

type Answer = (u16, &'static str);

/// The answer, or `None` when the caller went away before it sent its whole call.
async fn serve(call: &mut Call, triggers: &ScheduledTaskTriggers) -> Option<Answer> {
    let head = match tokio::time::timeout(READ_TIMEOUT, call.head()).await {
        Ok(Ok(head)) => head,
        Ok(Err(refused)) => return refused.answer(),
        Err(_) => return Some((408, "")),
    };
    let (path, query) = head.target.split_once('?').unwrap_or((&head.target, ""));
    let Some(token) = link_token(path) else { return Some((404, "")) };
    if head.method != "POST" {
        return Some((405, "allow: POST\r\n"));
    }
    if !query.is_empty() {
        return Some((400, ""));
    }
    let content_type = head.headers.get("content-type").map(String::as_str);
    let (admission, signature_header) = match triggers.admit(token, content_type).await {
        LinkAdmission::Status(status) => return Some((status, "")),
        LinkAdmission::Accepted { admission, signature_header } => (admission, signature_header),
    };
    let body = match tokio::time::timeout(READ_TIMEOUT, call.body(&head)).await {
        Ok(Ok(body)) => body,
        Ok(Err(Refused::TooLarge)) => return Some((triggers.too_large(token, Some(&admission)).await, "")),
        Ok(Err(refused)) => return refused.answer(),
        Err(_) => return Some((408, "")),
    };
    let signature = signature_header.and_then(|name| head.headers.get(&name)).map(String::as_str);
    Some((triggers.deliver(token, Some(&admission), content_type, signature, &body).await, ""))
}

/// `/hooks/tasks/<token>`, 20 to 100 characters of `[A-Za-z0-9_-]`.
fn link_token(path: &str) -> Option<&str> {
    let path = path.strip_prefix("/api/aiden/v1").unwrap_or(path);
    path.strip_prefix("/hooks/tasks/").filter(|token| {
        (20..=100).contains(&token.len())
            && token.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    })
}

enum Refused {
    /// The caller closed the connection, or it broke.
    Gone,
    /// Not a request this listener can frame.
    Malformed,
    HeadTooLarge,
    UnknownEncoding,
    TooLarge,
}

impl Refused {
    fn answer(self) -> Option<Answer> {
        match self {
            Self::Gone => None,
            Self::Malformed => Some((400, "")),
            Self::HeadTooLarge => Some((431, "")),
            Self::UnknownEncoding => Some((501, "")),
            Self::TooLarge => Some((413, "")),
        }
    }
}

/// How the body's end is told.
enum Framing {
    Length(u64),
    Chunked,
}

struct Head {
    method: String,
    target: String,
    headers: HashMap<String, String>,
    framing: Framing,
}

struct Call {
    stream: TcpStream,
    /// Read from the connection and not used yet.
    buffer: Vec<u8>,
}

impl Call {
    async fn fill(&mut self) -> Result<(), Refused> {
        let mut chunk = [0u8; 8 * 1024];
        match self.stream.read(&mut chunk).await {
            Ok(read) if read > 0 => {
                self.buffer.extend_from_slice(&chunk[..read]);
                Ok(())
            }
            _ => Err(Refused::Gone),
        }
    }

    /// Everything up to `end`, which is taken off the connection too.
    async fn until(&mut self, end: &[u8], limit: usize, over: Refused) -> Result<Vec<u8>, Refused> {
        let mut searched = 0;
        loop {
            let from = searched.min(self.buffer.len());
            if let Some(found) = self.buffer[from..].windows(end.len()).position(|window| window == end) {
                let at = from + found;
                if at > limit {
                    return Err(over);
                }
                let taken = self.buffer[..at].to_vec();
                self.buffer.drain(..at + end.len());
                return Ok(taken);
            }
            if self.buffer.len() > limit + end.len() {
                return Err(over);
            }
            searched = self.buffer.len().saturating_sub(end.len() - 1);
            self.fill().await?;
        }
    }

    async fn exactly(&mut self, count: usize) -> Result<Vec<u8>, Refused> {
        while self.buffer.len() < count {
            self.fill().await?;
        }
        let rest = self.buffer.split_off(count);
        Ok(std::mem::replace(&mut self.buffer, rest))
    }

    async fn discard(&mut self, limit: usize) {
        let mut chunk = [0u8; 8 * 1024];
        let mut left = limit;
        while let Ok(read) = self.stream.read(&mut chunk).await {
            if read == 0 || read >= left {
                return;
            }
            left -= read;
        }
    }

    async fn head(&mut self) -> Result<Head, Refused> {
        let bytes = self.until(b"\r\n\r\n", HEAD_BYTES, Refused::HeadTooLarge).await?;
        parse_head(&String::from_utf8_lossy(&bytes)).ok_or(Refused::Malformed)?
    }

    /// The whole body, refused as soon as more than 256 KB is promised or has arrived.
    async fn body(&mut self, head: &Head) -> Result<Vec<u8>, Refused> {
        if let Framing::Length(length) = head.framing
            && length > LINK_BODY_BYTES as u64
        {
            return Err(Refused::TooLarge);
        }
        // Only an admitted call that still holds its body back is told to send it.
        if self.buffer.is_empty()
            && head.headers.get("expect").is_some_and(|expect| expect.eq_ignore_ascii_case("100-continue"))
            && self.stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").await.is_err()
        {
            return Err(Refused::Gone);
        }
        match head.framing {
            Framing::Length(length) => self.exactly(usize::try_from(length).map_err(|_| Refused::TooLarge)?).await,
            Framing::Chunked => self.chunks().await,
        }
    }

    async fn chunks(&mut self) -> Result<Vec<u8>, Refused> {
        let mut body = Vec::new();
        loop {
            let line = self.until(b"\r\n", 1_024, Refused::Malformed).await?;
            let digits = line.split(|byte| *byte == b';').next().unwrap_or_default().trim_ascii_end();
            if digits.is_empty() || !digits.iter().all(u8::is_ascii_hexdigit) {
                return Err(Refused::Malformed);
            }
            let size = std::str::from_utf8(digits)
                .ok()
                .and_then(|digits| usize::from_str_radix(digits, 16).ok())
                .ok_or(Refused::TooLarge)?;
            if size > LINK_BODY_BYTES - body.len() {
                return Err(Refused::TooLarge);
            }
            if size == 0 {
                // Trailers, if any, up to the blank line; none of them is used.
                let mut left = HEAD_BYTES;
                loop {
                    let trailer = self.until(b"\r\n", left, Refused::HeadTooLarge).await?;
                    if trailer.is_empty() {
                        return Ok(body);
                    }
                    left = left.saturating_sub(trailer.len() + 2);
                }
            }
            body.append(&mut self.exactly(size).await?);
            if self.exactly(2).await? != b"\r\n" {
                return Err(Refused::Malformed);
            }
        }
    }
}

/// The request line and headers, or what is wrong with how they frame the body. `None` is not HTTP.
fn parse_head(text: &str) -> Option<Result<Head, Refused>> {
    let mut lines = text.split("\r\n");
    let mut request = lines.next()?.split(' ');
    let (method, target, version) = (request.next()?, request.next()?, request.next()?);
    if request.next().is_some() || method.is_empty() || !matches!(version, "HTTP/1.1" | "HTTP/1.0") {
        return None;
    }
    let mut headers: HashMap<String, String> = HashMap::new();
    for line in lines {
        let (name, value) = line.split_once(':')?;
        // A folded line or a space before the colon reads differently to different parsers.
        if name.is_empty() || !name.bytes().all(|byte| byte.is_ascii_graphic()) {
            return None;
        }
        let name = name.to_ascii_lowercase();
        let value = value.trim();
        match headers.get_mut(&name) {
            // As Node reads them: a second type is ignored, a second length is refused and any
            // other repeated header is joined.
            Some(_) if name == "content-type" => {}
            Some(_) if matches!(name.as_str(), "content-length" | "transfer-encoding") => return None,
            Some(joined) => {
                joined.push_str(", ");
                joined.push_str(value);
            }
            None => {
                headers.insert(name, value.to_owned());
            }
        }
    }
    let framing = match (headers.get("transfer-encoding"), headers.get("content-length")) {
        // Both together is how requests are smuggled past a proxy.
        (Some(_), Some(_)) => return None,
        (Some(encoding), None) if encoding.eq_ignore_ascii_case("chunked") => Framing::Chunked,
        (Some(_), None) => return Some(Err(Refused::UnknownEncoding)),
        (None, Some(length)) => {
            if length.is_empty() || !length.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            // More digits than a u64 holds is still a length, and far too large.
            Framing::Length(length.parse().unwrap_or(u64::MAX))
        }
        (None, None) => Framing::Length(0),
    };
    Some(Ok(Head { method: method.to_owned(), target: target.to_owned(), headers, framing }))
}
