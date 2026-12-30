//! port-of: tests/e2e/interrupted-reply-resume.spec.ts

use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options};

const RESUME_TURN: &str = "Continue where you left off.";

fn run_interrupted_case(ending: &str) {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let prompt = format!("Write the long report before the {ending}");
    let reply = app.provider.enqueue_streamed_reply(&prompt).expect("enqueue streamed reply");
    app.send(&prompt);
    reply.push("The first section of the report");
    app.wait_until("streamed text visible", |a| a.has_text_containing("The first section of the report"));

    let mut app = if ending == "crash" { app.relaunch_after_crash(|_| {}) } else { app.relaunch() };

    app.wait_until("prompt visible after relaunch", |a| a.has_text_containing(&prompt));
    app.wait_until("interrupted reply card visible", |a| a.has_text("This reply was interrupted"));
    assert!(app.button("Resume").is_some(), "Resume button should be visible");

    // Never automatic: nothing is sent until the person chooses Resume.
    for _ in 0..10 {
        app.pump();
    }
    assert!(!app.has_text_containing(RESUME_TURN), "must never resume automatically");

    app.click_button("Resume");
    app.wait_until("resume turn visible", |a| a.has_text_containing(RESUME_TURN));
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    assert!(!app.has_text("This reply was interrupted"), "interrupted card should disappear after Resume");
}

/// ts: a reply cut short by a ${ending} offers Resume after relaunch and never resumes on its own
#[test]
fn a_reply_cut_short_by_an_ending_offers_resume_after_relaunch_and_never_resumes_on_its_own() {
    for ending in ["crash", "quit"] {
        run_interrupted_case(ending);
    }
}

/// ts: a reply stopped with Stop does not offer Resume after relaunch
#[test]
fn a_reply_stopped_with_stop_does_not_offer_resume_after_relaunch() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let prompt = "Write something I will stop";
    let reply = app.provider.enqueue_streamed_reply(prompt).expect("enqueue streamed reply");
    app.send(prompt);
    reply.push("A start that gets stopped");
    app.wait_until("streamed text visible", |a| a.has_text_containing("A start that gets stopped"));

    app.click_button("Stop generating");
    app.wait_until("stop settled", |a| a.button("Stop generating").is_none());

    let mut app = app.relaunch();
    app.wait_until("prompt visible after relaunch", |a| a.has_text_containing(prompt));
    for _ in 0..10 {
        app.pump();
    }
    assert!(!app.has_text("This reply was interrupted"), "stopped reply must not offer Resume");
}

/// rust-only (`interrupted-reply.ts` + chat-pane `approvalSummaries`): an approval the reply was
/// waiting on when the app crashed is saved to `interrupted-waits.json` and named on the Resume
/// card after relaunch, without replaying it.
#[test]
fn an_approval_waiting_at_a_crash_is_named_on_the_resume_card() {
    let mut app =
        AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace").with_workspace_permission("ask"));
    app.finish_lm_studio_onboarding();
    let mut arguments = aiden_json::Object::new();
    arguments.insert("path", aiden_json::Value::from("plan.txt"));
    arguments.insert("content", aiden_json::Value::from("plan"));
    let _handle = app
        .provider
        .enqueue_tool_scenario(aiden_e2e::ToolScenario {
            prompt: "Write the plan file".to_owned(),
            calls: vec![aiden_e2e::ScriptedCall { name: "write_file".to_owned(), arguments }],
            final_text: "Wrote the plan.".to_owned(),
        })
        .expect("scenario");
    app.send("Write the plan file");
    app.wait_until("the approval card", |a| a.button("Allow once").is_some());

    // `rememberInterruptedWait`: the approval is on disk before anything answers it.
    let saved = aiden_e2e::read_json(&app.paths().user_data.join("interrupted-waits.json"));
    let waits = saved.get("waits").and_then(aiden_json::Value::as_array).cloned().unwrap_or_default();
    assert_eq!(waits.len(), 1, "one saved wait: {saved:?}");
    assert_eq!(waits[0].get("kind").and_then(aiden_json::Value::as_str), Some("approval"), "{saved:?}");
    let summary = waits[0].get("summary").and_then(aiden_json::Value::as_str).expect("a summary").to_owned();

    let mut app = app.relaunch_after_crash(|_| {});
    app.wait_until("interrupted reply card visible", |a| a.has_text("This reply was interrupted"));
    assert!(app.has_text("Aiden saved an approval request before it closed."), "the saved approval is named");
    assert!(app.role("list", "Saved approval requests").is_some(), "the saved requests list");
    assert!(app.has_text(&summary), "the card names the saved approval: {summary}");
    assert!(app.button("Allow once").is_none(), "the approval is never replayed");
    assert!(!app.workspace_dir().join("plan.txt").exists(), "the write never ran");
}

