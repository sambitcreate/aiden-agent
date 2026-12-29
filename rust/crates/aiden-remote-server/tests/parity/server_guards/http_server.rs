//! rust-only until the ledger knows v0.75: `main/services/http-server-guards.test.ts` (#1224).
//!
//! The time limits of the Remote server, over real TLS connections to the real router. The limits
//! are shortened; the shipped ones are in [`the_shipped_limits_are_the_ones_of_v0_75`]. The v0.75
//! titles are named `v0.75:` until the ledger knows that version.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::{Value, json};
use aiden_remote_host::attachments::{AttachmentStore, AttachmentStoreOptions};
use aiden_remote_server::server::{DRAIN_TIMEOUT, ListenerOptions, RunningServer};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::time::Instant;
use tokio_rustls::client::TlsStream;

use crate::aiden_remote_bot_files::StubBotFilesHost;
use crate::aiden_remote_router_speech::{speech_service, transcription_body};
use crate::aiden_remote_router_v05::{Bots, Host, phone, sessions};
use crate::bots_fixture::Port;
use crate::client::{Client, serve_router_with};
use crate::support::{Options, token};

const REQUEST_LIMIT: Duration = Duration::from_millis(600);
const STALL_LIMIT: Duration = Duration::from_millis(1_400);
/// Well past every shortened limit.
const PATIENCE: Duration = Duration::from_secs(15);
const GRANTS: &[&str] =
    &["server:read", "bot:read", "bot:write", "chat:read", "chat:write", "files:read", "files:write"];

/// One of the six routes that take a large body.
struct Upload {
    name: &'static str,
    method: &'static str,
    path: String,
    headers: &'static [(&'static str, &'static str)],
    body: Vec<u8>,
    status: u16,
}

fn uploads() -> Vec<Upload> {
    let file = format!("file_{}", "f".repeat(43));
    let saved = json!({"content": "let value = 2\n", "expectedVersion": "a".repeat(64)});
    let note = json!({"name": "note.txt", "mimeType": "text/plain", "kind": "text", "text": "hi"});
    let photo = json!({"mimeType": "image/png", "data": "aVZCTw=="});
    let revision: &[(&str, &str)] = &[("if-match", "bot_revision_1"), ("idempotency-key", "bot-avatar-put-key-0001")];
    let upload = |name, method, path: &str, headers, body: Vec<u8>, status| Upload {
        name,
        method,
        path: path.to_owned(),
        headers,
        body,
        status,
    };
    let bytes = |value: &Value| aiden_json::to_string(value).into_bytes();
    vec![
        upload("Bot file", "PUT", &format!("/bot-conversations/chat-1/files/{file}"), &[], bytes(&saved), 200),
        upload("Bot photo", "PUT", "/bots/bot-1/avatar", revision, bytes(&photo), 200),
        upload("Bot attachment", "POST", "/bots/bot-1/attachments", &[], bytes(&note), 201),
        upload("workspace file", "PUT", &format!("/workspaces/workspace-1/files/{file}"), &[], bytes(&saved), 200),
        upload("speech", "POST", "/speech/transcriptions", &[], transcription_body(&[0, 0]), 200),
        upload("chat attachment", "POST", "/chats/chat-1/attachments", &[], bytes(&note), 201),
    ]
}

/// The started server, and everything an upload can change.
struct Fixture {
    host: Host,
    session: Arc<Port>,
    bot_files: Arc<Mutex<Vec<String>>>,
    speech: Arc<crate::aiden_remote_speech::MockDeps>,
    running: RunningServer,
    client: Client,
    _tls: tempfile::TempDir,
}

impl Fixture {
    async fn new(grants: &[&'static str]) -> Self {
        let session = sessions(&["attachments"]);
        let bot_files = Arc::new(Mutex::new(Vec::new()));
        let files = StubBotFilesHost { calls: Arc::clone(&bot_files), hold: Arc::default() };
        let (service, speech) = speech_service();
        let mut options = Options { v3: true, ..phone(grants) };
        options.wire_chats =
            Some(Box::new(|chats| chats.with_attachments(AttachmentStore::new(AttachmentStoreOptions::default()))));
        let mut bots = Bots::sessions(&session);
        bots.more = Some(Box::new(move |extensions| {
            extensions.bots.files = Some(Arc::new(files));
            extensions.speech = Some(Arc::new(service));
        }));
        let host = Host::with(options, bots).await;
        let (running, client, tls) =
            serve_router_with(Arc::clone(&host.app.router), |options: &mut ListenerOptions| {
                options.request_timeout = REQUEST_LIMIT;
                options.upload_stall_timeout = STALL_LIMIT;
            })
            .await;
        Self { host, session, bot_files, speech, running, client, _tls: tls }
    }

    /// Whether an upload reached the app.
    fn changed(&self) -> Vec<String> {
        let mut changed = self.host.bots.names();
        changed.extend(self.session.names());
        changed.extend(self.bot_files.lock().unwrap().iter().cloned());
        changed.extend(crate::support::calls_with(&self.host.app.calls, "file-write:"));
        changed.extend((0..self.speech.calls.load(Ordering::SeqCst)).map(|_| "transcribe".to_owned()));
        changed
    }
}

/// One connection that stays open between requests.
struct Wire(TlsStream<TcpStream>);

impl Wire {
    async fn open(client: &Client) -> Self {
        Self(client.connect().await)
    }

