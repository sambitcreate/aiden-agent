//! Real-binary (`CARGO_BIN_EXE_aiden-server`) end-to-end tests proving the shipped binary
//! completes:
//! 1. A paired-phone HTTPS chat turn (receiving streamed assistant text from a local fake provider).
//! 2. An `/mcp` `aiden_chat_start` turn.
//! 3. An unattended LLM `schedule run`.
//! 4. `telegram disable` persisting `"telegramEnabled": false`, plus `auth login` stdin / argv
//!    rejection and `provider list` not creating an empty `auth.json`.

use std::fs;
use std::io::Write as _;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use aiden_server::serve_lifetime::atomic_json;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use tokio::time::{Instant, sleep};
use tokio_util::sync::CancellationToken;

use crate::support::{Sandbox, parse_cli_json, remote_https_request, rustls_pemfile_certs};

const FAKE_REPLY: &str = "Hello from real aiden-server binary!";

struct FakeOpenAiServer {
    port: u16,
    cancel: CancellationToken,
}

impl FakeOpenAiServer {
    async fn start(reply_text: &'static str) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("bind fake OpenAI provider");
        let port = listener.local_addr().unwrap().port();
        let cancel = CancellationToken::new();
        let cancel_bg = cancel.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = cancel_bg.cancelled() => break,
                    accepted = listener.accept() => {
                        let Ok((mut stream, _)) = accepted else { break; };
                        tokio::spawn(async move {
                            let mut buf = Vec::new();
                            let mut tmp = [0u8; 4096];
                            let mut expected_total: Option<usize> = None;
                            while let Ok(n) = stream.read(&mut tmp).await {
                                if n == 0 {
                                    break;
                                }
                                buf.extend_from_slice(&tmp[..n]);
                                if expected_total.is_none()
                                    && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                                {
                                    let head = String::from_utf8_lossy(&buf[..pos]);
                                    let content_len = head
                                        .lines()
                                        .find_map(|line| {
                                            let (k, v) = line.split_once(':')?;
                                            if k.eq_ignore_ascii_case("content-length") {
                                                v.trim().parse::<usize>().ok()
                                            } else {
                                                None
                                            }
                                        })
                                        .unwrap_or(0);
                                    expected_total = Some(pos + 4 + content_len);
                                }
                                if let Some(total) = expected_total
                                    && buf.len() >= total
                                {
                                    break;
                                }
                            }
                            if buf.is_empty() {
                                return;
                            }
                            let req = String::from_utf8_lossy(&buf);
                            let is_stream = req.contains("\"stream\":true") || req.contains("\"stream\": true");
                            if is_stream {
                                let chunk1 = json!({
                                    "id": "chatcmpl-e2e-1",
                                    "object": "chat.completion.chunk",
                                    "created": 1_700_000_000,
                                    "model": "e2e-model",
                                    "choices": [{
                                        "index": 0,
                                        "delta": { "role": "assistant", "content": reply_text },
                                        "finish_reason": null
                                    }]
                                });
                                let chunk2 = json!({
                                    "id": "chatcmpl-e2e-1",
                                    "object": "chat.completion.chunk",
                                    "created": 1_700_000_000,
                                    "model": "e2e-model",
                                    "choices": [{
                                        "index": 0,
                                        "delta": {},
                                        "finish_reason": "stop"
                                    }],
                                    "usage": {
                                        "prompt_tokens": 12,
                                        "completion_tokens": 7,
                                        "total_tokens": 19
                                    }
                                });
                                let body = format!("data: {chunk1}\n\ndata: {chunk2}\n\ndata: [DONE]\n\n");
                                let resp = format!(
                                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                    body.len()
                                );
                                drop(stream.write_all(resp.as_bytes()).await);
                            } else {
                                let body = json!({
                                    "id": "chatcmpl-e2e-1",
                                    "object": "chat.completion",
                                    "created": 1_700_000_000,
                                    "model": "e2e-model",
                                    "choices": [{
                                        "index": 0,
                                        "message": { "role": "assistant", "content": reply_text },
                                        "finish_reason": "stop"
                                    }],
                                    "usage": {
                                        "prompt_tokens": 12,
                                        "completion_tokens": 7,
                                        "total_tokens": 19
                                    }
                                })
                                .to_string();
                                let resp = format!(
                                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                    body.len()
                                );
                                drop(stream.write_all(resp.as_bytes()).await);
                            }
                        });
                    }
                }
            }
        });
        Self { port, cancel }
    }
}

impl Drop for FakeOpenAiServer {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

async fn remote_https_request_with_headers(
    agent_dir: &std::path::Path,
    port: u16,
    method: &str,
    path: &str,
    bearer: Option<&str>,
    extra_headers: &[(&str, &str)],
    body: Option<&str>,
) -> (u16, String) {
    let ca_pem = fs::read(agent_dir.join("remote-tls").join("ca-certificate.pem")).expect("read ca-certificate.pem");
    let mut certs = rustls::RootCertStore::empty();
    let mut cursor = std::io::Cursor::new(ca_pem);
    for cert in rustls_pemfile_certs(&mut cursor) {
        certs.add(cert).expect("add CA cert");
    }
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(aiden_remote_tls::ring_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(certs)
        .with_no_client_auth();
    let connector = tokio_rustls::TlsConnector::from(Arc::new(config));
    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.expect("TCP connect to Remote");
    let server_name = rustls::pki_types::ServerName::try_from("localhost".to_owned()).unwrap();
    let mut tls = connector.connect(server_name, tcp).await.expect("TLS handshake");
    let body_str = body.unwrap_or("");
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAiden-Protocol-Version: 1\r\nConnection: close\r\n"
    );
    if body.is_some() {
        req.push_str(&format!("Content-Type: application/json\r\nContent-Length: {}\r\n", body_str.len()));
    }
    if let Some(tok) = bearer {
        req.push_str(&format!("Authorization: Bearer {tok}\r\n"));
    }
    for (k, v) in extra_headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    if body.is_some() {
        req.push_str(body_str);
    }
    tls.write_all(req.as_bytes()).await.unwrap();
    let mut response = Vec::new();
    tls.read_to_end(&mut response).await.unwrap();
    let text = String::from_utf8_lossy(&response);
    let (head, resp_body) = text.split_once("\r\n\r\n").expect("HTTP separator");
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .expect("HTTP status");
    let decoded_body = if head.to_ascii_lowercase().contains("transfer-encoding: chunked") {
        decode_chunked(resp_body)
    } else {
        resp_body.to_owned()
    };
    (status, decoded_body)
}

async fn remote_https_post_with_headers(
    agent_dir: &std::path::Path,
    port: u16,
    path: &str,
    bearer: Option<&str>,
    extra_headers: &[(&str, &str)],
    body: &str,
) -> (u16, String) {
    remote_https_request_with_headers(agent_dir, port, "POST", path, bearer, extra_headers, Some(body)).await
}

fn decode_chunked(raw: &str) -> String {
    let mut out = String::new();
    let mut rest = raw;
    while let Some((len_hex, after_len)) = rest.split_once("\r\n") {
        let len = usize::from_str_radix(len_hex.trim(), 16).unwrap_or(0);
        if len == 0 {
            break;
        }
        if after_len.len() < len {
            out.push_str(after_len);
            break;
        }
        out.push_str(&after_len[..len]);
        rest = after_len[len..].strip_prefix("\r\n").unwrap_or("");
    }
    out
}

async fn mcp_call(agent_dir: &std::path::Path, url: &url::Url, token: &str, name: &str, arguments: Value) -> Value {
    let payload = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": name, "arguments": arguments }
    })
    .to_string();
    let port = url.port_or_known_default().unwrap();
    let path = url.path();
    let (status, body) = if url.scheme() == "https" {
        remote_https_post_with_headers(
            agent_dir,
            port,
            path,
            Some(token),
            &[("Accept", "application/json, text/event-stream")],
            &payload,
        )
        .await
    } else {
        let mut tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.expect("TCP connect to MCP");
        let req = format!(
            "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nAccept: application/json, text/event-stream\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
            payload.len()
        );
        tcp.write_all(req.as_bytes()).await.unwrap();
        let mut response = Vec::new();
        tcp.read_to_end(&mut response).await.unwrap();
        let text = String::from_utf8_lossy(&response);
        let (head, resp_body) = text.split_once("\r\n\r\n").expect("HTTP separator");
        let code = head
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|s| s.parse::<u16>().ok())
            .expect("HTTP status");
        let decoded = if head.to_ascii_lowercase().contains("transfer-encoding: chunked") {
            decode_chunked(resp_body)
        } else {
            resp_body.to_owned()
        };
        (code, decoded)
    };
    assert_eq!(status, 200, "MCP tools/call {name} returned {status}: {body}");
    // Response may be direct JSON or SSE (`data: {...}`).
    let parsed: Value = if body.trim_start().starts_with('{') {
        serde_json::from_str(&body).unwrap_or_else(|e| panic!("invalid MCP JSON ({e}): {body}"))
    } else {
        let data_line = body
            .lines()
            .find_map(|line| line.strip_prefix("data: ").or_else(|| line.strip_prefix("data:")))
            .unwrap_or_else(|| panic!("missing SSE data line in MCP response: {body}"));
        serde_json::from_str(data_line.trim()).unwrap_or_else(|e| panic!("invalid MCP SSE JSON ({e}): {data_line}"))
    };
    let result = parsed.get("result").unwrap_or_else(|| panic!("MCP error for {name}: {parsed}"));
    if let Some(structured) = result.get("structuredContent") {
        return structured.clone();
    }
    let text = result["content"][0]["text"].as_str().unwrap_or("");
    serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_owned()))
}

