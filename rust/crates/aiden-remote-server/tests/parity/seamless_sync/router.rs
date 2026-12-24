//! port-of: main/services/aiden-remote-router.test.ts
//!
//! Contract revision 74 over the real router: the phone hint stream, run prompt snapshots, Bot
//! session resume, and the capability list a paired desktop hears.

use std::collections::BTreeSet;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::{Value, json};
use aiden_live::remote_live_voice::{
    AidenRemoteLiveVoiceCredential, AidenRemoteLiveVoiceOptions, AidenRemoteLiveVoiceService,
};
use aiden_remote_host::host_runs::{
    AskOutcome, HostRunControls, HostRunOptions, HostRunOrigin, HostRunRegistry, HostRunService, HostRunServiceOptions,
    InputAdmission,
};
use aiden_remote_host::inbox_hints::{InboxHintOptions, InboxHintService};
use aiden_remote_host::state::DeviceType;
use aiden_remote_proto::seamless_sync::InboxHintDomain;
use aiden_remote_proto::{Capability, MAX_DESKTOP_SERVER_CAPABILITIES, tokens};
use aiden_remote_server::bots::RemoteBotsExtensions;
use aiden_remote_server::chats::ChatBots;
use aiden_remote_server::http::{Reply, ReplyBody};

use crate::aiden_remote_router_v05_hosts::Simulators;
use crate::bots_fixture::{LiveDevice, Port, bare_router};
use crate::support::{App, FakeAppControls, Options, RecordingHostRuns, error_code};

fn hint_service() -> Arc<InboxHintService> {
    Arc::new(InboxHintService::new(InboxHintOptions {
        heartbeat: Duration::from_secs(60),
        debounce: Duration::from_millis(10),
        ..InboxHintOptions::default()
    }))
}

fn listed(server: &Value, key: &str) -> Vec<String> {
    let values = server.get(key).and_then(Value::as_array).unwrap();
    values.iter().filter_map(Value::as_str).map(str::to_owned).collect()
}

/// A phone or desktop holding `capabilities` on a host with these revision 74 surfaces.
fn sync_options(
    capabilities: &[&'static str],
    device_type: DeviceType,
    hints: Option<&Arc<InboxHintService>>,
    runs: Option<Arc<dyn aiden_remote_host::ports::HostRunsPort>>,
) -> Options {
    let hints = hints.cloned();
    Options {
        v3: true,
        device_type,
        host_runs: runs,
        extend: Some(Box::new(move |extensions| extensions.inbox_hints = hints)),
        ..Options::with(capabilities)
    }
}

/// Reads an open event stream until `needle` arrives.
async fn read_until(body: &mut aiden_remote_server::sse::SseBody, seen: &mut String, needle: &str) {
    while !seen.contains(needle) {
        let frame = tokio::time::timeout(Duration::from_secs(5), body.next_frame()).await.expect("the stream stalled");
        seen.push_str(std::str::from_utf8(&frame.expect("the stream ended")).unwrap());
    }
}

fn header<'a>(reply: &'a Reply, name: &str) -> Option<&'a str> {
    reply.headers.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
}

/// A real run service whose `chat-1` waits for one approval with a typed reading.
fn waiting_run() -> Arc<HostRunService> {
    let registry = Arc::new(HostRunRegistry::new(HostRunOptions::new(Arc::new(|| 1_000.0))));
    registry.begin("run-snap-1", "chat-1", HostRunOrigin::Renderer);
    registry.publish(
        "run-snap-1",
        "chat:approval",
        &json!({
            "approvalId": "approval-snap-1",
            "toolCallId": "tool-1",
            "toolName": "run_command",
            "summary": "Run command: npm test",
            "scopes": ["once", "chat", "workspace"],
            "reading": { "explanation": "Runs the test suite", "tags": [{ "label": "Local", "tone": "calm" }] },
        }),
    );
    Arc::new(HostRunService::new(HostRunServiceOptions {
        registry,
        controls: HostRunControls {
            cancel: Arc::new(|_| false),
            approve: Arc::new(|_, _, _, _, _| false),
            answer: Arc::new(|_, _, _, _| AskOutcome::Rejected),
            admit_input: Arc::new(|_, _, _, _| {
                Box::pin(async { Err(aiden_remote_host::ports::unavailable()) })
                    as aiden_remote_host::util::BoxFut<'static, aiden_remote_host::HostResult<InputAdmission>>
            }),
        },
        now: Arc::new(|| 1_000.0),
        idempotency_ttl_ms: 600_000.0,
    }))
}

