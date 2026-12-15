//! port-of: main/services/telegram/telegram-bot-api.test.ts

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_telegram::bot_api::{
    HttpTelegramFileDownloader, HttpTelegramTransport, HttpTelegramUploadTransport, SendDocumentParams,
    SendMessageParams, SendRichMessageDraftParams, SendRichMessageParams, TelegramApiError, TelegramApiResponse,
    TelegramBotApi, TelegramDeadline, TelegramFileDownloader, TelegramRequestOptions, TelegramResponseParameters,
    TelegramTransport, TelegramUpdate, TelegramUser, TokenResolver, redact_bot_tokens, telegram_transfer_timeout_ms,
    token_resolver,
};
use async_trait::async_trait;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

struct RecordingTransport {
    response: TelegramApiResponse,
    calls: Mutex<Vec<(String, Map<String, Value>)>>,
}

impl RecordingTransport {
    fn new(response: TelegramApiResponse) -> Arc<Self> {
        Arc::new(Self { response, calls: Mutex::new(Vec::new()) })
    }
}

#[async_trait]
impl TelegramTransport for RecordingTransport {
    async fn call(
        &self,
        method: &str,
        body: Map<String, Value>,
        _options: TelegramRequestOptions,
    ) -> Result<TelegramApiResponse, TelegramApiError> {
        self.calls.lock().unwrap().push((method.to_owned(), body));
        Ok(self.response.clone())
    }
}

fn ok_response(result: Value) -> TelegramApiResponse {
    TelegramApiResponse { ok: true, result: Some(result), description: None, error_code: None, parameters: None }
}

/// ts: getUpdates calls transport with offset, timeout, and allowed_updates
#[tokio::test]
async fn get_updates_calls_transport_with_offset_timeout_and_allowed_updates() {
    let updates = vec![TelegramUpdate {
        update_id: 7,
        message: None,
        edited_message: None,
        callback_query: None,
        message_reaction: None,
    }];
    let transport = RecordingTransport::new(ok_response(json!(updates)));
    let api = TelegramBotApi::new(transport.clone(), None, None);

    let result = api.get_updates(Some(42), 25, None).await.unwrap();
    assert_eq!(result, updates);
    let calls = transport.calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "getUpdates");
    assert_eq!(
        Value::Object(calls[0].1.clone()),
        json!({
            "timeout": 25,
            "allowed_updates": ["message", "edited_message", "callback_query", "message_reaction"],
            "offset": 42,
        })
    );
}

/// ts: getUpdates without offset omits the offset field
#[tokio::test]
async fn get_updates_without_offset_omits_offset_field() {
    let transport = RecordingTransport::new(ok_response(json!([])));
    let api = TelegramBotApi::new(transport.clone(), None, None);
    api.get_updates(None, 0, None).await.unwrap();

    let calls = transport.calls.lock().unwrap();
    assert_eq!(calls[0].0, "getUpdates");
    assert!(!calls[0].1.contains_key("offset"));
    assert_eq!(
        Value::Object(calls[0].1.clone()),
        json!({
            "timeout": 0,
            "allowed_updates": ["message", "edited_message", "callback_query", "message_reaction"],
        })
    );
}

/// ts: getMe returns the user from a successful response
#[tokio::test]
async fn get_me_returns_user_from_successful_response() {
    let user = TelegramUser {
        id: 99,
        is_bot: true,
        first_name: "Aiden".into(),
        last_name: None,
        username: Some("aiden_bot".into()),
        has_topics_enabled: None,
    };
    let transport = RecordingTransport::new(ok_response(json!(user)));
    let api = TelegramBotApi::new(transport.clone(), None, None);

    let me = api.get_me(None).await.unwrap();
    assert_eq!(me, user);
    let calls = transport.calls.lock().unwrap();
    assert_eq!(calls[0].0, "getMe");
    assert!(calls[0].1.is_empty());
}