    async fn write(&mut self, bytes: &[u8]) {
        self.0.write_all(bytes).await.unwrap();
        self.0.flush().await.unwrap();
    }

    async fn head(&mut self, upload: &Upload, signed_in: bool) {
        self.start(upload.method, &upload.path, upload.headers, upload.body.len(), signed_in).await;
    }

    async fn start(&mut self, method: &str, path: &str, headers: &[(&str, &str)], length: usize, signed_in: bool) {
        let mut head = format!(
            "{method} /api/aiden/v1{path} HTTP/1.1\r\nhost: localhost\r\naiden-protocol-version: 1\r\n\
             content-type: application/json\r\ncontent-length: {length}\r\n"
        );
        if signed_in {
            head.push_str(&format!("authorization: Bearer {}\r\n", token()));
        }
        for (name, value) in headers {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        head.push_str("\r\n");
        self.write(head.as_bytes()).await;
    }

    /// The next answer, or `None` when the server closed the connection without one.
    async fn answer(&mut self) -> Option<(u16, Vec<u8>)> {
        tokio::time::timeout(PATIENCE, async {
            let mut read = Vec::new();
            let head = loop {
                if let Some(end) = read.windows(4).position(|w| w == b"\r\n\r\n") {
                    break String::from_utf8(read.drain(..end + 4).collect()).unwrap().to_ascii_lowercase();
                }
                let mut byte = [0; 1];
                match self.0.read(&mut byte).await {
                    Ok(1..) => read.push(byte[0]),
                    _ if read.is_empty() => return None,
                    other => panic!("half an answer: {other:?} after {}", String::from_utf8_lossy(&read)),
                }
            };
            let status = head.split(' ').nth(1).unwrap().parse().unwrap();
            let length = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length: "))
                .unwrap_or_else(|| panic!("no length: {head}"))
                .trim()
                .parse()
                .unwrap();
            let mut body = vec![0; length];
            self.0.read_exact(&mut body).await.unwrap();
            Some((status, body))
        })
        .await
        .expect("an answer or the end of the connection")
    }

    /// Everything until the server closes the connection.
    async fn rest(&mut self) -> Vec<u8> {
        let mut rest = Vec::new();
        let _reset = tokio::time::timeout(PATIENCE, self.0.read_to_end(&mut rest)).await.expect("the connection ends");
        rest
    }

    /// Sends `body` in pieces that take longer than a request may, but never pause for the stall limit.
    async fn slowly(&mut self, body: &[u8]) {
        let pause = REQUEST_LIMIT / 2;
        for piece in body.chunks(body.len().div_ceil(4)) {
            tokio::time::sleep(pause).await;
            // The server may already have given up on an ordinary body.
            if self.0.write_all(piece).await.is_err() || self.0.flush().await.is_err() {
                return;
            }
        }
    }
}

fn code(body: &[u8]) -> String {
    let body = aiden_json::parse(std::str::from_utf8(body).unwrap()).unwrap();
    body.get("error").and_then(|e| e.get("code")).and_then(Value::as_str).unwrap().to_owned()
}

/// Every listener is made by [`ListenerOptions::new`]; only a test changes its limits.
#[tokio::test]
async fn the_shipped_limits_are_the_ones_of_v0_75() {
    let router = Arc::clone(&Host::with(phone(GRANTS), Bots::default()).await.app.router);
    let mut shipped = None;
    let (running, _client, _tls) = serve_router_with(router, |options| shipped = Some(options.clone())).await;
    let shipped = shipped.unwrap();
    assert_eq!(shipped.keep_alive_timeout, Duration::from_secs(95));
    assert_eq!(shipped.request_timeout, Duration::from_secs(30));
    assert_eq!(shipped.upload_stall_timeout, Duration::from_secs(5 * 60));
    assert_eq!(shipped.max_connections, 64);
    assert_eq!(DRAIN_TIMEOUT, Duration::from_millis(3_500));
    running.stop(Duration::from_secs(1)).await;
}

/// v0.75: exemptLongUploadsFromRequestTimeout keeps exempted uploads alive past requestTimeout,
/// clears on close, and enforces stall timeout (first two parts)
#[tokio::test]
async fn an_upload_slower_than_a_request_may_be_arrives_on_all_six_routes_and_the_next_request_has_no_exemption() {
    let app = Fixture::new(GRANTS).await;
    let check = async |upload: Upload| {
        let mut wire = Wire::open(&app.client).await;
        wire.head(&upload, true).await;
        let began = Instant::now();
        wire.slowly(&upload.body).await;
        assert!(began.elapsed() > REQUEST_LIMIT, "{}", upload.name);
        let (status, body) = wire.answer().await.unwrap_or_else(|| panic!("{} was cut off", upload.name));
        assert_eq!(status, upload.status, "{}: {}", upload.name, String::from_utf8_lossy(&body));
        // The same connection, now with a body the route does not let through.
        let ordinary = br#"{"accepts":["attachments:raw"]}"#;
        wire.start("POST", "/device/capabilities", &[], ordinary.len(), true).await;
        wire.slowly(ordinary).await;
        if let Some((status, _)) = wire.answer().await {
            assert_eq!(status, 400, "{}: an ordinary body keeps the request limit", upload.name);
        }
    };
    futures_util::future::join_all(uploads().into_iter().map(check)).await;
    assert!(app.host.upgrades().is_empty(), "no slow ordinary request reached the app");
    assert_eq!(app.changed().len(), 5, "{:?}", app.changed());
    app.running.stop(Duration::from_secs(1)).await;
}

/// v0.75: exemptLongUploadsFromRequestTimeout keeps exempted uploads alive past requestTimeout,
/// clears on close, and enforces stall timeout (third part)
#[tokio::test]
async fn an_upload_that_stops_sending_is_cut_off_without_an_answer() {
    let app = Fixture::new(GRANTS).await;
    let check = async |upload: Upload| {
        let mut wire = Wire::open(&app.client).await;
        wire.head(&upload, true).await;
        wire.write(&upload.body[..1]).await;
        let began = Instant::now();
        let rest = wire.rest().await;
        assert!(rest.is_empty(), "{}: {}", upload.name, String::from_utf8_lossy(&rest));
        assert!(began.elapsed() >= STALL_LIMIT - Duration::from_millis(100), "{}: {:?}", upload.name, began.elapsed());
    };
    futures_util::future::join_all(uploads().into_iter().map(check)).await;
    assert!(app.changed().is_empty(), "{:?}", app.changed());
    app.running.stop(Duration::from_secs(1)).await;
}

/// v0.75: unauthenticated requests to all six upload routes are rejected before receiving the
/// long-upload exemption
/// v0.75: exemptLongUploadsFromRequestTimeout destroys instead of appending a second 408 after an
/// early rejection
#[tokio::test]
async fn a_caller_not_signed_in_or_without_the_grant_is_refused_before_its_body_and_gets_no_exemption() {
    for (grants, signed_in, status, refusal) in
        [(GRANTS, false, 401, "authentication_required"), (&["server:read"][..], true, 403, "capability_denied")]
    {
        let app = Fixture::new(grants).await;
        let check = async |upload: Upload| {
            let mut wire = Wire::open(&app.client).await;
            let began = Instant::now();
            wire.head(&upload, signed_in).await;
            let (answered, body) = wire.answer().await.unwrap_or_else(|| panic!("{}: no answer", upload.name));
            assert_eq!((answered, code(&body).as_str()), (status, refusal), "{}", upload.name);
            // The rest of the body never comes: the ordinary limit ends the connection, silently.
            let rest = wire.rest().await;
            assert!(rest.is_empty(), "{}: {}", upload.name, String::from_utf8_lossy(&rest));
            assert!(began.elapsed() < STALL_LIMIT, "{}: {:?}", upload.name, began.elapsed());
        };
        futures_util::future::join_all(uploads().into_iter().map(check)).await;
        assert!(app.changed().is_empty(), "{:?}", app.changed());
        app.running.stop(Duration::from_secs(1)).await;
    }
}

/// rust-only: a refused body is taken in, so a client that sends all of it sees the refusal and may
/// go on with the same connection.
#[tokio::test]
async fn a_refused_upload_can_be_sent_to_its_end_and_the_connection_used_again() {
    let app = Fixture::new(GRANTS).await;
    let mut wire = Wire::open(&app.client).await;
    let body = vec![b'x'; 4 * 1024 * 1024];
    wire.start("POST", "/chats/chat-1/attachments", &[], body.len(), false).await;
    wire.write(&body).await;
    assert_eq!(wire.answer().await.expect("a refusal").0, 401);
    wire.start("GET", "/server", &[], 0, true).await;
    assert_eq!(wire.answer().await.expect("the connection still serves").0, 200);
    app.running.stop(Duration::from_secs(1)).await;
}

/// rust-only: signing in is checked again after the body, so a device revoked during its upload
/// changes nothing.
#[tokio::test]
async fn a_device_revoked_during_its_upload_is_refused_after_the_body_on_all_six_routes() {
    let app = Fixture::new(GRANTS).await;
    let mut started = Vec::new();
    for upload in uploads() {
        let mut wire = Wire::open(&app.client).await;
        wire.head(&upload, true).await;
        wire.write(&upload.body[..1]).await;
        started.push((upload, wire));
    }
    // All six have signed in and wait for their bodies.
    tokio::time::sleep(REQUEST_LIMIT + REQUEST_LIMIT / 4).await;
    app.host.app.devices.blocked.store(true, Ordering::SeqCst);
    for (upload, wire) in &mut started {
        wire.write(&upload.body[1..]).await;
        let (status, body) = wire.answer().await.unwrap_or_else(|| panic!("{}: no answer", upload.name));
        assert_eq!((status, code(&body).as_str()), (403, "credential_revoked"), "{}", upload.name);
    }
    assert!(app.changed().is_empty(), "{:?}", app.changed());
    app.running.stop(Duration::from_secs(1)).await;
}

/// v0.75: keepIdleConnections sets 95s keepAliveTimeout and ends sockets after in-flight response
/// closes (first part). An idle connection outlives the request limit; a head that began does not.
#[tokio::test]
async fn an_idle_connection_outlives_the_request_limit_but_a_started_request_head_does_not() {
    let app = Fixture::new(GRANTS).await;
    let mut wire = Wire::open(&app.client).await;
    wire.start("GET", "/server", &[], 0, true).await;
    assert_eq!(wire.answer().await.unwrap().0, 200);
    tokio::time::sleep(REQUEST_LIMIT * 2).await;
    wire.start("GET", "/server", &[], 0, true).await;
    assert_eq!(wire.answer().await.expect("the idle connection was kept").0, 200);

    // Bytes that keep coming do not extend the time for a head.
    let began = Instant::now();
    for piece in ["GET /api", "/aiden/v1", "/server ", "HTTP/1.1", "\r\nhost: ", "local"] {
        if wire.0.write_all(piece.as_bytes()).await.is_err() || wire.0.flush().await.is_err() {
            break;
        }
        tokio::time::sleep(REQUEST_LIMIT / 4).await;
    }
    assert!(wire.rest().await.is_empty());
    assert!(began.elapsed() >= REQUEST_LIMIT, "{:?}", began.elapsed());

    // A new connection that says nothing does not hold a place for the whole idle time.
    let mut silent = Wire::open(&app.client).await;
    let began = Instant::now();
    assert!(silent.rest().await.is_empty());
    assert!(began.elapsed() < STALL_LIMIT + REQUEST_LIMIT, "{:?}", began.elapsed());
    app.running.stop(Duration::from_secs(1)).await;
}

/// v0.75: keepIdleConnections sets 95s keepAliveTimeout and ends sockets after in-flight response
/// closes
/// v0.75: drainAndCloseHttpServer force-destroys a hung socket once the drain deadline expires
#[tokio::test]
async fn a_stop_ends_idle_connections_at_once_lets_an_answer_finish_and_cuts_a_hung_request() {
    let app = Fixture::new(GRANTS).await;
    let mut idle = Wire::open(&app.client).await;
    idle.start("GET", "/server", &[], 0, true).await;
    assert_eq!(idle.answer().await.unwrap().0, 200);
    let mut uploads = uploads();
    let (mut finishes, mut hangs) = (Wire::open(&app.client).await, Wire::open(&app.client).await);
    let (hung, finished) = (uploads.remove(0), uploads.remove(0));
    for (wire, upload) in [(&mut finishes, &finished), (&mut hangs, &hung)] {
        wire.head(upload, true).await;
        wire.write(&upload.body[..1]).await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;

    let began = Instant::now();
    let grace = Duration::from_millis(700);
    let stop = tokio::spawn(app.running.stop(grace));
    assert!(idle.rest().await.is_empty());
    assert!(began.elapsed() < grace, "an idle connection waits for nothing: {:?}", began.elapsed());
    finishes.write(&finished.body[1..]).await;
    assert_eq!(finishes.answer().await.expect("the answer in progress finished").0, finished.status);
    assert!(hangs.rest().await.is_empty());
    stop.await.unwrap();
    let took = began.elapsed();
    assert!(took >= grace && took < STALL_LIMIT, "{took:?}");
}