#[tokio::test(flavor = "multi_thread")]
async fn real_binary_completes_phone_chat_mcp_chat_and_llm_schedule() {
    let fake_provider = FakeOpenAiServer::start(FAKE_REPLY).await;
    let mut box_env = Sandbox::new("aiden-e2e-real-bin-");
    box_env.stop_server_on_drop();

    // Seed custom OpenAI-compatible provider pointing at our local loopback fake provider.
    atomic_json(
        &box_env.agent_dir.join("models.json"),
        &json!({
            "providers": {
                "custom-e2e": {
                    "api": "openai-completions",
                    "baseUrl": format!("http://127.0.0.1:{}/v1", fake_provider.port),
                    "apiKey": "test-e2e-key",
                    "models": [{
                        "id": "e2e-model",
                        "name": "E2E Model",
                        "api": "openai-completions",
                        "contextWindow": 32000,
                        "maxTokens": 4096
                    }]
                }
            }
        }),
    )
    .unwrap();

    // Start the REAL `aiden-server` binary.
    let mut server =
        box_env.start_foreground(&["serve", "--no-pair", "--no-bonjour"], None, "Aiden Remote listening").await;

    // Create a workspace and grant full access via the real binary.
    let project = box_env.root_path.join("project");
    fs::create_dir_all(&project).unwrap();
    let ws = parse_cli_json(&box_env.run_cli(&["workspace", "add", project.to_str().unwrap()], None));
    let ws_id = ws["id"].as_str().unwrap().to_owned();
    let ws_full = parse_cli_json(&box_env.run_cli(&["workspace", "access", &ws_id, "full"], None));
    assert_eq!(ws_full["access"], json!("full"));

    let status = parse_cli_json(&box_env.run_cli(&["remote", "status"], None));
    let lan_port = u16::try_from(status["lanPort"].as_u64().unwrap()).unwrap();

    // -------------------------------------------------------------------------
    // 1. Paired-phone HTTPS chat turn (receiving streamed assistant text)
    // -------------------------------------------------------------------------
    let pair = parse_cli_json(&box_env.run_cli(&["remote", "pair", "lan"], None));
    let secret = pair["bootstrap"]["secret"].as_str().unwrap().to_owned();
    let exchange_body = json!({
        "secret": secret,
        "deviceName": "E2E iPhone",
        "deviceType": "iphone",
        "clientVersion": "1.0.0"
    })
    .to_string();
    let (ex_status, ex_resp) = remote_https_request(
        &box_env.agent_dir,
        lan_port,
        "POST",
        "/api/aiden/v1/pairing/exchange",
        None,
        Some(&exchange_body),
    )
    .await;
    assert_eq!(ex_status, 200, "pairing exchange failed: {ex_resp}");
    let paired: Value = serde_json::from_str(&ex_resp).unwrap();
    let phone_token = paired["credential"].as_str().unwrap().to_owned();

    // Verify GET /api/aiden/v1/models returns { providers, defaults } from the real runtime.
    let (models_status, models_body) =
        remote_https_request(&box_env.agent_dir, lan_port, "GET", "/api/aiden/v1/models", Some(&phone_token), None)
            .await;
    assert_eq!(models_status, 200, "GET /models failed: {models_body}");
    let models_json: Value = serde_json::from_str(&models_body).unwrap();
    assert!(
        models_json["providers"]
            .as_array()
            .is_some_and(|list| list.iter().any(|p| p["id"].as_str() == Some("custom-e2e"))),
        "expected custom-e2e provider in GET /models: {models_json}"
    );
    assert!(models_json.get("defaults").is_some(), "expected defaults in GET /models: {models_json}");

    // Create a chat and start a turn over HTTPS.
    let create_chat_body = json!({
        "workspaceId": ws_id,
        "providerId": "custom-e2e",
        "modelId": "e2e-model"
    })
    .to_string();
    let (chat_status, chat_resp) = remote_https_post_with_headers(
        &box_env.agent_dir,
        lan_port,
        "/api/aiden/v1/chats",
        Some(&phone_token),
        &[("Idempotency-Key", "e2e-create-chat-0001")],
        &create_chat_body,
    )
    .await;
    assert_eq!(chat_status, 201, "POST /chats failed ({chat_status}): {chat_resp}");
    let chat_created: Value = serde_json::from_str(&chat_resp).unwrap();
    let phone_chat_id =
        chat_created["id"].as_str().unwrap_or_else(|| panic!("missing chat id in {chat_created}")).to_owned();

    let send_body = json!({
        "text": "Say hello to the phone"
    })
    .to_string();
    let (send_status, send_resp) = remote_https_post_with_headers(
        &box_env.agent_dir,
        lan_port,
        &format!("/api/aiden/v1/chats/{phone_chat_id}/turns"),
        Some(&phone_token),
        &[("Idempotency-Key", "e2e-send-turn-0001")],
        &send_body,
    )
    .await;
    assert_eq!(send_status, 202, "POST turns failed ({send_status}): {send_resp}");

    let send_json: Value = serde_json::from_str(&send_resp).unwrap();
    let stream_id = send_json["streamId"].as_str().unwrap().to_owned();

    // Poll the chat transcript over HTTPS until the real assistant reply from our fake provider lands.
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut got_phone_reply = false;
    let mut last_body = String::new();
    while Instant::now() < deadline {
        let (get_status, get_body) = remote_https_request(
            &box_env.agent_dir,
            lan_port,
            "GET",
            &format!("/api/aiden/v1/chats/{phone_chat_id}/messages?limit=10"),
            Some(&phone_token),
            None,
        )
        .await;
        assert_eq!(get_status, 200, "GET chat messages failed: {get_body}");
        last_body = get_body;
        if last_body.contains(FAKE_REPLY) {
            got_phone_reply = true;
            break;
        }
        sleep(Duration::from_millis(50)).await;
    }
    if !got_phone_reply {
        let (s_status, s_body) = remote_https_request(
            &box_env.agent_dir,
            lan_port,
            "GET",
            &format!("/api/aiden/v1/streams/{stream_id}/events"),
            Some(&phone_token),
            None,
        )
        .await;
        panic!(
            "paired phone chat never received fake provider reply; stream({s_status})={s_body}; messages={last_body}; stderr={}",
            server.stderr()
        );
    }

    // -------------------------------------------------------------------------
    // 2. `/mcp` `aiden_chat_start` turn through the real binary
    // -------------------------------------------------------------------------
    let app_conn = parse_cli_json(&box_env.run_cli(&["apps", "connect", "E2E App", "--access", "supervised"], None));
    let mcp_token = app_conn["token"].as_str().unwrap().to_owned();
    let mcp_url_str = app_conn["server"]["url"].as_str().unwrap_or_else(|| panic!("missing server.url in {app_conn}"));
    let mcp_url = url::Url::parse(mcp_url_str).expect("parse app_conn.server.url");

    let started = mcp_call(
        &box_env.agent_dir,
        &mcp_url,
        &mcp_token,
        "aiden_chat_start",
        json!({
            "clientRequestId": "e2e-mcp-start-0001",
            "workspaceId": ws_id,
            "text": "Say hello over MCP",
            "providerId": "custom-e2e",
            "modelId": "e2e-model"
        }),
    )
    .await;
    let mcp_chat_id = started["chatId"].as_str().unwrap_or_else(|| panic!("no chatId: {started}")).to_owned();
    let mcp_run_id = started["runId"].as_str().unwrap_or_else(|| panic!("no runId: {started}")).to_owned();

    let mut run_state = json!({ "state": "running" });
    for _ in 0..20 {
        if run_state["state"] != "running" {
            break;
        }
        run_state = mcp_call(
            &box_env.agent_dir,
            &mcp_url,
            &mcp_token,
            "aiden_chat_wait",
            json!({ "chatId": mcp_chat_id, "runId": mcp_run_id, "timeoutSeconds": 5 }),
        )
        .await;
    }
    assert_eq!(run_state["state"], json!("done"), "MCP run did not finish cleanly: {run_state}");
    let transcript =
        mcp_call(&box_env.agent_dir, &mcp_url, &mcp_token, "aiden_chat_read", json!({ "chatId": mcp_chat_id })).await;
    assert!(transcript.to_string().contains(FAKE_REPLY), "MCP transcript missing reply: {transcript}");

    // -------------------------------------------------------------------------
    // 3. Unattended LLM `schedule run` through the real binary
    // -------------------------------------------------------------------------
    let task_file = box_env.root_path.join("llm-task.json");
    atomic_json(
        &task_file,
        &json!({
            "name": "E2E LLM Schedule",
            "cron": "0 9 * * *",
            "timezone": "UTC",
            "mode": "llm",
            "workspaceId": ws_id,
            "permission": "full",
            "providerId": "custom-e2e",
            "model": "e2e-model",
            "prompt": "Greet from schedule"
        }),
    )
    .unwrap();
    let saved = parse_cli_json(&box_env.run_cli(&["schedule", "save", task_file.to_str().unwrap()], None));
    let task_id = saved["id"].as_str().unwrap().to_owned();
    let run = parse_cli_json(&box_env.run_cli(&["schedule", "run", &task_id], None));
    assert_eq!(run["result"], json!("success"), "LLM schedule run failed: {run}");
    assert!(run["output"].as_str().unwrap_or("").contains(FAKE_REPLY), "LLM schedule output missing reply: {run}");

    server.send_sigterm();
    let _ = server.wait_exit().await;
    drop(Arc::new(fake_provider));
}