/// ts: sendMessage builds body with chat_id, text, and parse_mode
#[tokio::test]
async fn send_message_builds_body_with_chat_id_text_and_parse_mode() {
    let transport = RecordingTransport::new(ok_response(json!({
        "message_id": 1,
        "chat": { "id": 5, "type": "private" },
        "date": 0
    })));
    let api = TelegramBotApi::new(transport.clone(), None, None);
    api.send_message(SendMessageParams {
        chat_id: 5,
        thread_id: None,
        text: "hello".into(),
        parse_mode: Some("HTML".into()),
        reply_markup: None,
        disable_preview: false,
    })
    .await
    .unwrap();

    let calls = transport.calls.lock().unwrap();
    assert_eq!(calls[0].0, "sendMessage");
    assert_eq!(Value::Object(calls[0].1.clone()), json!({ "chat_id": 5, "text": "hello", "parse_mode": "HTML" }));
}

/// ts: sendMessage omits parse_mode when it is not provided
#[tokio::test]
async fn send_message_omits_parse_mode_when_not_provided() {
    let transport = RecordingTransport::new(ok_response(json!({
        "message_id": 1,
        "chat": { "id": 5, "type": "private" },
        "date": 0
    })));
    let api = TelegramBotApi::new(transport.clone(), None, None);
    api.send_message(SendMessageParams {
        chat_id: 5,
        thread_id: None,
        text: "hello".into(),
        parse_mode: None,
        reply_markup: None,
        disable_preview: false,
    })
    .await
    .unwrap();

    let calls = transport.calls.lock().unwrap();
    assert!(!calls[0].1.contains_key("parse_mode"));
    assert_eq!(Value::Object(calls[0].1.clone()), json!({ "chat_id": 5, "text": "hello" }));
}

/// ts: API error (ok: false) throws TelegramApiError with description and error_code
#[tokio::test]
async fn api_error_throws_telegram_api_error_with_description_and_error_code() {
    let transport = RecordingTransport::new(TelegramApiResponse {
        ok: false,
        result: None,
        description: Some("Unauthorized".into()),
        error_code: Some(401),
        parameters: None,
    });
    let api = TelegramBotApi::new(transport, None, None);
    let err = api.get_me(None).await.unwrap_err();
    assert_eq!(err.message, "Unauthorized");
    assert_eq!(err.code, 401);
    assert_eq!(err.retry_after, None);
}

/// ts: TelegramApiError carries retryAfter from parameters.retry_after
#[tokio::test]
async fn telegram_api_error_carries_retry_after() {
    let transport = RecordingTransport::new(TelegramApiResponse {
        ok: false,
        result: None,
        description: Some("Too Many Requests".into()),
        error_code: Some(429),
        parameters: Some(TelegramResponseParameters { retry_after: Some(30) }),
    });
    let api = TelegramBotApi::new(transport, None, None);
    let err = api.get_me(None).await.unwrap_err();
    assert_eq!(err.retry_after, Some(30));
    assert_eq!(err.code, 429);
}

struct NeverSettlesTransport;

#[async_trait]
impl TelegramTransport for NeverSettlesTransport {
    async fn call(
        &self,
        _method: &str,
        _body: Map<String, Value>,
        _options: TelegramRequestOptions,
    ) -> Result<TelegramApiResponse, TelegramApiError> {
        std::future::pending().await
    }
}

/// ts: getMe releases its caller on abort even when the transport never settles
#[tokio::test]
async fn get_me_releases_caller_on_abort_even_when_transport_never_settles() {
    let api = TelegramBotApi::new(Arc::new(NeverSettlesTransport), None, None);
    let cancel = CancellationToken::new();
    let cancel_trigger = cancel.clone();
    tokio::spawn(async move {
        tokio::task::yield_now().await;
        cancel_trigger.cancel();
    });
    let err = api.get_me(Some(cancel)).await.unwrap_err();
    assert!(err.message.to_ascii_lowercase().contains("aborted"));
}

