//! Loopback OpenRouter that serves image generation only (port of `tests/e2e/fake-openrouter.ts`).

use std::io::{self, Read as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use aiden_json::{Value, json, to_string};

use crate::http::{read_request, write_response};

/// How often a held request looks whether Aiden closed its connection.
const HELD_CHECK: Duration = Duration::from_millis(10);

fn crc32(bytes: &[u8]) -> u32 {
    let crc = bytes.iter().fold(u32::MAX, |crc, byte| {
        (0..8).fold(crc ^ u32::from(*byte), |crc, _| if crc & 1 == 1 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 })
    });
    !crc
}

fn png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let body = [kind.as_slice(), data].concat();
    out.extend_from_slice(&body);
    out.extend_from_slice(&crc32(&body).to_be_bytes());
}

/// A real 1×1 RGB PNG whose colour comes from `seed`, so Aiden's output validation and the studio
/// asset store accept it, and each request's image is a different asset a test can tell apart.
fn png_for(seed: usize) -> Vec<u8> {
    let part = |factor: usize| (seed * factor) as u8;
    // The filter byte, then the pixel, as one stored deflate block.
    let pixel = [0, part(37), part(91), part(53)];
    let (a, b) = pixel.iter().fold((1_u32, 0_u32), |(a, b), byte| {
        let a = (a + u32::from(*byte)) % 65_521;
        (a, (b + a) % 65_521)
    });
    let mut data = vec![0x78, 0x01, 0x01, 4, 0, !4, 0xFF];
    data.extend_from_slice(&pixel);
    data.extend_from_slice(&((b << 16) | a).to_be_bytes());
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png_chunk(&mut png, b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0, 0, 0]);
    png_chunk(&mut png, b"IDAT", &data);
    png_chunk(&mut png, b"IEND", &[]);
    png
}

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let group = (0..3).fold(0_u32, |group, at| (group << 8) | u32::from(chunk.get(at).copied().unwrap_or(0)));
        for at in 0..4 {
            let index = (group >> (18 - 6 * at)) as usize & 63;
            out.push(if at > chunk.len() { '=' } else { char::from(ALPHABET[index]) });
        }
    }
    out
}

/// One image request, as it arrived.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageRequest {
    /// The model.
    pub model: String,
    /// Its text parts, joined.
    pub prompt: String,
    /// How many images it carried.
    pub references: usize,
}

#[derive(Default)]
struct State {
    image_requests: Vec<ImageRequest>,
    other_requests: Vec<String>,
    holding: bool,
    failures: usize,
    aborted: usize,
    closing: bool,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The fake. Everything but image generation is answered 503 and recorded.
pub struct FakeOpenRouter {
    addr: SocketAddr,
    shared: Arc<Shared>,
    accept: Option<JoinHandle<()>>,
}

impl FakeOpenRouter {
    /// Starts on `127.0.0.1:0`.
    pub fn start() -> io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let addr = listener.local_addr()?;
        let shared = Arc::<Shared>::default();
        let accepting = Arc::clone(&shared);
        let accept = std::thread::Builder::new().name("aiden-fake-openrouter".into()).spawn(move || {
            for stream in listener.incoming() {
                if accepting.lock().closing {
                    break;
                }
                let Ok(stream) = stream else { continue };
                let shared = Arc::clone(&accepting);
                // A connection whose thread fails to spawn, or that breaks, is only dropped.
                drop(std::thread::Builder::new().spawn(move || drop(serve(&shared, &stream))));
            }
        })?;
        Ok(Self { addr, shared, accept: Some(accept) })
    }

