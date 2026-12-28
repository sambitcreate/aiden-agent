//! Desktop integration e2e flows for W2-3 / WORK 5, 6, 7:
//! 1. Per-response `usage.json` recording in TS `UsageStore` format (`UsageRequestRecord`),
//! 2. `usage-limits.json` persistence (turns wait on a held limit) and spending admission,
//! 3. `web_search` and `web_fetch` registration/gating/loopback execution and the 9-step approval gate.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, TcpListener};
use std::sync::{Arc, Mutex};

use aiden_desktop::turns::tools::loopback_fetch_page;
use aiden_e2e::{
    AppHarness, E2E_ASSISTANT_RESPONSE, E2E_MODEL_ID, LM_STUDIO_PROVIDER_ID, Options, ScriptedCall, ToolScenario,
    read_json,
};
use aiden_json::{Object, Value};
use aiden_limits::spending_core::SpendingOwner;
use aiden_limits::usage_limit_core::{UsageLimitEntry, usage_limit_keys};
use aiden_limits::usage_store::normalize_usage_database;
use aiden_web::search::registry::Selection;

fn launched() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app
}

fn patch(entries: &[(&str, Value)]) -> Object {
    entries.iter().map(|(k, v)| ((*k).to_owned(), v.clone())).collect()
}

fn read_http_request(stream: &mut std::net::TcpStream) -> (String, String) {
    let mut reader = BufReader::new(stream.try_clone().expect("clone tcp stream"));
    let mut request_line = String::new();
    reader.read_line(&mut request_line).expect("read the request line");
    let mut content_length = 0usize;
    loop {
        let mut line = String::new();
        let bytes = reader.read_line(&mut line).unwrap_or(0);
        if bytes == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((name, val)) = line.split_once(':')
            && name.trim().eq_ignore_ascii_case("content-length")
        {
            content_length = val.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        reader.read_exact(&mut body).expect("read the request body");
    }
    let target = request_line.split_whitespace().nth(1).unwrap_or("/").to_owned();
    (target, String::from_utf8_lossy(&body).into_owned())
}

pub(crate) struct LoopbackServer {
    addr: std::net::SocketAddr,
    requests: Arc<Mutex<Vec<(String, String)>>>,
}

impl LoopbackServer {
    pub(crate) fn start<F>(handler: F) -> Self
    where
        F: Fn(&str, &str) -> (u16, Vec<(&'static str, String)>, String) + Send + Sync + 'static,
    {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback server");
        let addr = listener.local_addr().expect("loopback addr");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let reqs_bg = Arc::clone(&requests);
        let handler = Arc::new(handler);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let (target, body) = read_http_request(&mut stream);
                reqs_bg.lock().unwrap().push((target.clone(), body.clone()));
                let (status, headers, resp_body) = handler(&target, &body);
                let reason = match status {
                    200 => "OK",
                    302 => "Found",
                    404 => "Not Found",
                    _ => "Status",
                };
                let mut head = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n",
                    resp_body.len()
                );
                for (k, v) in headers {
                    head.push_str(&format!("{k}: {v}\r\n"));
                }
                head.push_str("\r\n");
                // A client that hung up early is not this fake's failure to report.
                if stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(resp_body.as_bytes())).is_err() {
                    continue;
                }
                if stream.flush().is_err() {
                    continue;
                }
            }
        });
        Self { addr, requests }
    }

    pub(crate) fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.addr.port())
    }

    pub(crate) fn requests(&self) -> Vec<(String, String)> {
        self.requests.lock().unwrap().clone()
    }
}