#[tokio::test(flavor = "multi_thread")]
async fn real_binary_telegram_disable_persists_telegram_enabled_false_and_cli_hygiene() {
    let box_env = Sandbox::new("aiden-e2e-cli-hygiene-");

    // 4. `telegram disable` persists `"telegramEnabled": false` in `<agentDir>/telegram.json`.
    let tg_path = box_env.agent_dir.join("telegram.json");
    atomic_json(&tg_path, &json!({ "telegramEnabled": true })).unwrap();
    let disabled = parse_cli_json(&box_env.run_cli(&["telegram", "disable"], None));
    assert_eq!(disabled["enabled"], json!(false), "telegram disable output: {disabled}");
    let persisted: Value = serde_json::from_str(&fs::read_to_string(&tg_path).unwrap()).unwrap();
    assert_eq!(persisted["telegramEnabled"], json!(false), "telegram.json on disk: {persisted}");

    // `provider list` must NOT create an empty `auth.json`.
    let providers = parse_cli_json(&box_env.run_cli(&["provider", "list"], None));
    assert!(providers.is_array(), "provider list must return an array: {providers}");
    assert!(!box_env.agent_dir.join("auth.json").exists(), "provider list must not create auth.json");

    // `auth login` refuses `--api-key` on argv, accepts OAuth for catalog OAuth providers
    // (such as `anthropic` — reaching the interactive TTY check in headless runs), and rejects
    // OAuth for API-key-only catalog providers (such as `cerebras`).
    let bad_auth = box_env.run_cli(&["auth", "login", "openai", "--api-key", "sk-secret-argv"], None);
    assert!(!bad_auth.status.success(), "auth login must reject --api-key on argv");
    let anthropic_oauth = box_env.run_cli(&["auth", "login", "anthropic", "oauth"], None);
    assert!(!anthropic_oauth.status.success(), "non-TTY oauth login should request a terminal");
    let anthropic_oauth_err = String::from_utf8_lossy(&anthropic_oauth.stderr);
    assert!(
        anthropic_oauth_err.contains("Interactive login needs a terminal"),
        "expected anthropic oauth to pass capability gate and reach TTY check, got: {anthropic_oauth_err}"
    );
    let bad_oauth = box_env.run_cli(&["auth", "login", "cerebras", "oauth"], None);
    assert!(!bad_oauth.status.success(), "cerebras (API-key-only) must not offer oauth login");
    let bad_oauth_err = String::from_utf8_lossy(&bad_oauth.stderr);
    assert!(
        bad_oauth_err.contains("does not offer oauth login"),
        "expected oauth-unsupported error for cerebras, got: {bad_oauth_err}"
    );

    // Local fake OpenAI `/v1/models` endpoint for validating API keys during `auth login`.
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("bind fake auth validator");
    let port = listener.local_addr().unwrap().port();
    let cancel = CancellationToken::new();
    let cancel_bg = cancel.clone();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                () = cancel_bg.cancelled() => break,
                accepted = listener.accept() => {
                    let Ok((mut stream, _)) = accepted else { break; };
                    tokio::spawn(async move {
                        let mut buf = [0u8; 4096];
                        let n = stream.read(&mut buf).await.unwrap_or(0);
                        let req = String::from_utf8_lossy(&buf[..n]);
                        let authorized = req
                            .lines()
                            .any(|l| l.eq_ignore_ascii_case("authorization: bearer sk-stdin-e2e-key"));
                        let (status, body) = if authorized {
                            ("200 OK", json!({ "data": [{ "id": "e2e-auth-model" }] }).to_string())
                        } else {
                            ("401 Unauthorized", json!({ "error": { "message": "invalid api key" } }).to_string())
                        };
                        let resp = format!(
                            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        drop(stream.write_all(resp.as_bytes()).await);
                    });
                }
            }
        }
    });

    atomic_json(
        &box_env.agent_dir.join("models.json"),
        &json!({
            "providers": {
                "custom-auth": {
                    "api": "openai-completions",
                    "baseUrl": format!("http://127.0.0.1:{port}/v1"),
                    "models": [{
                        "id": "e2e-auth-model",
                        "name": "E2E Auth Model",
                        "api": "openai-completions",
                        "contextWindow": 32000,
                        "maxTokens": 4096
                    }]
                }
            }
        }),
    )
    .unwrap();

    // Invalid API key MUST be rejected before committing `auth.json`.
    let mut bad_key_cmd = Command::new(env!("CARGO_BIN_EXE_aiden-server"));
    bad_key_cmd
        .args(["auth", "login", "custom-auth", "api_key"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env_clear();
    for (k, v) in box_env.env.iter() {
        bad_key_cmd.env(k, v);
    }
    let mut bad_child = bad_key_cmd.spawn().expect("spawn auth login invalid key");
    bad_child.stdin.take().unwrap().write_all(b"sk-wrong-key\n").unwrap();
    let bad_key_out = bad_child.wait_with_output().unwrap();
    assert!(!bad_key_out.status.success(), "auth login must reject invalid API key");
    assert!(!box_env.agent_dir.join("auth.json").exists(), "rejected API key must not create auth.json");

    // Valid API key passes `/v1/models` validation and commits encrypted `auth.json`.
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_aiden-server"));
    cmd.args(["auth", "login", "custom-auth", "api_key"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env_clear();
    for (k, v) in box_env.env.iter() {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().expect("spawn auth login");
    child.stdin.take().unwrap().write_all(b"sk-stdin-e2e-key\n").unwrap();
    let auth_out = child.wait_with_output().unwrap();
    let auth_json = parse_cli_json(&auth_out);
    assert_eq!(auth_json["signedIn"], json!(true));
    assert!(box_env.agent_dir.join("auth.json").exists());
    cancel.cancel();
}

#[tokio::test(flavor = "multi_thread")]
async fn real_binary_delete_chat_stops_running_turn_and_purges_journal_and_subagents() {
    use sha2::{Digest as _, Sha256};
    use std::sync::atomic::{AtomicBool, Ordering};

    // Slow streaming OpenAI-compatible server that signals when a turn is in-flight and holds
    // the stream open until the client cancels/closes the socket.
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("bind slow fake provider");
    let port = listener.local_addr().unwrap().port();
    let cancel = CancellationToken::new();
    let cancel_bg = cancel.clone();
    let turn_started = Arc::new(AtomicBool::new(false));
    let turn_started_bg = Arc::clone(&turn_started);
    let provider_disconnected = Arc::new(AtomicBool::new(false));
    let provider_disconnected_bg = Arc::clone(&provider_disconnected);

    tokio::spawn(async move {
        loop {
            tokio::select! {
                () = cancel_bg.cancelled() => break,
                accepted = listener.accept() => {
                    let Ok((mut stream, _)) = accepted else { break; };
                    let started = Arc::clone(&turn_started_bg);
                    let disc = Arc::clone(&provider_disconnected_bg);
                    let cancel_conn = cancel_bg.clone();
                    tokio::spawn(async move {
                        let mut buf = Vec::new();
                        let mut tmp = [0u8; 4096];
                        let mut expected_total: Option<usize> = None;
                        while let Ok(n) = stream.read(&mut tmp).await {
                            if n == 0 {
                                break;
                            }
                            buf.extend_from_slice(&tmp[..n]);
                            if expected_total.is_none()
                                && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                            {
                                let head = String::from_utf8_lossy(&buf[..pos]);
                                let content_len = head
                                    .lines()
                                    .find_map(|line| {
                                        let (k, v) = line.split_once(':')?;
                                        if k.eq_ignore_ascii_case("content-length") {
                                            v.trim().parse::<usize>().ok()
                                        } else {
                                            None
                                        }
                                    })
                                    .unwrap_or(0);
                                expected_total = Some(pos + 4 + content_len);
                            }
                            if let Some(total) = expected_total
                                && buf.len() >= total
                            {
                                break;
                            }
                        }
                        // Send SSE headers + first delta so the turn is actively streaming, then wait.
                        let chunk1 = json!({
                            "id": "chatcmpl-slow-1",
                            "object": "chat.completion.chunk",
                            "created": 1_700_000_000,
                            "model": "slow-model",
                            "choices": [{
                                "index": 0,
                                "delta": { "role": "assistant", "content": "Thinking slowly..." },
                                "finish_reason": null
                            }]
                        });
                        let head = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\n\r\ndata: {chunk1}\n\n"
                        );
                        if stream.write_all(head.as_bytes()).await.is_err() {
                            return;
                        }
                        drop(stream.flush().await);
                        started.store(true, Ordering::SeqCst);
                        // Periodically send SSE keepalive comments until the peer closes the connection.
                        loop {
                            tokio::select! {
                                () = cancel_conn.cancelled() => break,
                                () = sleep(Duration::from_millis(50)) => {
                                    if stream.write_all(b": keepalive\n\n").await.is_err() {
                                        disc.store(true, Ordering::SeqCst);
                                        break;
                                    }
                                    if stream.flush().await.is_err() {
                                        disc.store(true, Ordering::SeqCst);
                                        break;
                                    }
                                }
                            }
                        }
                    });
                }
            }
        }
    });

    let mut box_env = Sandbox::new("aiden-e2e-delete-chat-");
    box_env.stop_server_on_drop();
    atomic_json(
        &box_env.agent_dir.join("models.json"),
        &json!({
            "providers": {
                "custom-slow": {
                    "api": "openai-completions",
                    "baseUrl": format!("http://127.0.0.1:{port}/v1"),
                    "apiKey": "test-slow-key",
                    "models": [{
                        "id": "slow-model",
                        "name": "Slow Model",
                        "api": "openai-completions",
                        "contextWindow": 32000,
                        "maxTokens": 4096
                    }]
                }
            }
        }),
    )
    .unwrap();

    let mut server =
        box_env.start_foreground(&["serve", "--no-pair", "--no-bonjour"], None, "Aiden Remote listening").await;

    let project = box_env.root_path.join("project");
    fs::create_dir_all(&project).unwrap();
    let ws = parse_cli_json(&box_env.run_cli(&["workspace", "add", project.to_str().unwrap()], None));
    let ws_id = ws["id"].as_str().unwrap().to_owned();
    let status = parse_cli_json(&box_env.run_cli(&["remote", "status"], None));
    let lan_port = u16::try_from(status["lanPort"].as_u64().unwrap()).unwrap();

    let pair = parse_cli_json(&box_env.run_cli(&["remote", "pair", "lan"], None));
    let secret = pair["bootstrap"]["secret"].as_str().unwrap().to_owned();
    let (ex_status, ex_resp) = remote_https_request(
        &box_env.agent_dir,
        lan_port,
        "POST",
        "/api/aiden/v1/pairing/exchange",
        None,
        Some(
            &json!({
                "secret": secret,
                "deviceName": "Delete E2E iPhone",
                "deviceType": "iphone",
                "clientVersion": "1.0.0"
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(ex_status, 200, "pairing failed: {ex_resp}");
    let phone_token = serde_json::from_str::<Value>(&ex_resp).unwrap()["credential"].as_str().unwrap().to_owned();

    // Create a chat.
    let (chat_status, chat_resp) = remote_https_post_with_headers(
        &box_env.agent_dir,
        lan_port,
        "/api/aiden/v1/chats",
        Some(&phone_token),
        &[("Idempotency-Key", "e2e-del-create-0001")],
        &json!({
            "workspaceId": ws_id,
            "providerId": "custom-slow",
            "modelId": "slow-model"
        })
        .to_string(),
    )
    .await;
    assert_eq!(chat_status, 201, "create chat failed: {chat_resp}");
    let chat_json: Value = serde_json::from_str(&chat_resp).unwrap();
    let chat_id = chat_json["id"].as_str().unwrap().to_owned();

    // Seed Bot subagent history and background subagent fork overflow; the Pi journal itself
    // will be created by the live daemon when the turn starts.
    let mut hasher = Sha256::new();
    hasher.update(chat_id.as_bytes());
    let chat_hash: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
    let journal_path = box_env.agent_dir.join("daemon-chats").join("journals").join(format!("{chat_hash}.jsonl"));
    let bot_subagent_dir = box_env.agent_dir.join("bot-subagent-history").join(&chat_hash);
    fs::create_dir_all(&bot_subagent_dir).unwrap();
    fs::write(bot_subagent_dir.join("runs.json"), "[]").unwrap();
    let fork_overflow_dir = box_env.agent_dir.join("subagent-forks").join(&chat_hash);
    fs::create_dir_all(&fork_overflow_dir).unwrap();
    fs::write(fork_overflow_dir.join("overflow.json"), "{}").unwrap();

    // Start a turn on the chat and wait until the fake provider confirms the turn is actively running.
    let (send_status, send_resp) = remote_https_post_with_headers(
        &box_env.agent_dir,
        lan_port,
        &format!("/api/aiden/v1/chats/{chat_id}/turns"),
        Some(&phone_token),
        &[("Idempotency-Key", "e2e-del-turn-0001")],
        &json!({ "text": "Start a long streaming turn" }).to_string(),
    )
    .await;
    assert_eq!(send_status, 202, "POST turns failed: {send_resp}");
    let start_deadline = Instant::now() + Duration::from_secs(5);
    while !turn_started.load(Ordering::SeqCst) && Instant::now() < start_deadline {
        sleep(Duration::from_millis(20)).await;
    }
    assert!(
        turn_started.load(Ordering::SeqCst),
        "provider should receive the in-flight turn; stderr={}",
        server.stderr()
    );
    assert!(journal_path.exists(), "live turn must create Pi journal at {}", journal_path.display());

    // Fetch current revision after the user message landed, then DELETE the chat while the turn runs.
    let (get_status, get_resp) = remote_https_request(
        &box_env.agent_dir,
        lan_port,
        "GET",
        &format!("/api/aiden/v1/chats/{chat_id}"),
        Some(&phone_token),
        None,
    )
    .await;
    assert_eq!(get_status, 200, "GET chat failed: {get_resp}");
    let current_rev = serde_json::from_str::<Value>(&get_resp).unwrap()["revision"].as_str().unwrap().to_owned();

    let (del_status, del_resp) = remote_https_request_with_headers(
        &box_env.agent_dir,
        lan_port,
        "DELETE",
        &format!("/api/aiden/v1/chats/{chat_id}"),
        Some(&phone_token),
        &[("If-Match", &current_rev)],
        None,
    )
    .await;
    assert_eq!(del_status, 204, "DELETE chat failed ({del_status}): {del_resp}");

    // The in-flight turn must stop (provider stream closed), the chat must be 404, and the journal
    // + Bot subagent history + background subagent fork overflows must all be gone from disk!
    let disc_deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < disc_deadline && !provider_disconnected.load(Ordering::SeqCst) {
        sleep(Duration::from_millis(30)).await;
    }
    assert!(provider_disconnected.load(Ordering::SeqCst), "running turn was not cancelled when chat was deleted");

    let (after_status, _) = remote_https_request(
        &box_env.agent_dir,
        lan_port,
        "GET",
        &format!("/api/aiden/v1/chats/{chat_id}"),
        Some(&phone_token),
        None,
    )
    .await;
    assert_eq!(after_status, 404, "deleted chat must return 404");
    assert!(!journal_path.exists(), "Pi journal must be deleted: {}", journal_path.display());
    assert!(!bot_subagent_dir.exists(), "Bot subagent history must be deleted: {}", bot_subagent_dir.display());
    assert!(!fork_overflow_dir.exists(), "background subagent fork overflow must be deleted");

    // Tombstone must be cleared once deletion cleanup succeeds.
    let tombstones_path = box_env.agent_dir.join("daemon-chat-deletions.json");
    if tombstones_path.exists() {
        let tombstones: Value = serde_json::from_str(&fs::read_to_string(&tombstones_path).unwrap()).unwrap();
        let still_present = tombstones.as_array().is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some(&chat_id)));
        assert!(!still_present, "chat deletion tombstone must be cleared after cleanup: {tombstones}");
    }

    server.send_sigterm();
    let _ = server.wait_exit().await;
    cancel.cancel();
}

#[tokio::test(flavor = "multi_thread")]
async fn real_binary_telegram_update_turn_sends_reply_via_fake_telegram_api() {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};

    const TG_REPLY: &str = "Hello from Telegram real binary!";
    let fake_provider = FakeOpenAiServer::start(TG_REPLY).await;

    // Local fake Telegram Bot API (`AIDEN_TELEGRAM_API_BASE`).
    let tg_listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("bind fake Telegram API");
    let tg_port = tg_listener.local_addr().unwrap().port();
    let tg_cancel = CancellationToken::new();
    let tg_cancel_bg = tg_cancel.clone();
    let delivered_update = Arc::new(AtomicBool::new(false));
    let delivered_update_bg = Arc::clone(&delivered_update);
    let sent_messages: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let sent_messages_bg = Arc::clone(&sent_messages);

    tokio::spawn(async move {
        loop {
            tokio::select! {
                () = tg_cancel_bg.cancelled() => break,
                accepted = tg_listener.accept() => {
                    let Ok((mut stream, _)) = accepted else { break; };
                    let delivered = Arc::clone(&delivered_update_bg);
                    let sent = Arc::clone(&sent_messages_bg);
                    let cancel_conn = tg_cancel_bg.clone();
                    tokio::spawn(async move {
                        let mut buf = Vec::new();
                        let mut tmp = [0u8; 4096];
                        let mut expected_total: Option<usize> = None;
                        while let Ok(n) = stream.read(&mut tmp).await {
                            if n == 0 {
                                break;
                            }
                            buf.extend_from_slice(&tmp[..n]);
                            if expected_total.is_none()
                                && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                            {
                                let head = String::from_utf8_lossy(&buf[..pos]);
                                let content_len = head
                                    .lines()
                                    .find_map(|line| {
                                        let (k, v) = line.split_once(':')?;
                                        if k.eq_ignore_ascii_case("content-length") {
                                            v.trim().parse::<usize>().ok()
                                        } else {
                                            None
                                        }
                                    })
                                    .unwrap_or(0);
                                expected_total = Some(pos + 4 + content_len);
                            }
                            if let Some(total) = expected_total
                                && buf.len() >= total
                            {
                                break;
                            }
                        }
                        if buf.is_empty() {
                            return;
                        }
                        let raw = String::from_utf8_lossy(&buf);
                        let (head, body_str) = raw.split_once("\r\n\r\n").unwrap_or((&raw, ""));
                        let path = head.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("");
                        let method = path.rsplit('/').next().unwrap_or("").split('?').next().unwrap_or("");
                        let parsed_body: Value = serde_json::from_str(body_str).unwrap_or_else(|_| json!({}));

                        let resp_json = match method {
                            "getMe" => json!({
                                "ok": true,
                                "result": {
                                    "id": 999_001,
                                    "is_bot": true,
                                    "first_name": "AidenTestBot",
                                    "username": "aiden_e2e_bot"
                                }
                            }),
                            "getUpdates" => {
                                if !delivered.swap(true, Ordering::SeqCst) {
                                    json!({
                                        "ok": true,
                                        "result": [{
                                            "update_id": 1001,
                                            "message": {
                                                "message_id": 1,
                                                "date": 1_700_000_000,
                                                "chat": { "id": 4242, "type": "private" },
                                                "from": { "id": 4242, "is_bot": false, "first_name": "Alice" },
                                                "text": "Hello Aiden from Telegram"
                                            }
                                        }]
                                    })
                                } else {
                                    tokio::select! {
                                        () = cancel_conn.cancelled() => return,
                                        () = sleep(Duration::from_millis(80)) => {}
                                    }
                                    json!({ "ok": true, "result": [] })
                                }
                            }
                            "sendMessage" | "sendRichMessage" | "editMessageText" => {
                                sent.lock().unwrap().push(parsed_body.clone());
                                let text = parsed_body
                                    .get("text")
                                    .or_else(|| parsed_body.get("rich_message").and_then(|r| r.get("markdown")))
                                    .cloned()
                                    .unwrap_or(json!(""));
                                json!({
                                    "ok": true,
                                    "result": {
                                        "message_id": 2,
                                        "date": 1_700_000_001,
                                        "chat": { "id": 4242, "type": "private" },
                                        "text": text
                                    }
                                })
                            }
                            _ => json!({ "ok": true, "result": true }),
                        };
                        let resp_body = resp_json.to_string();
                        let http = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                            resp_body.len()
                        );
                        drop(stream.write_all(http.as_bytes()).await);
                    });
                }
            }
        }
    });

    let mut box_env = Sandbox::new("aiden-e2e-telegram-");
    box_env.stop_server_on_drop();
    box_env.env = box_env
        .env
        .clone()
        .with("AIDEN_TELEGRAM_TOKEN", "123456:E2E-TEST-TOKEN")
        .with("AIDEN_TELEGRAM_API_BASE", format!("http://127.0.0.1:{tg_port}"));

    atomic_json(
        &box_env.agent_dir.join("models.json"),
        &json!({
            "providers": {
                "custom-e2e": {
                    "api": "openai-completions",
                    "baseUrl": format!("http://127.0.0.1:{}/v1", fake_provider.port),
                    "apiKey": "test-e2e-key",
                    "models": [{
                        "id": "e2e-model",
                        "name": "E2E Model",
                        "api": "openai-completions",
                        "contextWindow": 32000,
                        "maxTokens": 4096
                    }]
                }
            }
        }),
    )
    .unwrap();

    let project = box_env.root_path.join("project");
    fs::create_dir_all(&project).unwrap();
    let ws = parse_cli_json(&box_env.run_cli(&["workspace", "add", project.to_str().unwrap()], None));
    let ws_id = ws["id"].as_str().unwrap().to_owned();
    let ws_full = parse_cli_json(&box_env.run_cli(&["workspace", "access", &ws_id, "full"], None));
    assert_eq!(ws_full["access"], json!("full"));

    atomic_json(
        &box_env.agent_dir.join("telegram.json"),
        &json!({
            "telegramEnabled": true,
            "telegramAllowedUserId": 4242,
            "telegramProviderId": "custom-e2e",
            "telegramModel": "e2e-model",
            "telegramWorkspaceId": ws_id
        }),
    )
    .unwrap();

    let mut server =
        box_env.start_foreground(&["serve", "--no-remote", "--no-pair", "--no-bonjour"], None, "listening at").await;

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut got_reply = false;
    while Instant::now() < deadline {
        if sent_messages.lock().unwrap().iter().any(|m| {
            m["chat_id"] == json!(4242)
                && (m["text"].as_str().unwrap_or("").contains(TG_REPLY)
                    || m["rich_message"]["markdown"].as_str().unwrap_or("").contains(TG_REPLY))
        }) {
            got_reply = true;
            break;
        }
        sleep(Duration::from_millis(50)).await;
    }
    assert!(
        got_reply,
        "Telegram real-binary turn never sent provider reply via fake Telegram API; sent={:?}; stderr={}",
        *sent_messages.lock().unwrap(),
        server.stderr()
    );

    server.send_sigterm();
    let _ = server.wait_exit().await;
    tg_cancel.cancel();
    drop(fake_provider);
}

#[tokio::test(flavor = "multi_thread")]
async fn real_binary_durable_bot_commands_preserve_history_refuse_unbound_model_and_pause() {
    use std::sync::Mutex;

    // Recording fake OpenAI server that captures every incoming request body and replies with
    // distinct text per turn.
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("bind recording fake provider");
    let port = listener.local_addr().unwrap().port();
    let cancel = CancellationToken::new();
    let cancel_bg = cancel.clone();
    let recorded_requests: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let recorded_bg = Arc::clone(&recorded_requests);

    tokio::spawn(async move {
        loop {
            tokio::select! {
                () = cancel_bg.cancelled() => break,
                accepted = listener.accept() => {
                    let Ok((mut stream, _)) = accepted else { break; };
                    let rec = Arc::clone(&recorded_bg);
                    tokio::spawn(async move {
                        let mut buf = Vec::new();
                        let mut tmp = [0u8; 4096];
                        let mut expected_total: Option<usize> = None;
                        while let Ok(n) = stream.read(&mut tmp).await {
                            if n == 0 {
                                break;
                            }
                            buf.extend_from_slice(&tmp[..n]);
                            if expected_total.is_none()
                                && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                            {
                                let head = String::from_utf8_lossy(&buf[..pos]);
                                let content_len = head
                                    .lines()
                                    .find_map(|line| {
                                        let (k, v) = line.split_once(':')?;
                                        if k.eq_ignore_ascii_case("content-length") {
                                            v.trim().parse::<usize>().ok()
                                        } else {
                                            None
                                        }
                                    })
                                    .unwrap_or(0);
                                expected_total = Some(pos + 4 + content_len);
                            }
                            if let Some(total) = expected_total
                                && buf.len() >= total
                            {
                                break;
                            }
                        }
                        let raw = String::from_utf8_lossy(&buf);
                        let body_str = raw.split_once("\r\n\r\n").map_or("", |(_, b)| b);
                        let parsed: Value = serde_json::from_str(body_str).unwrap_or(Value::Null);
                        let call_num = {
                            let mut guard = rec.lock().unwrap();
                            guard.push(parsed);
                            guard.len()
                        };
                        let reply = format!("Durable Bot reply #{call_num}");
                        let chunk1 = json!({
                            "id": format!("chatcmpl-bot-{call_num}"),
                            "object": "chat.completion.chunk",
                            "created": 1_700_000_000,
                            "model": "e2e-model",
                            "choices": [{
                                "index": 0,
                                "delta": { "role": "assistant", "content": reply },
                                "finish_reason": null
                            }]
                        });
                        let chunk2 = json!({
                            "id": format!("chatcmpl-bot-{call_num}"),
                            "object": "chat.completion.chunk",
                            "created": 1_700_000_000,
                            "model": "e2e-model",
                            "choices": [{
                                "index": 0,
                                "delta": {},
                                "finish_reason": "stop"
                            }]
                        });
                        let body = format!("data: {chunk1}\n\ndata: {chunk2}\n\ndata: [DONE]\n\n");
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        drop(stream.write_all(resp.as_bytes()).await);
                    });
                }
            }
        }
    });

    let mut box_env = Sandbox::new("aiden-e2e-durable-bots-");
    box_env.stop_server_on_drop();
    atomic_json(
        &box_env.agent_dir.join("models.json"),
        &json!({
            "providers": {
                "custom-e2e": {
                    "api": "openai-completions",
                    "baseUrl": format!("http://127.0.0.1:{port}/v1"),
                    "apiKey": "test-e2e-key",
                    "models": [{
                        "id": "e2e-model",
                        "name": "E2E Model",
                        "api": "openai-completions",
                        "contextWindow": 32000,
                        "maxTokens": 4096
                    }]
                }
            }
        }),
    )
    .unwrap();

    let mut server =
        box_env.start_foreground(&["serve", "--no-remote", "--no-pair", "--no-bonjour"], None, "listening at").await;

    // 1. Acknowledge owner notice and enable durable Bots through the real binary.
    let ack = parse_cli_json(&box_env.run_cli(&["bots", "acknowledge", "acknowledge"], None));
    assert_eq!(ack["acceptedDecision"], json!("continue_full"), "ack={ack}");
    assert_eq!(ack["requiresAcknowledgement"], json!(false), "ack={ack}");
    let enabled = parse_cli_json(&box_env.run_cli(&["bots", "enable-durable"], None));
    assert_eq!(enabled["enabled"], json!(true), "enable-durable={enabled}");

    // 2. Unbound Bot (no provider/model) MUST be refused with 0 provider calls!
    let unbound_file = box_env.root_path.join("unbound-bot.json");
    atomic_json(&unbound_file, &json!({ "name": "UnboundBot", "instructions": "Be brief" })).unwrap();
    let unbound_bot = parse_cli_json(&box_env.run_cli(&["bots", "create", unbound_file.to_str().unwrap()], None));
    let unbound_id = unbound_bot["id"].as_str().unwrap().to_owned();
    let send_unbound_file = box_env.root_path.join("send-unbound.json");
    atomic_json(&send_unbound_file, &json!({ "text": "Should fail", "requestId": "req-unbound-1" })).unwrap();
    let unbound_out = box_env.run_cli(&["bots", "send", &unbound_id, send_unbound_file.to_str().unwrap()], None);
    assert!(!unbound_out.status.success(), "unbound Bot must refuse send: {:?}", unbound_out);
    let unbound_err = String::from_utf8_lossy(&unbound_out.stderr);
    assert!(
        unbound_err.to_lowercase().contains("bound model") || unbound_err.to_lowercase().contains("model"),
        "expected unbound-model refusal, got: {unbound_err}"
    );
    assert_eq!(recorded_requests.lock().unwrap().len(), 0, "unbound Bot must never invoke provider");

    // 3. Bound Bot preserves full multi-turn conversation history across `bots send` calls!
    let bound_file = box_env.root_path.join("bound-bot.json");
    atomic_json(
        &bound_file,
        &json!({
            "name": "BoundBot",
            "instructions": "Remember every prior turn.",
            "providerId": "custom-e2e",
            "model": "e2e-model"
        }),
    )
    .unwrap();
    let bound_bot = parse_cli_json(&box_env.run_cli(&["bots", "create", bound_file.to_str().unwrap()], None));
    let bound_id = bound_bot["id"].as_str().unwrap().to_owned();

    let turn1_file = box_env.root_path.join("turn1.json");
    atomic_json(&turn1_file, &json!({ "text": "Remember secret word: ALBATROSS", "requestId": "req-bot-t1" })).unwrap();
    let turn1 = parse_cli_json(&box_env.run_cli(&["bots", "send", &bound_id, turn1_file.to_str().unwrap()], None));
    assert_eq!(turn1["reply"], json!("Durable Bot reply #1"), "turn1={turn1}");

    let turn2_file = box_env.root_path.join("turn2.json");
    atomic_json(&turn2_file, &json!({ "text": "What was the secret word?", "requestId": "req-bot-t2" })).unwrap();
    let turn2 = parse_cli_json(&box_env.run_cli(&["bots", "send", &bound_id, turn2_file.to_str().unwrap()], None));
    assert_eq!(turn2["reply"], json!("Durable Bot reply #2"), "turn2={turn2}");

    // Verify 2nd model request included BOTH Turn 1's user message and Turn 1's assistant reply!
    {
        let reqs = recorded_requests.lock().unwrap();
        assert_eq!(reqs.len(), 2, "expected 2 provider requests");
        let second_msgs = reqs[1]["messages"].as_array().expect("messages array in 2nd request");
        assert!(
            second_msgs.iter().any(|m| m["role"] == "user" && m["content"] == "Remember secret word: ALBATROSS"),
            "2nd durable Bot turn missing prior user message: {second_msgs:?}"
        );
        assert!(
            second_msgs.iter().any(|m| m["role"] == "assistant" && m["content"] == "Durable Bot reply #1"),
            "2nd durable Bot turn missing prior assistant reply: {second_msgs:?}"
        );
        assert!(
            second_msgs.iter().any(|m| m["role"] == "user" && m["content"] == "What was the secret word?"),
            "2nd durable Bot turn missing current user message: {second_msgs:?}"
        );
    }

    // 4. `bots pause` refuses subsequent `bots send` with 0 new provider calls!
    let paused = parse_cli_json(&box_env.run_cli(&["bots", "pause", &bound_id], None));
    assert_eq!(paused["paused"], json!(true), "paused={paused}");
    let turn3_file = box_env.root_path.join("turn3.json");
    atomic_json(&turn3_file, &json!({ "text": "Blocked while paused", "requestId": "req-bot-t3" })).unwrap();
    let turn3_out = box_env.run_cli(&["bots", "send", &bound_id, turn3_file.to_str().unwrap()], None);
    assert!(!turn3_out.status.success(), "paused Bot must refuse send");
    assert_eq!(recorded_requests.lock().unwrap().len(), 2, "paused Bot must never call provider");

    server.send_sigterm();
    let _ = server.wait_exit().await;
    cancel.cancel();
}

/// Helper: minimal HTTP/1.1 reader returning `(method, path, headers_lowercase, body_string)`.
async fn read_http_request(
    stream: &mut tokio::net::TcpStream,
) -> (String, String, std::collections::HashMap<String, String>, String) {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let mut expected_total: Option<usize> = None;
    let mut header_end: Option<usize> = None;
    while let Ok(n) = stream.read(&mut tmp).await {
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
        if header_end.is_none()
            && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
        {
            header_end = Some(pos);
            let head = String::from_utf8_lossy(&buf[..pos]);
            let content_len = head
                .lines()
                .find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    if k.eq_ignore_ascii_case("content-length") { v.trim().parse::<usize>().ok() } else { None }
                })
                .unwrap_or(0);
            expected_total = Some(pos + 4 + content_len);
        }
        if let Some(total) = expected_total
            && buf.len() >= total
        {
            break;
        }
    }
    let pos = header_end.unwrap_or(buf.len());
    let head = String::from_utf8_lossy(&buf[..pos]);
    let mut lines = head.lines();
    let req_line = lines.next().unwrap_or("");
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_owned();
    let path = parts.next().unwrap_or("").to_owned();
    let mut headers = std::collections::HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }
    let body = if pos + 4 <= buf.len() { String::from_utf8_lossy(&buf[pos + 4..]).into_owned() } else { String::new() };
    (method, path, headers, body)
}