/// ts: sendChatAction calls transport with chat_id and action
#[tokio::test]
async fn send_chat_action_calls_transport_with_chat_id_and_action() {
    let transport = RecordingTransport::new(ok_response(json!(true)));
    let api = TelegramBotApi::new(transport.clone(), None, None);
    api.send_chat_action(7, "typing", None).await.unwrap();

    let calls = transport.calls.lock().unwrap();
    assert_eq!(calls[0].0, "sendChatAction");
    assert_eq!(Value::Object(calls[0].1.clone()), json!({ "chat_id": 7, "action": "typing" }));
}

/// ts: native rich messages and drafts preserve thread routing
#[tokio::test]
async fn native_rich_messages_and_drafts_preserve_thread_routing() {
    let transport = RecordingTransport::new(ok_response(json!({
        "message_id": 1,
        "chat": { "id": 5, "type": "private" },
        "date": 0
    })));
    let api = TelegramBotApi::new(transport.clone(), None, None);
    api.send_rich_message(SendRichMessageParams {
        chat_id: 5,
        thread_id: Some(8),
        markdown: "**Hello**".into(),
        reply_markup: None,
    })
    .await
    .unwrap();
    {
        let calls = transport.calls.lock().unwrap();
        assert_eq!(calls[0].0, "sendRichMessage");
        assert_eq!(
            Value::Object(calls[0].1.clone()),
            json!({
                "chat_id": 5,
                "message_thread_id": 8,
                "rich_message": { "markdown": "**Hello**", "skip_entity_detection": true }
            })
        );
    }

    let draft_transport = RecordingTransport::new(ok_response(json!(true)));
    let draft_api = TelegramBotApi::new(draft_transport.clone(), None, None);
    draft_api
        .send_rich_message_draft(SendRichMessageDraftParams {
            chat_id: 5,
            thread_id: Some(8),
            draft_id: 9,
            markdown: "Draft".into(),
        })
        .await
        .unwrap();
    let calls = draft_transport.calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "sendRichMessageDraft");
}

/// ts: answerCallbackQuery includes callback_query_id and optional text
#[tokio::test]
async fn answer_callback_query_includes_id_and_optional_text() {
    let t1 = RecordingTransport::new(ok_response(json!(true)));
    let api1 = TelegramBotApi::new(t1.clone(), None, None);
    api1.answer_callback_query("cq-1", None).await.unwrap();
    assert_eq!(t1.calls.lock().unwrap()[0].0, "answerCallbackQuery");
    assert_eq!(Value::Object(t1.calls.lock().unwrap()[0].1.clone()), json!({ "callback_query_id": "cq-1" }));

    let t2 = RecordingTransport::new(ok_response(json!(true)));
    let api2 = TelegramBotApi::new(t2.clone(), None, None);
    api2.answer_callback_query("cq-2", Some("Acknowledged")).await.unwrap();
    assert_eq!(
        Value::Object(t2.calls.lock().unwrap()[0].1.clone()),
        json!({ "callback_query_id": "cq-2", "text": "Acknowledged" })
    );
}

struct FlagTransport(Arc<AtomicBool>);

#[async_trait]
impl TelegramTransport for FlagTransport {
    async fn call(
        &self,
        _method: &str,
        _body: Map<String, Value>,
        _options: TelegramRequestOptions,
    ) -> Result<TelegramApiResponse, TelegramApiError> {
        self.0.store(true, Ordering::SeqCst);
        Ok(ok_response(json!([])))
    }
}

/// ts: getUpdates with an already-aborted signal rejects immediately without calling transport
#[tokio::test]
async fn get_updates_with_already_aborted_signal_rejects_without_calling_transport() {
    let called = Arc::new(AtomicBool::new(false));
    let api = TelegramBotApi::new(Arc::new(FlagTransport(called.clone())), None, None);
    let cancel = CancellationToken::new();
    cancel.cancel();

    let err = api.get_updates(None, 0, Some(cancel)).await.unwrap_err();
    assert!(err.message.to_ascii_lowercase().contains("aborted"));
    assert!(!called.load(Ordering::SeqCst));
}