    /// `http://127.0.0.1:<port>`.
    pub fn origin(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// Every image request so far.
    pub fn image_requests(&self) -> Vec<ImageRequest> {
        self.shared.lock().image_requests.clone()
    }

    /// Everything else that was asked for.
    pub fn other_requests(&self) -> Vec<String> {
        self.shared.lock().other_requests.clone()
    }

    /// Held image requests whose connection Aiden closed before the fake answered (Stop or quit).
    pub fn aborted_requests(&self) -> usize {
        self.shared.lock().aborted
    }

    /// Image requests wait for [`Self::release`].
    pub fn hold(&self) {
        self.shared.lock().holding = true;
    }

    /// Answers what is held, and whatever comes next at once.
    pub fn release(&self) {
        self.shared.lock().holding = false;
        self.shared.changed.notify_all();
    }

    /// The next image request answers 500 once. It is still recorded.
    pub fn fail_next(&self) {
        self.shared.lock().failures += 1;
    }
}

impl Drop for FakeOpenRouter {
    fn drop(&mut self) {
        self.shared.lock().closing = true;
        self.shared.changed.notify_all();
        // Wakes the accept loop so it sees the flag.
        drop(TcpStream::connect(self.addr));
        if let Some(accept) = self.accept.take() {
            drop(accept.join());
        }
    }
}

fn respond(mut stream: &TcpStream, status: u16, body: &Value) -> io::Result<()> {
    let headers = [("content-type".to_owned(), "application/json".to_owned())];
    write_response(&mut stream, status, &headers, to_string(body).as_bytes())
}

fn refuse(stream: &TcpStream, status: u16, message: &str) -> io::Result<()> {
    respond(stream, status, &json!({ "error": { "message": message } }))
}

fn image_request(body: &Value) -> Option<ImageRequest> {
    let model = body.get("model")?.as_str()?.to_owned();
    let content = body.get("messages")?.as_array()?.first()?.get("content")?.as_array()?;
    let of =
        |kind: &'static str| content.iter().filter(move |part| part.get("type").and_then(Value::as_str) == Some(kind));
    let prompt = of("text").filter_map(|part| part.get("text")?.as_str()).collect();
    Some(ImageRequest { model, prompt, references: of("image_url").count() })
}

fn closed_by_peer(mut stream: &TcpStream) -> bool {
    match stream.read(&mut [0]) {
        Ok(read) => read == 0,
        Err(error) => !matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut),
    }
}

/// Waits while the fake holds its answers. False when the connection went first.
fn held(shared: &Shared, stream: &TcpStream) -> io::Result<bool> {
    stream.set_read_timeout(Some(Duration::from_millis(1)))?;
    let mut state = shared.lock();
    while state.holding && !state.closing {
        drop(state);
        if closed_by_peer(stream) {
            shared.lock().aborted += 1;
            return Ok(false);
        }
        state = shared.lock();
        if state.holding && !state.closing {
            state = shared.changed.wait_timeout(state, HELD_CHECK).unwrap_or_else(PoisonError::into_inner).0;
        }
    }
    Ok(!state.closing)
}

fn serve(shared: &Shared, stream: &TcpStream) -> io::Result<()> {
    let request = read_request(stream, crate::MAX_REQUEST_BYTES)?;
    if request.method != "POST" || request.url != "/api/v1/chat/completions" {
        shared.lock().other_requests.push(format!("{} {}", request.method, request.url));
        return refuse(stream, 503, "The E2E OpenRouter fake serves only image generation.");
    }
    let body = std::str::from_utf8(&request.body).ok().and_then(|text| aiden_json::parse(text).ok());
    let Some(asked) = body.as_ref().and_then(image_request) else {
        // Answers instead of leaving the request open, so a malformed body fails the test quickly.
        shared.lock().other_requests.push(format!("POST {} (malformed body)", request.url));
        return refuse(stream, 400, "The E2E OpenRouter fake could not parse this request.");
    };
    let model = asked.model.clone();
    let (number, fails) = {
        let mut state = shared.lock();
        state.image_requests.push(asked);
        let fails = state.failures > 0;
        state.failures = state.failures.saturating_sub(1);
        (state.image_requests.len(), fails)
    };
    if fails {
        return refuse(stream, 500, "The E2E OpenRouter fake failed this request on purpose.");
    }
    if !held(shared, stream)? {
        return Ok(());
    }
    let url = format!("data:image/png;base64,{}", base64(&png_for(number)));
    let message = json!({
        "role": "assistant",
        "content": "",
        "images": [{ "type": "image_url", "image_url": { "url": url } }],
    });
    let reply = json!({
        "id": format!("gen-e2e-{number}"),
        "object": "chat.completion",
        "created": 0,
        "model": model,
        "choices": [{ "index": 0, "finish_reason": "stop", "message": message }],
        "usage": { "prompt_tokens": 12, "completion_tokens": 1290, "total_tokens": 1302 },
    });
    respond(stream, 200, &reply)
}