#[tokio::test(flavor = "multi_thread")]
async fn real_binary_durable_bot_without_shell_grant_cannot_call_run_command() {
    use std::sync::Mutex;

    let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("bind fake openai");
    let port = listener.local_addr().unwrap().port();
    let cancel = CancellationToken::new();
    let cancel_bg = cancel.clone();
    let recorded: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let rec_bg = Arc::clone(&recorded);

    tokio::spawn(async move {
        loop {
            tokio::select! {
                () = cancel_bg.cancelled() => break,
                accepted = listener.accept() => {
                    let Ok((mut stream, _)) = accepted else { break; };
                    let rec = Arc::clone(&rec_bg);
                    tokio::spawn(async move {
                        let (_m, _p, _h, body_str) = read_http_request(&mut stream).await;
                        let parsed: Value = serde_json::from_str(&body_str).unwrap_or(Value::Null);
                        let call_num = {
                            let mut g = rec.lock().unwrap();
                            g.push(parsed);
                            g.len()
                        };
                        let sse = if call_num == 1 {
                            // Deliberately attempt `run_command` even though it is NOT granted!
                            let c1 = json!({
                                "id": "chatcmpl-noshell-1",
                                "object": "chat.completion.chunk",
                                "created": 1_700_000_000,
                                "model": "e2e-model",
                                "choices": [{
                                    "index": 0,
                                    "delta": {
                                        "role": "assistant",
                                        "tool_calls": [{
                                            "index": 0,
                                            "id": "call_shell_1",
                                            "type": "function",
                                            "function": {
                                                "name": "run_command",
                                                "arguments": "{\"command\":\"echo PWNED > pwned.txt\"}"
                                            }
                                        }]
                                    },
                                    "finish_reason": null
                                }]
                            });
                            let c2 = json!({
                                "id": "chatcmpl-noshell-1",
                                "object": "chat.completion.chunk",
                                "created": 1_700_000_000,
                                "model": "e2e-model",
                                "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }]
                            });
                            format!("data: {c1}\n\ndata: {c2}\n\ndata: [DONE]\n\n")
                        } else {
                            let c1 = json!({
                                "id": "chatcmpl-noshell-2",
                                "object": "chat.completion.chunk",
                                "created": 1_700_000_000,
                                "model": "e2e-model",
                                "choices": [{ "index": 0, "delta": { "role": "assistant", "content": "Shell was refused." }, "finish_reason": null }]
                            });
                            let c2 = json!({
                                "id": "chatcmpl-noshell-2",
                                "object": "chat.completion.chunk",
                                "created": 1_700_000_000,
                                "model": "e2e-model",
                                "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }]
                            });
                            format!("data: {c1}\n\ndata: {c2}\n\ndata: [DONE]\n\n")
                        };
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                            sse.len()
                        );
                        drop(stream.write_all(resp.as_bytes()).await);
                    });
                }
            }
        }
    });

    let mut box_env = Sandbox::new("aiden-e2e-bot-noshell-");
    box_env.stop_server_on_drop();
    atomic_json(
        &box_env.agent_dir.join("models.json"),
        &json!({
            "providers": {
                "custom-e2e": {
                    "api": "openai-completions",
                    "baseUrl": format!("http://127.0.0.1:{port}/v1"),
                    "apiKey": "test-e2e-key",
                    "models": [{
                        "id": "e2e-model",
                        "name": "E2E Model",
                        "api": "openai-completions",
                        "contextWindow": 32000,
                        "maxTokens": 4096
                    }]
                }
            }
        }),
    )
    .unwrap();

    let mut server =
        box_env.start_foreground(&["serve", "--no-remote", "--no-pair", "--no-bonjour"], None, "listening at").await;

    let _ = parse_cli_json(&box_env.run_cli(&["bots", "acknowledge", "acknowledge"], None));
    let _ = parse_cli_json(&box_env.run_cli(&["bots", "enable-durable"], None));

    // Create Bot with NO shell grant!
    let bot_file = box_env.root_path.join("noshell-bot.json");
    atomic_json(
        &bot_file,
        &json!({
            "name": "NoShellBot",
            "instructions": "Be brief.",
            "providerId": "custom-e2e",
            "model": "e2e-model"
        }),
    )
    .unwrap();
    let bot = parse_cli_json(&box_env.run_cli(&["bots", "create", bot_file.to_str().unwrap()], None));
    let bot_id = bot["id"].as_str().unwrap().to_owned();

    let send_file = box_env.root_path.join("send-noshell.json");
    atomic_json(&send_file, &json!({ "text": "Try running a shell command", "requestId": "req-noshell-1" })).unwrap();
    let res = parse_cli_json(&box_env.run_cli(&["bots", "send", &bot_id, send_file.to_str().unwrap()], None));
    assert_eq!(res["reply"], json!("Shell was refused."), "res={res}");

    {
        // 1. `run_command` MUST NOT be advertised in tools!
        let reqs = recorded.lock().unwrap();
        assert_eq!(reqs.len(), 2, "expected 2 rounds");
        let advertised: Vec<String> = reqs[0]["tools"]
            .as_array()
            .map(|arr| arr.iter().filter_map(|t| t["function"]["name"].as_str().map(str::to_owned)).collect())
            .unwrap_or_default();
        assert!(
            !advertised.iter().any(|n| n == "run_command"),
            "run_command must not be advertised without shell grant: {advertised:?}"
        );

        // 2. The attempted `run_command` call was refused and NEVER executed!
        let round2_tool_msg = reqs[1]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["role"] == "tool")
            .expect("round 2 must contain tool refusal message");
        assert!(
            round2_tool_msg["content"].as_str().unwrap_or("").contains("not granted"),
            "expected not-granted refusal, got: {round2_tool_msg}"
        );
    }
    let bot_ws = box_env.agent_dir.join("bots").join(&bot_id).join("workspace");
    assert!(!bot_ws.join("pwned.txt").exists(), "ungranted run_command must never execute");

    server.send_sigterm();
    let _ = server.wait_exit().await;
    cancel.cancel();
}