/// One loopback request as the server saw it.
struct SeenRequest {
    path: String,
    /// Set once the client has closed the connection.
    closed: Arc<AtomicBool>,
}

/// Deadlines the test fires itself (the `AbortSignal.timeout` mock) and a loopback server whose
/// requests only settle when their connection closes (the `fetch` mock).
struct MockNetwork {
    base_url: String,
    requests: Arc<Mutex<Vec<SeenRequest>>>,
    deadlines: Arc<Mutex<Vec<(u64, CancellationToken)>>>,
}

impl MockNetwork {
    fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&requests);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let seen = Arc::clone(&seen);
                std::thread::spawn(move || {
                    let mut buffer = [0u8; 4096];
                    let read = stream.read(&mut buffer).unwrap_or(0);
                    let head = String::from_utf8_lossy(&buffer[..read]).into_owned();
                    let path = head.split_whitespace().nth(1).unwrap_or("").to_owned();
                    let closed = Arc::new(AtomicBool::new(false));
                    seen.lock().unwrap().push(SeenRequest { path, closed: Arc::clone(&closed) });
                    while matches!(stream.read(&mut buffer), Ok(read) if read > 0) {}
                    closed.store(true, Ordering::SeqCst);
                });
            }
        });
        Self { base_url, requests, deadlines: Arc::default() }
    }

    fn deadline(&self) -> TelegramDeadline {
        let deadlines = Arc::clone(&self.deadlines);
        Arc::new(move |ms| {
            let fired = CancellationToken::new();
            deadlines.lock().unwrap().push((ms, fired.clone()));
            Box::pin(async move { fired.cancelled().await })
        })
    }

    fn deadline_ms(&self) -> Vec<u64> {
        self.deadlines.lock().unwrap().iter().map(|(ms, _)| *ms).collect()
    }

    fn fire_deadline(&self, index: usize) {
        self.deadlines.lock().unwrap()[index].1.cancel();
    }

    fn fire_all(&self) {
        for (_, fired) in self.deadlines.lock().unwrap().iter() {
            fired.cancel();
        }
    }

    fn closed(&self, suffix: &str) -> bool {
        let requests = self.requests.lock().unwrap();
        requests.iter().find(|request| request.path.ends_with(suffix)).unwrap().closed.load(Ordering::SeqCst)
    }

    async fn wait_for_requests(&self, count: usize) {
        wait_until(|| self.requests.lock().unwrap().len() == count).await;
    }
}