// rust-only: the SSE headers and heartbeat of main's hint service test "open immediately emits a
// ready frame, sets SSE headers, and sends heartbeats", which the server pump writes here.
#[tokio::test]
async fn an_idle_inbox_stream_is_uncached_and_sends_heartbeat_comments() {
    let hints = Arc::new(InboxHintService::new(InboxHintOptions {
        heartbeat: Duration::from_millis(25),
        ..InboxHintOptions::default()
    }));
    let holder = ["server:read", "chat:read", "inbox:events"];
    let phone = App::new(sync_options(&holder, DeviceType::Iphone, Some(&hints), None)).await;
    let stream = phone.get("/inbox/events").await;
    assert_eq!(stream.status, 200);
    assert_eq!(header(&stream, "content-type"), Some("text/event-stream; charset=utf-8"));
    assert_eq!(header(&stream, "cache-control"), Some("no-store"));
    let ReplyBody::Sse(mut body) = stream.body else { panic!("not an event stream") };
    let mut seen = String::new();
    read_until(&mut body, &mut seen, ": heartbeat\n\n").await;
    assert_eq!(seen, "event: ready\ndata: {\"protocolVersion\":1,\"type\":\"ready\"}\n\n: heartbeat\n\n");
}

/// ts: revision 74: inbox:events and runs:prompt-snapshot are phone-only opt-ins, enforce grants, and serve hints and prompt snapshots
#[tokio::test]
async fn the_sync_opt_ins_are_for_phones_and_serve_hints_and_prompt_snapshots() {
    for (device_type, wired, offered, negotiated) in [
        (DeviceType::Iphone, true, true, 200),
        (DeviceType::Android, true, true, 200),
        (DeviceType::Mac, true, false, 403),
        (DeviceType::Linux, true, false, 403),
        (DeviceType::Iphone, false, false, 404),
    ] {
        let hints = wired.then(hint_service);
        let runs = wired.then(|| RecordingHostRuns::fixture(Arc::default()));
        let options = sync_options(&["server:read", "chat:read"], device_type, hints.as_ref(), runs);
        let app = App::new(Options { accepts_progress: true, ..options }).await;
        let server = app.get("/server").await.json().unwrap();
        let features = listed(&server, "features");
        assert!(features.len() <= 32);
        assert!(!features.iter().any(|feature| feature.contains("inbox:") || feature.contains("prompt-snapshot")));
        for grant in ["inbox:events", "runs:prompt-snapshot"] {
            let case = format!("{grant} {device_type:?} wired={wired}");
            assert_eq!(listed(&server, "serverCapabilities").iter().any(|token| token == grant), offered, "{case}");
            let negotiate = App::authed("POST", "/device/capabilities").json(&json!({ "accepts": [grant] }));
            assert_eq!(app.send(negotiate).await.status, negotiated, "{case}");
        }
    }

    let holder = ["server:read", "chat:read", "inbox:events"];
    let hints = hint_service();
    let phone = App::new(sync_options(&holder, DeviceType::Iphone, Some(&hints), None)).await;
    assert_eq!(phone.get("/inbox/events?after=1").await.status, 400);
    let stream = phone.get("/inbox/events").await;
    assert_eq!(stream.status, 200);
    assert!(header(&stream, "content-type").is_some_and(|value| value.starts_with("text/event-stream")));
    let ReplyBody::Sse(mut body) = stream.body else { panic!("not an event stream") };
    let mut seen = String::new();
    read_until(&mut body, &mut seen, "event: ready\ndata: {\"protocolVersion\":1,\"type\":\"ready\"}\n\n").await;
    // The phone holds no Bot grant, so only the chat change reaches it.
    hints.notify(InboxHintDomain::Bots);
    hints.notify(InboxHintDomain::Chats);
    let hint = "event: hint\ndata: {\"protocolVersion\":1,\"type\":\"hint\",\"domains\":[\"chats\"]}\n\n";
    read_until(&mut body, &mut seen, hint).await;
    assert!(!seen.contains("\"bots\""));
    // Revoking the phone drops the open connection.
    hints.revoke_device(&phone.devices.device_id);
    let end = tokio::time::timeout(Duration::from_secs(5), body.next_frame()).await.expect("the stream stays open");
    assert!(end.is_none(), "a revoked phone hears nothing more");

    let desktop = App::new(sync_options(&holder, DeviceType::Mac, Some(&hints), None)).await;
    let refused = desktop.get("/inbox/events").await;
    assert_eq!((refused.status, error_code(&refused).as_str()), (403, "capability_denied"));
    let unwired = App::new(sync_options(&holder, DeviceType::Iphone, None, None)).await;
    assert_eq!(unwired.get("/inbox/events").await.status, 404);

    let runs = waiting_run();
    let prompt =
        ["server:read", "chat:read", "runs:observe", "runs:prompt-snapshot", "approval:cards", "approval:plain-words"];
    let phone = App::new(sync_options(&prompt, DeviceType::Iphone, None, Some(runs.clone()))).await;
    let route = "/chats/chat-1/runs/current/prompt";
    assert_eq!(phone.get(&format!("{route}?after=0")).await.status, 400);
    let answer = phone.get(route).await;
    assert_eq!(answer.status, 200);
    let answer = answer.json().unwrap();
    assert_eq!(answer.get("protocolVersion").and_then(Value::as_f64), Some(1.0));
    for (key, value) in [("chatId", "chat-1"), ("runId", "run-snap-1"), ("state", "needs_approval")] {
        assert_eq!(answer.get(key).and_then(Value::as_str), Some(value));
    }
    let approvals = answer.get("approvals").and_then(Value::as_array).unwrap();
    assert_eq!(approvals.len(), 1);
    let explanation = approvals[0].get("card").and_then(|card| card.get("explanation")).and_then(Value::as_str);
    assert_eq!(explanation, Some("Runs the test suite"));
    assert!(approvals[0].get("details").is_none() && approvals[0].get("reading").is_none(), "phones get the card only");
    assert_eq!(answer.get("questions"), Some(&json!([])));

    let all: &[&'static str] = &["server:read", "chat:read", "runs:observe", "runs:prompt-snapshot"];
    let without = |missing: &str| all.iter().copied().filter(|grant| *grant != missing).collect::<Vec<_>>();
    for (case, grants, device_type, bot_chat, status) in [
        ("missing runs:prompt-snapshot", without("runs:prompt-snapshot"), DeviceType::Iphone, false, 403),
        ("missing runs:observe", without("runs:observe"), DeviceType::Iphone, false, 403),
        ("missing chat:read", without("chat:read"), DeviceType::Iphone, false, 403),
        ("a desktop", all.to_vec(), DeviceType::Mac, false, 403),
        ("a Bot chat without bot:read", all.to_vec(), DeviceType::Iphone, true, 404),
    ] {
        let options = sync_options(&grants, device_type, None, Some(runs.clone()));
        let app = App::new(Options { bot_chat: bot_chat.then(ChatBots::default), ..options }).await;
        assert_eq!(app.get(route).await.status, status, "{case}");
    }
}

/// ts: revision 73: GET /bots/:botId/session/events keeps requireNoQuery and forwards Last-Event-ID header in options
#[tokio::test]
async fn a_bot_session_stream_takes_its_cursor_from_the_header_only() {
    let port = Port::silent(&[]);
    let bots = RemoteBotsExtensions {
        bots: Some(port.clone()),
        sessions: Some(port.clone()),
        ..RemoteBotsExtensions::default()
    };
    let router = bare_router(LiveDevice::new("device-1", &["server:read", "chat:read", "bot:read"]), bots);
    let events = |cursor: Option<&str>| {
        let request = App::authed("GET", "/bots/bot-1/session/events");
        router.handle(match cursor {
            Some(cursor) => request.header("last-event-id", cursor),
            None => request,
        })
    };
    let query = router.handle(App::authed("GET", "/bots/bot-1/session/events?after=epoch:1")).await;
    assert_eq!(query.status, 400);
    assert!(port.take().is_empty());

    for (cursor, forwarded) in [(Some("  epoch_1:42  "), Some("epoch_1:42")), (Some("   "), None), (None, None)] {
        assert_eq!(events(cursor).await.status, 200);
        let calls = port.take();
        let opened = calls.iter().find(|(name, _)| name == "openEvents").map(|(_, args)| args).unwrap();
        let options = opened.as_array().unwrap()[2].as_array().unwrap();
        let last = options.iter().find_map(|option| option.get("lastEventId")).and_then(Value::as_str);
        assert_eq!(last, forwarded, "{cursor:?}");
    }
}

/// Every optional surface wired, for a device of `device_type` that accepts every grant.
fn everything(device_type: DeviceType) -> Options {
    let app_controls = Arc::new(FakeAppControls::default());
    app_controls.enabled.store(true, Ordering::SeqCst);
    let live = AidenRemoteLiveVoiceService::new(AidenRemoteLiveVoiceOptions::new(
        || Box::pin(async { true }),
        || Box::pin(async { AidenRemoteLiveVoiceCredential::ApiKey("local-test-key".to_owned()) }),
        |_| Box::pin(async { Err("no provider".to_owned()) }),
    ));
    let runs = RecordingHostRuns::fixture(Arc::new(Mutex::default()));
    Options {
        accepts_bot: true,
        accepts_progress: true,
        questions: true,
        skills: true,
        host_feed: true,
        approval_settings: true,
        app_controls: Some(app_controls),
        opt_ins: tokens::OPT_IN_CAPABILITIES.iter().map(|capability| capability.as_str()).collect(),
        extend: Some(Box::new(|extensions| {
            extensions.inbox_hints = Some(hint_service());
            extensions.live_voice = Some(Arc::new(live));
            extensions.simulators = Some(Simulators::desktop(true));
            extensions.app_proposals = Some(crate::app_proposals::spending_card().remote);
            extensions.push = Some(crate::push::router::configured_routes());
            extensions.bots.bots = Some(Port::silent(&[]));
        })),
        ..sync_options(&["server:read", "chat:read", "agents:read"], device_type, None, Some(runs))
    }
}

// rust-only: main's "a fully wired host keeps desktop serverCapabilities within the shipped 64-entry budget while phones keep their opt-ins"
#[tokio::test]
async fn a_fully_wired_host_keeps_a_desktops_capabilities_within_the_shipped_budget() {
    let phone_only = [
        "agents:worktrees",
        "agents:background-v1",
        "agents:control-v1",
        "agents:questions-v1",
        "agents:acceptance-v1",
        "agents:custom-v1",
        "agents:usage-v1",
        "agents:watchdog-v1",
        "agents:workflows-v1",
        "agents:workflow-resume-v1",
        "live:voice",
        "inbox:events",
        "runs:prompt-snapshot",
        "simulators:mobile",
        "app-proposals:read",
        "push:alerts",
    ];
    let desktop_only = ["simulators:control", "host:events"];
    let every: BTreeSet<String> = Capability::ALL.iter().map(|capability| capability.as_str().to_owned()).collect();
    for (device_type, refused) in [
        (DeviceType::Mac, phone_only.as_slice()),
        (DeviceType::Linux, phone_only.as_slice()),
        (DeviceType::Iphone, desktop_only.as_slice()),
        (DeviceType::Ipad, desktop_only.as_slice()),
        (DeviceType::Android, desktop_only.as_slice()),
    ] {
        let app = App::new(everything(device_type)).await;
        let offered = listed(&app.get("/server").await.json().unwrap(), "serverCapabilities");
        let unique: BTreeSet<String> = offered.iter().cloned().collect();
        assert_eq!(unique.len(), offered.len(), "{device_type:?} hears a grant twice");
        let mut expected = every.clone();
        expected.retain(|grant| !refused.contains(&grant.as_str()));
        assert_eq!(unique, expected, "{device_type:?}");
        if refused == phone_only.as_slice() {
            assert!(
                offered.len() <= MAX_DESKTOP_SERVER_CAPABILITIES,
                "{device_type:?} hears {} grants; shipped desktops refuse more than {MAX_DESKTOP_SERVER_CAPABILITIES}",
                offered.len(),
            );
        }
    }

    // A desktop cannot negotiate what it is never offered, or its grants would outgrow the list.
    let desktop = App::new(everything(DeviceType::Mac)).await;
    for grant in phone_only.iter().filter(|grant| **grant != "simulators:mobile") {
        assert!(Capability::parse(grant).is_some());
        let negotiate = App::authed("POST", "/device/capabilities").json(&json!({ "accepts": [*grant] }));
        let refused = desktop.send(negotiate).await;
        assert_eq!((refused.status, error_code(&refused).as_str()), (403, "capability_denied"), "{grant}");
    }
}