/// rust-only: one completed turn writes one `UsageRequestRecord` into `usage.json` in the TS
/// document format (D18), and a relaunch adds to the same bucket.
#[test]
fn usage_recorded_in_ts_format_per_provider_response() {
    let mut app = launched();
    app.send("Record my usage.");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);

    let usage_path = app.paths().user_data.join("usage.json");
    assert!(usage_path.exists(), "usage.json should be written after a completed turn");
    let raw = read_json(&usage_path);
    assert_eq!(raw.get("version").and_then(Value::as_f64), Some(1.0));

    let db = normalize_usage_database(Some(&raw));
    // The TS loader (`normalizeUsageDatabase`) keeps the written document whole.
    assert_eq!(db.to_value(), raw, "usage.json is not in the TS document format");
    // The first reply also titles the chat (chat titles are on by default, as in TS e2e), and
    // that tool-free request is its own `chat-title` bucket; the turn itself is the one `chat`.
    let sources: Vec<&str> = db.buckets.iter().map(|b| b.source.as_str()).collect();
    assert_eq!(sources.iter().filter(|s| **s == "chat").count(), 1, "expected one chat bucket, got {db:?}");
    assert!(sources.iter().all(|s| *s == "chat" || *s == "chat-title"), "unexpected usage bucket in {db:?}");
    let bucket = db.buckets.iter().find(|b| b.source == "chat").expect("chat bucket");
    assert_eq!(bucket.source, "chat");
    assert_eq!(bucket.provider_id, LM_STUDIO_PROVIDER_ID);
    assert_eq!(bucket.provider_label, "LM Studio (local)");
    assert_eq!(bucket.model_id, E2E_MODEL_ID);
    assert!(bucket.local, "LM Studio should be classified as local");
    assert_eq!(bucket.requests, 1.0);
    assert_eq!(bucket.completed_requests, 1.0);
    assert_eq!(bucket.failed_requests, 0.0);
    assert_eq!(bucket.cancelled_requests, 0.0);

    // Relaunching over the same profile preserves usage.json and increments the existing bucket.
    app = app.relaunch();
    app.send("Record my second request.");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let db2 = normalize_usage_database(Some(&read_json(&usage_path)));
    let chat_buckets: Vec<_> = db2.buckets.iter().filter(|b| b.source == "chat").collect();
    assert_eq!(chat_buckets.len(), 1, "the relaunch should add to the same chat bucket, got {db2:?}");
    assert_eq!(chat_buckets[0].requests, 2.0);
    assert_eq!(chat_buckets[0].completed_requests, 2.0);
}

/// rust-only: a held usage limit saved to `usage-limits.json` makes the next turn wait after a
/// relaunch without reaching the provider (TS `usage-limit-stream.ts`), and a reached spending
/// limit refuses a turn at admission (D18, plan 8.1(4)).
#[test]
fn usage_limit_waits_and_spending_enforced_across_relaunch() {
    let mut app = launched();
    app.send("Prime chat.");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chat_id = app.state().open_chat_id().map(str::to_owned).expect("open chat id");

    // Persist an active usage-limit wait entry into usage-limits.json via the gate.
    let (_account_key, model_key) = usage_limit_keys(LM_STUDIO_PROVIDER_ID, E2E_MODEL_ID);
    let now = app.state().now() as f64;
    app.state().services.limits.gate.hold(UsageLimitEntry {
        key: model_key.clone(),
        provider_id: LM_STUDIO_PROVIDER_ID.to_owned(),
        model_id: Some(E2E_MODEL_ID.to_owned()),
        since: now,
        next_try_at: now + 3_600_000.0,
        reset_at: Some(now + 3_600_000.0),
        attempts: 1.0,
        plan: false,
        refuse_until: None,
    });
    let limits_path = app.paths().user_data.join("usage-limits.json");
    assert!(limits_path.exists(), "usage-limits.json should be written by the gate");
    let limits_doc = read_json(&limits_path);
    let saved_key = limits_doc
        .get("entries")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(|entry| entry.get("key"))
        .and_then(Value::as_str);
    assert_eq!(saved_key, Some(model_key.as_str()), "persisted usage-limits.json missing model key: {limits_doc:?}");

    // Relaunch to verify Limits::open restores usage-limits.json from disk: the next turn waits.
    app = app.relaunch();
    let provider = app.provider.clone();
    let completions = move || provider.requests().iter().filter(|r| r.url.ends_with("/chat/completions")).count();
    let before = completions();
    app.send("Held by usage limit.");
    app.wait_until("the usage-limit wait", |a| {
        a.all("text")
            .iter()
            .filter_map(|n| n.name())
            .any(|name| name.starts_with("Waiting for LM Studio (local)’s usage limit · next try"))
            && a.button("Retry now").is_some()
    });
    assert_eq!(completions(), before, "a waiting turn should not reach the provider");
    // Stop ends the wait without sending anything.
    app.click_button("Stop generating");
    app.wait_until("the wait stopped", |a| a.button("Stop generating").is_none());
    assert_eq!(completions(), before, "a stopped wait should not reach the provider");

    // Spending limit is evaluated alongside usage limits (and takes precedence at admission).
    app.state()
        .services
        .stores
        .patch_settings(patch(&[("spendingLimits", aiden_json::json!({ "chatUsd": 0.01 }))]))
        .expect("spending settings saved");
    app.state().services.limits.spending.record(&SpendingOwner::chat(&chat_id), 0.02).expect("recorded spend");
    let before_spend = completions();
    app.send("Blocked by spending limit.");
    app.wait_until("the spending refusal", |a| {
        a.has_text("This chat reached its $0.01 spending limit. Allow more to keep going.")
    });
    assert_eq!(completions(), before_spend, "spending-limited turn should not reach the provider");
}