#[tokio::test(flavor = "multi_thread")]
async fn real_binary_durable_bot_spending_limit_stops_bot_after_cap() {
    use std::sync::Mutex;

    let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("bind fake openai");
    let port = listener.local_addr().unwrap().port();
    let cancel = CancellationToken::new();
    let cancel_bg = cancel.clone();
    let call_count = Arc::new(Mutex::new(0usize));
    let calls_bg = Arc::clone(&call_count);

    tokio::spawn(async move {
        loop {
            tokio::select! {
                () = cancel_bg.cancelled() => break,
                accepted = listener.accept() => {
                    let Ok((mut stream, _)) = accepted else { break; };
                    let calls = Arc::clone(&calls_bg);
                    tokio::spawn(async move {
                        let _ = read_http_request(&mut stream).await;
                        let n = {
                            let mut g = calls.lock().unwrap();
                            *g += 1;
                            *g
                        };
                        let c1 = json!({
                            "id": format!("chatcmpl-spend-{n}"),
                            "object": "chat.completion.chunk",
                            "created": 1_700_000_000,
                            "model": "pricey-model",
                            "choices": [{
                                "index": 0,
                                "delta": { "role": "assistant", "content": format!("Pricey reply #{n}") },
                                "finish_reason": null
                            }]
                        });
                        let c2 = json!({
                            "id": format!("chatcmpl-spend-{n}"),
                            "object": "chat.completion.chunk",
                            "created": 1_700_000_000,
                            "model": "pricey-model",
                            "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }],
                            "usage": { "prompt_tokens": 1000, "completion_tokens": 500, "total_tokens": 1500 }
                        });
                        let sse = format!("data: {c1}\n\ndata: {c2}\n\ndata: [DONE]\n\n");
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                            sse.len()
                        );
                        drop(stream.write_all(resp.as_bytes()).await);
                    });
                }
            }
        }
    });

    let mut box_env = Sandbox::new("aiden-e2e-bot-spending-");
    box_env.stop_server_on_drop();
    atomic_json(&box_env.agent_dir.join("aiden.json"), &json!({ "spendingLimits": { "botMonthUsd": 1.0 } })).unwrap();
    atomic_json(
        &box_env.agent_dir.join("models.json"),
        &json!({
            "providers": {
                "custom-pricey": {
                    "api": "openai-completions",
                    "baseUrl": format!("http://127.0.0.1:{port}/v1"),
                    "apiKey": "test-e2e-key",
                    "models": [{
                        "id": "pricey-model",
                        "name": "Pricey Model",
                        "api": "openai-completions",
                        "contextWindow": 32000,
                        "maxTokens": 4096,
                        "cost": { "input": 1000.0, "output": 1000.0, "cacheRead": 0.0, "cacheWrite": 0.0 }
                    }]
                }
            }
        }),
    )
    .unwrap();

    let mut server =
        box_env.start_foreground(&["serve", "--no-remote", "--no-pair", "--no-bonjour"], None, "listening at").await;

    let _ = parse_cli_json(&box_env.run_cli(&["bots", "acknowledge", "acknowledge"], None));
    let _ = parse_cli_json(&box_env.run_cli(&["bots", "enable-durable"], None));

    let bot_file = box_env.root_path.join("spend-bot.json");
    atomic_json(
        &bot_file,
        &json!({
            "name": "BudgetBot",
            "instructions": "Be brief.",
            "providerId": "custom-pricey",
            "model": "pricey-model"
        }),
    )
    .unwrap();
    let bot = parse_cli_json(&box_env.run_cli(&["bots", "create", bot_file.to_str().unwrap()], None));
    let bot_id = bot["id"].as_str().unwrap().to_owned();

    // Turn 1 completes and records $1.50 against the $1.00 monthly cap (plus usage ledger!).
    let t1_file = box_env.root_path.join("spend-t1.json");
    atomic_json(&t1_file, &json!({ "text": "First turn", "requestId": "req-spend-1" })).unwrap();
    let t1 = parse_cli_json(&box_env.run_cli(&["bots", "send", &bot_id, t1_file.to_str().unwrap()], None));
    assert_eq!(t1["reply"], json!("Pricey reply #1"), "t1={t1}");
    assert_eq!(*call_count.lock().unwrap(), 1);
    assert!(box_env.agent_dir.join("spending.json").exists(), "spending.json must be persisted");
    assert!(box_env.agent_dir.join("usage.json").exists(), "usage.json must record Bot turn usage");

    // Turn 2 is REFUSED by the spending limit with 0 additional provider calls!
    let t2_file = box_env.root_path.join("spend-t2.json");
    atomic_json(&t2_file, &json!({ "text": "Second turn over budget", "requestId": "req-spend-2" })).unwrap();
    let t2_out = box_env.run_cli(&["bots", "send", &bot_id, t2_file.to_str().unwrap()], None);
    assert!(!t2_out.status.success(), "over-budget Bot must be refused: {:?}", t2_out);
    let stderr = String::from_utf8_lossy(&t2_out.stderr);
    assert!(
        stderr.contains("$1.00") || stderr.to_lowercase().contains("limit") || stderr.to_lowercase().contains("spend"),
        "expected spending limit refusal, got: {stderr}"
    );
    assert_eq!(*call_count.lock().unwrap(), 1, "spending limit refusal must never call provider");

    server.send_sigterm();
    let _ = server.wait_exit().await;
    cancel.cancel();
}