async fn wait_until(condition: impl Fn() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !condition() {
        assert!(tokio::time::Instant::now() < deadline, "the expected state was never reached");
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

fn test_token() -> TokenResolver {
    token_resolver(|| async { Some("test-token".to_owned()) })
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

/// ts: every Bot API request carries a deadline, and long polls get the poll window plus grace
#[tokio::test]
async fn every_bot_api_request_carries_deadline_and_long_polls_get_window_plus_grace() {
    let network = MockNetwork::new();
    let transport = Arc::new(
        HttpTelegramTransport::new(test_token())
            .with_base_url(network.base_url.clone())
            .with_deadline(network.deadline()),
    );
    let mut pending = Vec::new();
    for (index, (method, body)) in [
        ("setMyCommands", json!({ "commands": [] })),
        ("getUpdates", json!({ "timeout": 25 })),
        ("sendMessage", json!({ "chat_id": 1, "text": "hi" })),
    ]
    .into_iter()
    .enumerate()
    {
        let transport = Arc::clone(&transport);
        pending.push(tokio::spawn(async move {
            transport.call(method, object(body), TelegramRequestOptions::default()).await
        }));
        wait_until(|| network.deadline_ms().len() == index + 1).await;
    }
    network.wait_for_requests(3).await;
    assert_eq!(network.deadline_ms(), [10_000, 35_000, 30_000]);

    // When a deadline fires, its request is actually aborted rather than abandoned.
    network.fire_deadline(1);
    let error = pending.remove(1).await.unwrap().unwrap_err();
    assert_eq!(error.message, "The Telegram request timed out.");
    wait_until(|| network.closed("/getUpdates")).await;
    assert!(!network.closed("/setMyCommands"));
    assert!(!network.closed("/sendMessage"));
    network.fire_all();
    for request in pending {
        assert!(request.await.unwrap().is_err());
    }
}

/// ts: stopping the poller aborts the in-flight getUpdates fetch
#[tokio::test]
async fn stopping_poller_aborts_in_flight_get_updates_fetch() {
    let network = MockNetwork::new();
    let transport = HttpTelegramTransport::new(test_token()).with_base_url(network.base_url.clone());
    let api = TelegramBotApi::new(Arc::new(transport), None, None);
    let stop = CancellationToken::new();
    let poll = tokio::spawn({
        let stop = stop.clone();
        async move { api.get_updates(Some(7), 25, Some(stop)).await }
    });
    network.wait_for_requests(1).await;
    assert!(!network.closed("/getUpdates"));
    stop.cancel();
    let error = poll.await.unwrap().unwrap_err();
    assert!(error.message.contains("Telegram polling aborted"));
    // The socket must not stay open after stop.
    wait_until(|| network.closed("/getUpdates")).await;
}

/// ts: file transfers get deadlines scaled to their size
#[tokio::test]
async fn file_transfers_get_deadlines_scaled_to_their_size() {
    let network = MockNetwork::new();
    let downloader = HttpTelegramFileDownloader::new(test_token())
        .with_base_url(network.base_url.clone())
        .with_deadline(network.deadline());
    let uploader = HttpTelegramUploadTransport::new(test_token())
        .with_base_url(network.base_url.clone())
        .with_deadline(network.deadline());
    let api = TelegramBotApi::new(
        RecordingTransport::new(ok_response(json!({
            "file_id": "f", "file_unique_id": "u", "file_path": "doc.bin", "file_size": 8 * 1024 * 1024
        }))),
        Some(Arc::new(downloader)),
        Some(Arc::new(uploader)),
    );
    let download = tokio::spawn({
        let api = api.clone();
        async move { api.download_file("f").await.map(|_| ()) }
    });
    network.wait_for_requests(1).await;
    let upload = tokio::spawn(async move {
        api.send_document(SendDocumentParams {
            chat_id: 1,
            thread_id: None,
            bytes: vec![0; 1024],
            name: "small.txt".into(),
            mime_type: None,
            caption: None,
        })
        .await
        .map(|_| ())
    });
    network.wait_for_requests(2).await;
    {
        let requests = network.requests.lock().unwrap();
        assert_eq!(requests[0].path, "/file/bottest-token/doc.bin");
        assert_eq!(requests[1].path, "/bottest-token/sendDocument");
    }
    let deadlines = network.deadline_ms();
    let (download_deadline, upload_deadline) = (deadlines[0], deadlines[1]);
    assert!(download_deadline > upload_deadline, "an 8 MB download must get longer than a 1 KB upload");
    assert!((30_000..35_000).contains(&upload_deadline));
    network.fire_all();
    assert!(download.await.unwrap().is_err());
    assert!(upload.await.unwrap().is_err());
}

/// Answer each connection with the next canned response, and hand back the raw requests.
fn canned_server(responses: Vec<Vec<u8>>) -> (String, std::thread::JoinHandle<Vec<Vec<u8>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let mut requests = Vec::new();
        for response in responses {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut buffer = [0u8; 4096];
            loop {
                let read = stream.read(&mut buffer).unwrap();
                request.extend_from_slice(&buffer[..read]);
                let head_end = request.windows(4).position(|window| window == b"\r\n\r\n");
                let complete = head_end.is_some_and(|end| {
                    let head = String::from_utf8_lossy(&request[..end]).to_ascii_lowercase();
                    let length = head
                        .lines()
                        .find_map(|line| line.strip_prefix("content-length:"))
                        .map_or(0, |value| value.trim().parse::<usize>().unwrap());
                    request.len() >= end + 4 + length
                });
                if read == 0 || complete {
                    break;
                }
            }
            requests.push(request);
            let _ = stream.write_all(&response);
        }
        requests
    });
    (base_url, server)
}

fn http_response(status: &str, headers: &str, body: &[u8]) -> Vec<u8> {
    let mut response =
        format!("HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n", body.len())
            .into_bytes();
    response.extend_from_slice(body);
    response
}

/// rust-only: a multipart upload and a download arrive byte for byte, and a file name or MIME type
/// cannot add headers
#[tokio::test]
async fn transfers_are_byte_exact_and_names_cannot_inject_headers() {
    let message = br#"{"ok":true,"result":{"message_id":42,"chat":{"id":1,"type":"private"},"date":0}}"#;
    let (base_url, server) =
        canned_server(vec![http_response("200 OK", "", b"\x00\xff-bytes"), http_response("200 OK", "", message)]);
    let api = TelegramBotApi::new(
        RecordingTransport::new(ok_response(json!({ "file_id": "f", "file_path": "documents/file 1.bin" }))),
        Some(Arc::new(HttpTelegramFileDownloader::new(test_token()).with_base_url(base_url.clone()))),
        Some(Arc::new(HttpTelegramUploadTransport::new(test_token()).with_base_url(base_url))),
    );
    assert_eq!(api.download_file("f").await.unwrap().1, b"\x00\xff-bytes");
    let sent = api
        .send_document(SendDocumentParams {
            chat_id: 1,
            thread_id: Some(9),
            bytes: b"\x00\x01payload".to_vec(),
            name: "a\"\r\nX-Evil: 1.txt".into(),
            mime_type: Some("text/plain\r\nX-Evil: 1".into()),
            caption: Some("Report".into()),
        })
        .await
        .unwrap();
    assert_eq!(sent.message_id, 42);
    let requests = server.join().unwrap();
    assert!(requests[0].starts_with(b"GET /file/bottest-token/documents/file%201.bin HTTP/1.1\r\n"));
    let upload = String::from_utf8_lossy(&requests[1]).into_owned();
    assert!(upload.contains("name=\"message_thread_id\"\r\n\r\n9\r\n"));
    assert!(upload.contains("name=\"caption\"\r\n\r\nReport\r\n"));
    assert!(upload.contains(
        "name=\"document\"; filename=\"a%22%0D%0AX-Evil: 1.txt\"\r\nContent-Type: application/octet-stream\r\n\r\n\0\u{1}payload\r\n--"
    ));
    assert!(!upload.contains("\r\nX-Evil"));
}

/// rust-only: a failed download names its status, oversized files and redirects are refused, and no
/// error ever carries the token
#[tokio::test]
async fn download_failures_are_bounded_and_never_carry_the_token() {
    const TOKEN: &str = "12345:SECRET_token-value";
    let (base_url, server) = canned_server(vec![
        http_response("404 Not Found", "", b""),
        http_response("200 OK", "", b"123456789"),
        http_response("302 Found", "Location: http://127.0.0.1:1/bot12345:SECRET_token-value/x\r\n", b""),
        http_response("302 Found", "Location: http://127.0.0.1:1/steal\r\n", b""),
        http_response("200 OK", "", b"12345:SECRET_token-value"),
    ]);
    let resolver = token_resolver(|| async { Some(TOKEN.to_owned()) });
    let downloader =
        HttpTelegramFileDownloader::new(resolver.clone()).with_base_url(base_url.clone()).with_max_bytes(8);
    let transport = HttpTelegramTransport::new(resolver.clone()).with_base_url(base_url);
    let download = || downloader.download("doc.bin", TelegramRequestOptions::default());
    assert_eq!(download().await.unwrap_err().message, "Telegram file download failed: 404 Not Found");
    assert_eq!(download().await.unwrap_err().message, "Telegram file download exceeded 8 byte limit.");
    let redirected = download().await.unwrap_err();
    assert_eq!(redirected.code, 302);
    let mut errors = vec![redirected];
    for _ in 0..2 {
        errors.push(transport.call("getMe", Map::new(), TelegramRequestOptions::default()).await.unwrap_err());
    }
    server.join().unwrap();
    // The server is gone: a refused connection, too, says nothing about the token.
    errors.push(transport.call("getMe", Map::new(), TelegramRequestOptions::default()).await.unwrap_err());
    for error in errors {
        assert!(!format!("{error:?}").contains("SECRET"), "{error:?}");
    }
    for path in ["../bot/getMe", "documents//x", "a\\b", "", "./x"] {
        let error = downloader.download(path, TelegramRequestOptions::default()).await.unwrap_err();
        assert_eq!(error.message, "Telegram returned an unsafe file path.", "{path}");
    }
    let redacted = redact_bot_tokens("failed POST https://api.telegram.org/bot12345:SECRET/getMe");
    assert_eq!(redacted, "failed POST https://api.telegram.org/bot[REDACTED]/getMe");
}

/// rust-only: an update with parts this build cannot read keeps its id and its readable parts
#[tokio::test]
async fn unreadable_update_parts_never_stop_polling() {
    let chat = json!({ "id": 5, "type": "private" });
    let transport = RecordingTransport::new(ok_response(json!([
        { "update_id": 1, "message": "odd" },
        { "update_id": 2, "message": { "message_id": 3, "chat": chat, "text": "hi", "entities": 7, "date": "soon" } },
        { "update_id": 3, "message_reaction": {
            "chat": chat, "message_id": 4, "date": 1, "old_reaction": [],
            "new_reaction": [{ "type": "custom_emoji", "custom_emoji_id": "9" }, { "type": "emoji", "emoji": "👍" }]
        } },
        { "no_id": true }
    ])));
    let api = TelegramBotApi::new(transport, None, None);
    let updates = api.get_updates(None, 0, None).await.unwrap();
    assert_eq!(updates.iter().map(|update| update.update_id).collect::<Vec<_>>(), [1, 2, 3]);
    assert_eq!(updates[0].message, None);
    let message = updates[1].message.as_ref().unwrap();
    assert_eq!((message.message_id, message.text.as_deref(), &message.entities), (3, Some("hi"), &None));
    let reactions = &updates[2].message_reaction.as_ref().unwrap().new_reaction;
    assert_eq!((reactions[0].emoji.as_str(), reactions[1].emoji.as_str()), ("", "👍"));
}

/// ts: transfer deadlines grow with size, assume the 20 MB limit when unknown, and stay capped
#[test]
fn transfer_deadlines_grow_with_size_assume_20mb_when_unknown_and_stay_capped() {
    let small = telegram_transfer_timeout_ms(Some(0.0));
    let medium = telegram_transfer_timeout_ms(Some((5 * 1024 * 1024) as f64));
    let limit = telegram_transfer_timeout_ms(Some((20 * 1024 * 1024) as f64));
    assert!(small < medium && medium < limit);
    assert_eq!(telegram_transfer_timeout_ms(None), limit);
    assert_eq!(telegram_transfer_timeout_ms(Some(f64::NAN)), limit);
    assert_eq!(telegram_transfer_timeout_ms(Some((2u64 * 1024 * 1024 * 1024) as f64)), 10 * 60_000);
}