/// rust-only: a fresh profile advertises `web_search` (Exa anonymous) and `web_fetch`
/// (public-only, per-hop checks), both run against loopback fakes, and the settings switches
/// remove them.
#[test]
fn fresh_profile_web_search_and_web_fetch_execute_with_loopback_fakes_and_respect_settings() {
    let exa_server = LoopbackServer::start(|_target, _body| {
        let payload = aiden_json::json!({
            "results": [
                {
                    "title": "Rust Book",
                    "url": "https://doc.rust-lang.org/book/",
                    "text": "The Rust Programming Language book."
                }
            ]
        });
        let rpc = aiden_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {
                "content": [{ "type": "text", "text": aiden_json::to_string(&payload) }]
            }
        });
        (200, vec![("Content-Type", "application/json".to_owned())], aiden_json::to_string(&rpc))
    });

    let page_server = LoopbackServer::start(|target, _body| {
        match target {
        "/start" => (302, vec![("Location", "/final".to_owned())], String::new()),
        "/final" => (
            200,
            vec![("Content-Type", "text/html; charset=utf-8".to_owned())],
            "<html><head><title>Public Fixture</title></head><body><h1>Hello Public</h1><p>Loopback fixture body.</p></body></html>".to_owned(),
        ),
        _ => (404, vec![], "missing".to_owned()),
    }
    });

    // Fresh profile (empty): migration sets webSearchProfileKind = "fresh" -> Exa anonymous enabled.
    let mut app = AppHarness::launch(Options::default().empty());
    app.finish_lm_studio_onboarding();

    let local_doc = read_json(&app.paths().user_data.join("config.json"));
    assert_eq!(
        local_doc.get("webSearchProfileKind").and_then(Value::as_str),
        Some("fresh"),
        "expected fresh profile kind: {local_doc:?}"
    );
    let settings_doc = read_json(&app.paths().user_data.join("settings.json"));
    let resolved_search =
        aiden_desktop::turns::tools::resolve_web_search_settings(Some(&settings_doc), Some(&local_doc));
    assert!(resolved_search.enabled, "fresh profiles enable web_search by default");
    let first_route = match &resolved_search.selection {
        Selection::Automatic { route, .. } => route.first().map(|r| r.provider_id.as_str()),
        Selection::Fixed { provider_id, .. } => Some(provider_id.as_str()),
    };
    assert_eq!(first_route, Some("exa"));

    // Public-only protection rejects loopback by default when no test resolver override is set.
    let final_url = url::Url::parse(&page_server.url("/final")).expect("loopback url");
    let blocked = aiden_tools::web::public_fetch_page()(&final_url, None)
        .expect_err("loopback should be refused by default public-only check")
        .to_string();
    assert!(blocked.contains("this computer or a private network"), "unexpected SSRF error message: {blocked}");

    // Inject test-only loopback transport overrides; production leaves both None.
    let fetch_override = loopback_fetch_page(
        Arc::new(|host: &str| {
            if host == "public.example.test" {
                Ok(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)])
            } else {
                Err(std::io::Error::new(std::io::ErrorKind::NotFound, "no real DNS in tests"))
            }
        }),
        Arc::new(|addr: &str| addr == "127.0.0.1"),
    );
    let exa_url = exa_server.url("/mcp?tools=web_search_exa");
    app.h.update(|s, _| s.services.web_tools.set_for_tests(Some(exa_url.clone()), Some(fetch_override.clone())));

    // Name `public.example.test` in the person's prompt: after `#1047` (`onboarding-flow.tsx:2022-2034`),
    // fresh profiles finish onboarding in Auto mode where `web_search` taints the run
    // (`main/services/approval-gate/run-taint.ts:3-10`), so an unnamed fetch host triggers the judge/card.
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Search and fetch public.example.test fixture.".to_owned(),
            calls: vec![
                ScriptedCall {
                    name: "web_search".to_owned(),
                    arguments: patch(&[("query", Value::from("rust book")), ("numResults", Value::Number(3.0))]),
                },
                ScriptedCall {
                    name: "web_fetch".to_owned(),
                    arguments: patch(&[(
                        "url",
                        Value::from(format!("http://public.example.test:{}/start", page_server.addr.port())),
                    )]),
                },
            ],
            final_text: "Web tools completed.".to_owned(),
        })
        .expect("enqueue web tools scenario");

    app.send("Search and fetch public.example.test fixture.");
    app.wait_for_reply("Web tools completed.");

    let state = scenario.state();
    assert_eq!(state.error, None, "web tool scenario failed: {state:?}");
    assert!(state.completed, "scenario did not complete");
    assert_eq!(state.issued_tool_names, vec!["web_search", "web_fetch"]);
    let search_result = aiden_json::to_string(&state.results[0].1);
    let fetch_result = aiden_json::to_string(&state.results[1].1);
    assert!(search_result.contains("Rust Book"), "unexpected web_search output: {search_result}");
    assert!(fetch_result.contains("Hello Public"), "unexpected web_fetch output after 302: {fetch_result}");
    assert_eq!(exa_server.requests().len(), 1);
    let page_paths: Vec<String> = page_server.requests().into_iter().map(|(p, _)| p).collect();
    assert_eq!(page_paths, vec!["/start", "/final"]);

    // Turning off settings.webFetch removes web_fetch from the advertised tools immediately.
    app.state()
        .services
        .stores
        .patch_settings(patch(&[(
            "webFetch",
            aiden_json::json!({ "version": 1, "enabled": false, "extract": { "enabled": false, "model": "cloudflare-clairic" } }),
        )]))
        .expect("disable webFetch");
    let fetch_disabled = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Should not advertise web_fetch.".to_owned(),
            calls: vec![ScriptedCall {
                name: "web_fetch".to_owned(),
                arguments: patch(&[("url", Value::from("http://public.example.test/final"))]),
            }],
            final_text: "unexpected".to_owned(),
        })
        .expect("enqueue disabled-fetch scenario");
    app.send("Should not advertise web_fetch.");
    app.wait_until("web_fetch missing assertion", |a| {
        a.state().turns.live.is_empty() && fetch_disabled.state().error.is_some()
    });
    assert!(
        fetch_disabled
            .state()
            .error
            .as_deref()
            .is_some_and(|e| e.contains("did not advertise required tool web_fetch")),
        "web_fetch should not be advertised when disabled"
    );

    // Turning off settings.webSearch removes web_search as well.
    app.state()
        .services
        .stores
        .patch_settings(patch(&[(
            "webSearch",
            aiden_json::json!({
                "version": 2,
                "enabled": false,
                "selection": { "mode": "automatic", "route": [{ "providerId": "exa", "credentialMode": "anonymous" }], "fallbackOn": ["transient"] },
                "providerConfig": {}
            }),
        )]))
        .expect("disable webSearch");
    let before_disabled = app.provider.requests().len();
    app.send("Should not advertise web_search.");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let sent_after = app.provider.requests();
    let completion = sent_after[before_disabled..]
        .iter()
        .rfind(|r| r.url.ends_with("/chat/completions"))
        .expect("completion request after disabling webSearch");
    let tool_names: Vec<&str> = completion
        .body
        .get("tools")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|t| t.get("function").and_then(|f| f.get("name")).and_then(Value::as_str))
        .collect();
    assert!(
        !tool_names.iter().any(|&name| name == "web_search" || name == "web_fetch"),
        "web tools still advertised after disabling webSearch: {tool_names:?}",
    );
}