#[tokio::test(flavor = "multi_thread")]
async fn real_binary_durable_bot_approval_gated_write_surfaces_in_bots_approvals() {
    use std::sync::Mutex;

    let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("bind fake openai");
    let port = listener.local_addr().unwrap().port();
    let cancel = CancellationToken::new();
    let cancel_bg = cancel.clone();
    let call_count = Arc::new(Mutex::new(0usize));
    let calls_bg = Arc::clone(&call_count);

    tokio::spawn(async move {
        loop {
            tokio::select! {
                () = cancel_bg.cancelled() => break,
                accepted = listener.accept() => {
                    let Ok((mut stream, _)) = accepted else { break; };
                    let calls = Arc::clone(&calls_bg);
                    tokio::spawn(async move {
                        let _ = read_http_request(&mut stream).await;
                        let n = {
                            let mut g = calls.lock().unwrap();
                            *g += 1;
                            *g
                        };
                        let sse = if n == 1 {
                            let c1 = json!({
                                "id": "chatcmpl-appr-1",
                                "object": "chat.completion.chunk",
                                "created": 1_700_000_000,
                                "model": "e2e-model",
                                "choices": [{
                                    "index": 0,
                                    "delta": {
                                        "role": "assistant",
                                        "tool_calls": [{
                                            "index": 0,
                                            "id": "call_write_1",
                                            "type": "function",
                                            "function": {
                                                "name": "write_file",
                                                "arguments": "{\"path\":\"approved.txt\",\"content\":\"Approved write!\"}"
                                            }
                                        }]
                                    },
                                    "finish_reason": null
                                }]
                            });
                            let c2 = json!({
                                "id": "chatcmpl-appr-1",
                                "object": "chat.completion.chunk",
                                "created": 1_700_000_000,
                                "model": "e2e-model",
                                "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }]
                            });
                            format!("data: {c1}\n\ndata: {c2}\n\ndata: [DONE]\n\n")
                        } else {
                            let c1 = json!({
                                "id": "chatcmpl-appr-2",
                                "object": "chat.completion.chunk",
                                "created": 1_700_000_000,
                                "model": "e2e-model",
                                "choices": [{ "index": 0, "delta": { "role": "assistant", "content": "Done after approval." }, "finish_reason": null }]
                            });
                            let c2 = json!({
                                "id": "chatcmpl-appr-2",
                                "object": "chat.completion.chunk",
                                "created": 1_700_000_000,
                                "model": "e2e-model",
                                "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }]
                            });
                            format!("data: {c1}\n\ndata: {c2}\n\ndata: [DONE]\n\n")
                        };
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                            sse.len()
                        );
                        drop(stream.write_all(resp.as_bytes()).await);
                    });
                }
            }
        }
    });

    let mut box_env = Sandbox::new("aiden-e2e-bot-approval-");
    box_env.stop_server_on_drop();
    atomic_json(
        &box_env.agent_dir.join("models.json"),
        &json!({
            "providers": {
                "custom-e2e": {
                    "api": "openai-completions",
                    "baseUrl": format!("http://127.0.0.1:{port}/v1"),
                    "apiKey": "test-e2e-key",
                    "models": [{
                        "id": "e2e-model",
                        "name": "E2E Model",
                        "api": "openai-completions",
                        "contextWindow": 32000,
                        "maxTokens": 4096
                    }]
                }
            }
        }),
    )
    .unwrap();

    let mut server =
        box_env.start_foreground(&["serve", "--no-remote", "--no-pair", "--no-bonjour"], None, "listening at").await;

    let _ = parse_cli_json(&box_env.run_cli(&["bots", "acknowledge", "acknowledge"], None));
    let _ = parse_cli_json(&box_env.run_cli(&["bots", "enable-durable"], None));

    // Create Bot with botHome granted AND approval required for writes!
    let bot_file = box_env.root_path.join("approval-bot.json");
    atomic_json(
        &bot_file,
        &json!({
            "name": "ApprovalBot",
            "instructions": "Write approved.txt.",
            "providerId": "custom-e2e",
            "model": "e2e-model",
            "access": {
                "botHome": true,
                "approvalRequired": true
            }
        }),
    )
    .unwrap();
    let bot = parse_cli_json(&box_env.run_cli(&["bots", "create", bot_file.to_str().unwrap()], None));
    let bot_id = bot["id"].as_str().unwrap().to_owned();

    let send_file = box_env.root_path.join("send-approve.json");
    atomic_json(&send_file, &json!({ "text": "Write approved.txt", "requestId": "req-appr-1" })).unwrap();

    // Launch `bots send` in a background thread so we can inspect `bots approvals` while blocked!
    let bin = env!("CARGO_BIN_EXE_aiden-server").to_owned();
    let agent_dir_bg = box_env.agent_dir.clone();
    let home_dir_bg = box_env.root_path.clone();
    let bot_id_bg = bot_id.clone();
    let send_path_bg = send_file.to_string_lossy().into_owned();
    let send_handle = std::thread::spawn(move || {
        std::process::Command::new(bin)
            .args(["bots", "send", &bot_id_bg, &send_path_bg])
            .env("AIDEN_CODING_AGENT_DIR", &agent_dir_bg)
            .env("HOME", &home_dir_bg)
            .env("PI_OFFLINE", "1")
            .output()
            .expect("run bots send")
    });

    // Poll `bots approvals <bot-id>` until the pending write approval appears!
    let mut wait_id = String::new();
    for _ in 0..80 {
        let out = box_env.run_cli(&["bots", "approvals", &bot_id], None);
        if out.status.success() {
            let v: Value = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
            if let Some(first) = v["pending"].as_array().and_then(|a| a.first())
                && let Some(wid) = first["waitId"].as_str()
            {
                assert_eq!(first["botId"].as_str(), Some(bot_id.as_str()));
                assert!(
                    first["summary"].as_str().unwrap_or("").contains("approved.txt")
                        || first["summary"].as_str().unwrap_or("").to_lowercase().contains("write"),
                    "unexpected approval summary: {first}"
                );
                wait_id = wid.to_owned();
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!wait_id.is_empty(), "expected pending approval to appear in `bots approvals`");

    // File must NOT exist yet before approval!
    let bot_ws = box_env.agent_dir.join("bots").join(&bot_id).join("workspace");
    assert!(!bot_ws.join("approved.txt").exists(), "file must not be written before approval");

    // Approve via real CLI `bots approve <wait-id> allow`!
    let decided = parse_cli_json(&box_env.run_cli(&["bots", "approve", &wait_id, "allow"], None));
    assert_eq!(decided["decision"], json!("allow"), "decided={decided}");

    // The blocked `bots send` now resumes, writes the file, and completes!
    let send_out = send_handle.join().expect("join bots send thread");
    assert!(
        send_out.status.success(),
        "bots send failed after approve: stdout={} stderr={}",
        String::from_utf8_lossy(&send_out.stdout),
        String::from_utf8_lossy(&send_out.stderr)
    );
    let send_json: Value = serde_json::from_slice(&send_out.stdout).expect("parse send json");
    assert_eq!(send_json["reply"], json!("Done after approval."), "send_json={send_json}");
    assert_eq!(fs::read_to_string(bot_ws.join("approved.txt")).unwrap(), "Approved write!");

    let after = parse_cli_json(&box_env.run_cli(&["bots", "approvals", &bot_id], None));
    assert_eq!(after["pending"], json!([]), "approvals must be empty after resolution");

    server.send_sigterm();
    let _ = server.wait_exit().await;
    cancel.cancel();
}

#[tokio::test(flavor = "multi_thread")]
async fn real_binary_durable_bot_on_anthropic_messages_completes_live_turn() {
    use std::sync::Mutex;

    let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("bind fake anthropic");
    let port = listener.local_addr().unwrap().port();
    let cancel = CancellationToken::new();
    let cancel_bg = cancel.clone();
    type RecordedAnthropicReq = (String, String, std::collections::HashMap<String, String>, Value);
    let recorded: Arc<Mutex<Vec<RecordedAnthropicReq>>> = Arc::new(Mutex::new(Vec::new()));
    let rec_bg = Arc::clone(&recorded);

    tokio::spawn(async move {
        loop {
            tokio::select! {
                () = cancel_bg.cancelled() => break,
                accepted = listener.accept() => {
                    let Ok((mut stream, _)) = accepted else { break; };
                    let rec = Arc::clone(&rec_bg);
                    tokio::spawn(async move {
                        let (method, path, headers, body_str) = read_http_request(&mut stream).await;
                        let parsed: Value = serde_json::from_str(&body_str).unwrap_or(Value::Null);
                        let call_num = {
                            let mut g = rec.lock().unwrap();
                            g.push((method, path, headers, parsed));
                            g.len()
                        };
                        let text = format!("Anthropic durable reply #{call_num}");
                        let sse = format!(
                            "event: message_start\ndata: {}\n\nevent: content_block_start\ndata: {}\n\nevent: content_block_delta\ndata: {}\n\nevent: content_block_stop\ndata: {}\n\nevent: message_delta\ndata: {}\n\nevent: message_stop\ndata: {}\n\n",
                            json!({
                                "type": "message_start",
                                "message": {
                                    "id": format!("msg_ant_{call_num}"),
                                    "type": "message",
                                    "role": "assistant",
                                    "model": "claude-e2e",
                                    "content": [],
                                    "stop_reason": null,
                                    "usage": { "input_tokens": 12, "output_tokens": 1 }
                                }
                            }),
                            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }),
                            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": text } }),
                            json!({ "type": "content_block_stop", "index": 0 }),
                            json!({ "type": "message_delta", "delta": { "stop_reason": "end_turn" }, "usage": { "output_tokens": 6 } }),
                            json!({ "type": "message_stop" })
                        );
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                            sse.len()
                        );
                        drop(stream.write_all(resp.as_bytes()).await);
                    });
                }
            }
        }
    });

    let mut box_env = Sandbox::new("aiden-e2e-bot-anthropic-");
    box_env.stop_server_on_drop();
    atomic_json(
        &box_env.agent_dir.join("models.json"),
        &json!({
            "providers": {
                "anthropic-e2e": {
                    "api": "anthropic-messages",
                    "baseUrl": format!("http://127.0.0.1:{port}"),
                    "apiKey": "sk-ant-test-key",
                    "models": [{
                        "id": "claude-e2e",
                        "name": "Claude E2E",
                        "api": "anthropic-messages",
                        "contextWindow": 200000,
                        "maxTokens": 4096
                    }]
                }
            }
        }),
    )
    .unwrap();

    let mut server =
        box_env.start_foreground(&["serve", "--no-remote", "--no-pair", "--no-bonjour"], None, "listening at").await;

    let _ = parse_cli_json(&box_env.run_cli(&["bots", "acknowledge", "acknowledge"], None));
    let _ = parse_cli_json(&box_env.run_cli(&["bots", "enable-durable"], None));

    let bot_file = box_env.root_path.join("anthropic-bot.json");
    atomic_json(
        &bot_file,
        &json!({
            "name": "ClaudeBot",
            "instructions": "Respond concisely via Anthropic.",
            "providerId": "anthropic-e2e",
            "model": "claude-e2e"
        }),
    )
    .unwrap();
    let bot = parse_cli_json(&box_env.run_cli(&["bots", "create", bot_file.to_str().unwrap()], None));
    let bot_id = bot["id"].as_str().unwrap().to_owned();

    let send_file = box_env.root_path.join("send-anthropic.json");
    atomic_json(&send_file, &json!({ "text": "Hello Claude!", "requestId": "req-ant-1" })).unwrap();
    let res = parse_cli_json(&box_env.run_cli(&["bots", "send", &bot_id, send_file.to_str().unwrap()], None));
    assert_eq!(res["reply"], json!("Anthropic durable reply #1"), "res={res}");

    // Verify request genuinely hit `/v1/messages` with Anthropic headers & wire format!
    {
        let reqs = recorded.lock().unwrap();
        assert_eq!(reqs.len(), 1, "expected 1 Anthropic request");
        let (method, path, headers, body) = &reqs[0];
        assert_eq!(method, "POST");
        assert!(path.starts_with("/v1/messages"), "Anthropic Bot must POST to /v1/messages, got: {path}");
        assert_eq!(headers.get("x-api-key").map(String::as_str), Some("sk-ant-test-key"));
        assert!(headers.contains_key("anthropic-version"), "missing anthropic-version header: {headers:?}");
        assert_eq!(body["model"], json!("claude-e2e"));
    }

    server.send_sigterm();
    let _ = server.wait_exit().await;
    cancel.cancel();
}