/// Spawns a raw loopback OpenAI-compatible server that either stalls before response headers
/// (`send_sse_chunk == None`) or sends HTTP 200 SSE + one text chunk and then holds the socket
/// open indefinitely until `release_tx` drops.
fn spawn_stalled_openai_server(
    send_sse_chunk: Option<&'static str>,
) -> (String, std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>, std::thread::JoinHandle<()>) {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let addr = listener.local_addr().expect("local addr");
    let (accepted_tx, accepted_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();

    let handle = std::thread::spawn(move || {
        listener.set_nonblocking(true).expect("nonblocking listener");
        let mut held = Vec::new();
        let mut notified = false;
        loop {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    drop(stream.set_nonblocking(false));
                    drop(stream.set_read_timeout(Some(std::time::Duration::from_millis(500))));
                    let mut req = Vec::new();
                    let mut buf = [0u8; 4096];
                    while let Ok(n) = stream.read(&mut buf) {
                        if n == 0 {
                            break;
                        }
                        req.extend_from_slice(&buf[..n]);
                        if req.windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                    }
                    let head = String::from_utf8_lossy(&req);
                    if head.starts_with("GET ") && head.contains("/models") {
                        let body = r#"{"data":[{"id":"stalled-model"}]}"#;
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        drop(stream.write_all(resp.as_bytes()));
                        drop(stream.flush());
                        continue;
                    }
                    if let Some(chunk) = send_sse_chunk {
                        let payload = format!(
                            "data: {{\"id\":\"stall-1\",\"object\":\"chat.completion.chunk\",\"choices\":[{{\"index\":0,\"delta\":{{\"role\":\"assistant\",\"content\":{:?}}},\"finish_reason\":null}}]}}\n\n",
                            chunk
                        );
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{}\r\n",
                            payload.len(),
                            payload
                        );
                        drop(stream.write_all(resp.as_bytes()));
                        drop(stream.flush());
                    }
                    if !notified {
                        accepted_tx.send(()).ok();
                        notified = true;
                    }
                    held.push(stream);
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    if release_rx.recv_timeout(std::time::Duration::from_millis(20)).is_ok() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        drop(held);
    });

    (format!("http://{addr}/v1"), accepted_rx, release_tx, handle)
}

#[test]
fn app_quit_aborts_stalled_provider_headers_and_sse_streams_without_blocking() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    for (label, chunk) in [("stalled-headers", None), ("stalled-mid-sse", Some("First stalled chunk"))] {
        let (base_url, accepted_rx, release_tx, server_thread) = spawn_stalled_openai_server(chunk);
        let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
        app.finish_lm_studio_onboarding();
        let target_url = base_url.clone();
        app.h.update(|s, _| {
            let mut providers = s.services.providers.all();
            for p in &mut providers {
                p.base_url.clone_from(&target_url);
            }
            s.services.providers.set(providers);
        });

        let prompt = format!("Quit promptly during {label}");
        app.send(&prompt);
        accepted_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap_or_else(|_| panic!("{label}: provider request should reach loopback server"));
        if let Some(expected_chunk) = chunk {
            app.wait_until("first stalled SSE chunk visible", |a| a.has_text_containing(expected_chunk));
        } else {
            app.wait_until("generation active while headers stall", |a| a.button("Stop generating").is_some());
        }

        // Watchdog guarantees that if quit hangs, we release the socket after 4s and fail loudly.
        let (quit_done_tx, quit_done_rx) = std::sync::mpsc::channel::<()>();
        let timed_out = Arc::new(AtomicBool::new(false));
        let timed_out_bg = Arc::clone(&timed_out);
        let watchdog = std::thread::spawn(move || {
            if quit_done_rx.recv_timeout(std::time::Duration::from_secs(4)).is_err() {
                timed_out_bg.store(true, Ordering::SeqCst);
            }
            release_tx.send(()).ok();
        });

        // Quit and relaunch while the provider socket is STILL open and silent. The new launch is no part of the quit.
        let mut relaunched = app.relaunch_with(|_| quit_done_tx.send(()).unwrap_or_default());
        drop(watchdog.join());
        drop(server_thread.join());

        assert!(
            !timed_out.load(Ordering::SeqCst),
            "{label}: app quit must abort the stalled provider HTTP/SSE stream before the server closes the socket"
        );
        relaunched.wait_until("persisted prompt survives stalled quit", |a| a.has_text_containing(&prompt));
        if chunk.is_some() {
            relaunched.wait_until("interrupted card offered after mid-SSE quit", |a| {
                a.has_text("This reply was interrupted")
            });
        }
    }
}