/// rust-only: the wiring of `onGiveUp` (usage-limit-main.ts:40-83). A chat's reply that waited and
/// then met a reset past the longest wait says so outside the app; a limit it never waited for
/// fails in the chat only.
#[test]
fn a_reply_that_stops_waiting_for_a_usage_limit_notifies_the_person() {
    let mut app = launched();
    app.h.update(|s, _| {
        s.services.stores.patch_settings(patch(&[("usageLimitWaitHours", Value::Number(1.0))])).expect("one hour");
        s.reload_settings();
    });
    let notices = |a: &AppHarness| a.state().goals.engine.notifications();

    // One minute is worth the wait; the limit after it is not.
    app.provider.rate_limit_completions("Waits first", 1, &[("retry-after", "60")]).expect("429");
    app.provider.rate_limit_completions("Waits first", 1, &[("retry-after", "7200")]).expect("429");
    app.send("Waits first");
    app.wait_until("the reply waits", |a| a.button("Retry now").is_some());
    assert_eq!(notices(&app).len(), 0, "a wait is no news");
    app.click_button("Retry now");
    app.wait_until("the stopped wait is notified", |a| !notices(a).is_empty());
    let shown = notices(&app);
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].title, "Stopped waiting for LM Studio (local)");
    assert!(shown[0].body.contains("after the longest wait you set (1 hour)"), "{}", shown[0].body);
    app.wait_until("the reply failed", |a| a.has_text("Generation failed") && a.state().turns.live.is_empty());

    // The limit still holds, past the longest wait: a new chat's reply fails at once.
    app.click_button("New Agent");
    app.wait_until("an empty chat", |a| !a.has_text("Generation failed"));
    app.send("Never waits");
    app.wait_until("the reply fails at once", |a| a.has_text("Generation failed") && a.state().turns.live.is_empty());
    assert_eq!(notices(&app).len(), 1, "nobody waited for this one");
}
