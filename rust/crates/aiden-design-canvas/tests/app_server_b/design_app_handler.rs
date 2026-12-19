//! port-of: main/handlers/design-app.test.ts

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_design_canvas::app_server_b::app_tool::{
    DesignAppToolBoards, DesignAppToolServers, DesignBoardRuntime, DesignBoardSnapshot, DesignBoardStartInput,
    DesignBoardStatus, DesignComponentDiscovery,
};
use aiden_design_canvas::app_server_b::handler::{
    DesignAppChat, DesignAppHandlerDeps, DesignAppHandlerServers, DesignModeCardEnterDeps, HandlerFn, HandlerWorkspace,
    SaveWatchOffEntry, register_design_app_handlers, run_design_mode_card_enter,
};
use aiden_design_canvas::app_server_b::launch_support::{
    BoxFuture, ConsentCard, ConsentRequestInput, ConsentService, DESIGN_APP_CONSENT_TIMEOUT_MS, DesignAppConsent,
    DesignAppConsentBy, DesignAppConsentOwner, DesignAppConsentResult, DesignAppLogs, DesignAppRunningScan,
    DesignAppRunningServer, DesignAppScaffoldResult, DesignAppsSnapshot, LaunchConsentCard, UnsubscribeFn,
    WorkspacePermission,
};
use aiden_design_canvas::app_server_b::server_main::{
    DESIGN_APP_LOG_MAX_BYTES, DesignAppChooseInput, DesignAppConnectInput, DesignAppLogsOptions, DesignAppRoutesResult,
    DesignAppRunningInput, DesignAppScaffoldInput, DesignAppScaffoldPage, DesignAppStartInput,
};
use aiden_design_core::design_app::{
    DesignAppPhase, DesignAppProblem, DesignAppSource, DesignAppStatus, DesignAppsTarget, MockRefusal,
};
use serde_json::{Value, json};

#[derive(Clone)]
struct FakeEvent {
    window_id: u64,
    document_id: String,
    is_subframe: bool,
    destroyed: Arc<AtomicBool>,
}

struct FakeOwner {
    id: u64,
    document_id: String,
    destroyed: Arc<AtomicBool>,
    sent: Arc<Mutex<Vec<(String, Value)>>>,
}

impl DesignAppConsentOwner for FakeOwner {
    fn kind(&self) -> Option<&str> {
        None
    }
    fn id(&self) -> u64 {
        self.id
    }
    fn document_id(&self) -> &str {
        &self.document_id
    }
    fn is_destroyed(&self) -> bool {
        self.destroyed.load(Ordering::Relaxed)
    }
    fn send(&self, channel: &str, payload: Value) -> Result<(), String> {
        self.sent.lock().unwrap().push((channel.to_owned(), payload));
        Ok(())
    }
    fn on_invalidated(&self, _listener: Box<dyn Fn() + Send + Sync>) -> UnsubscribeFn {
        Box::new(|| {})
    }
}

struct WindowPair {
    from_main: FakeEvent,
    from_subframe: FakeEvent,
}

fn window_contents(id: u64) -> WindowPair {
    let destroyed = Arc::new(AtomicBool::new(false));
    WindowPair {
        from_main: FakeEvent {
            window_id: id,
            document_id: format!("7:{id}:frame-{id}"),
            is_subframe: false,
            destroyed: Arc::clone(&destroyed),
        },
        from_subframe: FakeEvent {
            window_id: id,
            document_id: format!("7:{}:sub-{id}", 100 + id),
            is_subframe: true,
            destroyed,
        },
    }
}

fn owner_from_event(event: &FakeEvent) -> Result<Arc<dyn DesignAppConsentOwner>, String> {
    if event.is_subframe || event.destroyed.load(Ordering::Relaxed) {
        return Err("Active renderer required.".to_owned());
    }
    Ok(Arc::new(FakeOwner {
        id: event.window_id,
        document_id: event.document_id.clone(),
        destroyed: Arc::clone(&event.destroyed),
        sent: Arc::new(Mutex::new(Vec::new())),
    }))
}

fn make_status(phase: DesignAppPhase, source: DesignAppSource) -> DesignAppStatus {
    DesignAppStatus {
        workspace_id: "site".to_owned(),
        app_root: ".".to_owned(),
        source,
        url: None,
        framework: None,
        framework_label: "Vite".to_owned(),
        manager: None,
        script: None,
        phase,
        since: 1,
        origin: None,
        port: None,
        started_by: None,
        exit_code: None,
        signal: None,
        tail: None,
        problem: None,
        mock: None,
        revision: 1,
    }
}

fn lookup_chat(chat_id: &str) -> Option<DesignAppChat> {
    match chat_id {
        "site-chat" => Some(DesignAppChat {
            id: "site-chat".to_owned(),
            workspace_id: Some("site".to_owned()),
            bot_id: None,
            has_owner: false,
            design_mode: Some(true),
        }),
        "chat-chat" => Some(DesignAppChat {
            id: "chat-chat".to_owned(),
            workspace_id: Some("site".to_owned()),
            bot_id: None,
            has_owner: false,
            design_mode: None,
        }),
        "bot-chat" => Some(DesignAppChat {
            id: "bot-chat".to_owned(),
            workspace_id: Some("site".to_owned()),
            bot_id: Some("bot-1".to_owned()),
            has_owner: false,
            design_mode: None,
        }),
        "routine-chat" => Some(DesignAppChat {
            id: "routine-chat".to_owned(),
            workspace_id: Some("site".to_owned()),
            bot_id: None,
            has_owner: true,
            design_mode: None,
        }),
        "folderless-chat" => Some(DesignAppChat {
            id: "folderless-chat".to_owned(),
            workspace_id: Some("remote-only".to_owned()),
            bot_id: None,
            has_owner: false,
            design_mode: None,
        }),
        _ => None,
    }
}

fn make_scan() -> DesignAppRunningScan {
    DesignAppRunningScan {
        workspace_id: "site".to_owned(),
        ok: true,
        incomplete: false,
        servers: vec![DesignAppRunningServer {
            port: 5173,
            pid: 300,
            origin: Some("http://127.0.0.1:5173".to_owned()),
            app_root: ".".to_owned(),
            folder: ".".to_owned(),
            process_name: "vite".to_owned(),
            connectable: true,
            why: None,
        }],
    }
}

#[derive(Clone, Debug)]
struct RecordedCall {
    method: String,
    payload: Value,
}

type ScaffoldOverride = Arc<dyn Fn(&DesignAppScaffoldInput) -> DesignAppScaffoldResult + Send + Sync>;

struct FakeServers {
    calls: Arc<Mutex<Vec<RecordedCall>>>,
    scaffold_override: Option<ScaffoldOverride>,
}

impl DesignAppToolServers for FakeServers {
    fn snapshot(&self, workspace_id: &str) -> BoxFuture<'static, DesignAppsSnapshot> {
        self.calls.lock().unwrap().push(RecordedCall { method: "snapshot".to_owned(), payload: json!(workspace_id) });
        let snap = DesignAppsSnapshot {
            workspace_id: "site".to_owned(),
            target: DesignAppsTarget::Single,
            apps: vec![make_status(DesignAppPhase::Running, DesignAppSource::Started)],
            candidates: Vec::new(),
            chosen: Vec::new(),
            mock: None,
        };
        Box::pin(async move { snap })
    }

    fn start(&self, input: DesignAppStartInput) -> BoxFuture<'static, DesignAppStatus> {
        self.calls.lock().unwrap().push(RecordedCall {
            method: "start".to_owned(),
            payload: json!({
                "workspaceId": input.workspace_id,
                "chatId": input.chat_id,
                "appRoot": input.app_root,
                "by": input.by,
                "permission": input.permission,
                "ownerId": input.owner.as_ref().map(|o| o.id()),
                "ownerDoc": input.owner.as_ref().map(|o| o.document_id()),
            }),
        });
        Box::pin(async { make_status(DesignAppPhase::Running, DesignAppSource::Started) })
    }

    fn stop(&self, workspace_id: &str, app_root: &str) -> BoxFuture<'static, DesignAppStatus> {
        self.calls.lock().unwrap().push(RecordedCall {
            method: "stop".to_owned(),
            payload: json!({ "workspaceId": workspace_id, "appRoot": app_root }),
        });
        Box::pin(async { make_status(DesignAppPhase::Stopped, DesignAppSource::Started) })
    }

    fn restart(&self, input: DesignAppStartInput) -> BoxFuture<'static, DesignAppStatus> {
        self.calls.lock().unwrap().push(RecordedCall {
            method: "restart".to_owned(),
            payload: json!({
                "workspaceId": input.workspace_id,
                "appRoot": input.app_root,
                "install": input.install,
                "by": input.by,
            }),
        });
        Box::pin(async { make_status(DesignAppPhase::Running, DesignAppSource::Started) })
    }

    fn choose(&self, input: DesignAppChooseInput) -> BoxFuture<'static, DesignAppStatus> {
        self.calls.lock().unwrap().push(RecordedCall {
            method: "choose".to_owned(),
            payload: json!({
                "workspaceId": input.workspace_id,
                "appRoot": input.app_root,
                "script": input.script,
                "by": input.by,
            }),
        });
        Box::pin(async { make_status(DesignAppPhase::Running, DesignAppSource::Started) })
    }

    fn logs(
        &self,
        workspace_id: &str,
        app_root: &str,
        options: DesignAppLogsOptions,
    ) -> BoxFuture<'static, DesignAppLogs> {
        self.calls.lock().unwrap().push(RecordedCall {
            method: "logs".to_owned(),
            payload: json!({
                "workspaceId": workspace_id,
                "appRoot": app_root,
                "after": options.after,
                "run": options.run,
                "maxBytes": options.max_bytes,
            }),
        });
        Box::pin(async {
            DesignAppLogs { run: None, text: "ready".to_owned(), from: 0, next: 5, end: 5, truncated: false }
        })
    }

    fn on_status(&self, _listener: Box<dyn Fn(DesignAppsSnapshot) + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        Box::new(|| {})
    }

    fn routes(&self, _workspace_id: &str, _app_root: Option<String>) -> BoxFuture<'static, DesignAppRoutesResult> {
        Box::pin(async { DesignAppRoutesResult::Unavailable })
    }

    fn scaffold(&self, input: DesignAppScaffoldInput) -> BoxFuture<'static, DesignAppScaffoldResult> {
        let page_id = match &input.page {
            DesignAppScaffoldPage::PageId(id) => Some(id.clone()),
            DesignAppScaffoldPage::TurnPages(_) => None,
        };
        self.calls.lock().unwrap().push(RecordedCall {
            method: "scaffold".to_owned(),
            payload: json!({
                "workspaceId": input.workspace_id,
                "chatId": input.chat_id,
                "by": input.by,
                "permission": input.permission,
                "pageId": page_id,
                "ownerId": input.owner.as_ref().map(|o| o.id()),
                "ownerDoc": input.owner.as_ref().map(|o| o.document_id()),
            }),
        });
        let res = if let Some(ref f) = self.scaffold_override {
            f(&input)
        } else {
            let mut app = make_status(DesignAppPhase::Running, DesignAppSource::Started);
            app.app_root = "design-app".to_owned();
            app.mock = Some(true);
            DesignAppScaffoldResult::Existing { root: "design-app".to_owned(), app }
        };
        Box::pin(async move { res })
    }
}

impl DesignAppHandlerServers for FakeServers {
    fn running(&self, input: DesignAppRunningInput) -> BoxFuture<'static, DesignAppRunningScan> {
        self.calls.lock().unwrap().push(RecordedCall {
            method: "running".to_owned(),
            payload: json!({
                "workspaceId": input.workspace_id,
                "permission": input.permission,
                "ownerDoc": input.owner.as_ref().map(|o| o.document_id()),
            }),
        });
        Box::pin(async { make_scan() })
    }

    fn connect(&self, input: DesignAppConnectInput) -> BoxFuture<'static, DesignAppStatus> {
        self.calls.lock().unwrap().push(RecordedCall {
            method: "connect".to_owned(),
            payload: json!({
                "workspaceId": input.workspace_id,
                "chatId": input.chat_id,
                "by": "person",
                "permission": input.permission,
                "port": input.port,
                "pid": input.pid,
                "ownerId": input.owner.as_ref().map(|o| o.id()),
                "ownerDoc": input.owner.as_ref().map(|o| o.document_id()),
            }),
        });
        Box::pin(async { make_status(DesignAppPhase::Running, DesignAppSource::Attached) })
    }

    fn retry(&self, input: DesignAppStartInput) -> BoxFuture<'static, DesignAppStatus> {
        self.calls.lock().unwrap().push(RecordedCall {
            method: "retry".to_owned(),
            payload: json!({
                "workspaceId": input.workspace_id,
                "appRoot": input.app_root,
                "by": input.by,
                "permission": input.permission,
                "ownerId": input.owner.as_ref().map(|o| o.id()),
            }),
        });
        Box::pin(async { make_status(DesignAppPhase::Running, DesignAppSource::Started) })
    }
}

struct FakeBoards {
    calls: Arc<Mutex<Vec<RecordedCall>>>,
}

fn make_board_status(phase: DesignAppPhase) -> DesignBoardStatus {
    DesignBoardStatus {
        workspace_id: "site".to_owned(),
        app_root: ".".to_owned(),
        framework: None,
        framework_label: Some("Vite".to_owned()),
        phase,
        since: 1,
        origin: None,
        port: None,
        started_by: None,
        exit_code: None,
        signal: None,
        tail: None,
        problem: None,
        runtime: DesignBoardRuntime::AppVite,
        revision: 1,
    }
}

impl DesignAppToolBoards for FakeBoards {
    fn snapshot(&self, workspace_id: &str) -> BoxFuture<'static, DesignBoardSnapshot> {
        self.calls
            .lock()
            .unwrap()
            .push(RecordedCall { method: "boardSnapshot".to_owned(), payload: json!(workspace_id) });
        let ws = workspace_id.to_owned();
        Box::pin(async move {
            DesignBoardSnapshot { workspace_id: ws, boards: vec![make_board_status(DesignAppPhase::Running)] }
        })
    }

    fn start(&self, input: DesignBoardStartInput) -> BoxFuture<'static, DesignBoardStatus> {
        self.calls
            .lock()
            .unwrap()
            .push(RecordedCall { method: "boardStart".to_owned(), payload: json!({ "appRoot": input.app_root }) });
        Box::pin(async { make_board_status(DesignAppPhase::Running) })
    }

    fn stop(&self, workspace_id: &str, app_root: &str) -> BoxFuture<'static, DesignBoardStatus> {
        self.calls.lock().unwrap().push(RecordedCall {
            method: "boardStop".to_owned(),
            payload: json!({ "workspaceId": workspace_id, "appRoot": app_root }),
        });
        Box::pin(async { make_board_status(DesignAppPhase::Stopped) })
    }

    fn restart(&self, input: DesignBoardStartInput) -> BoxFuture<'static, DesignBoardStatus> {
        self.calls
            .lock()
            .unwrap()
            .push(RecordedCall { method: "boardRestart".to_owned(), payload: json!({ "appRoot": input.app_root }) });
        Box::pin(async { make_board_status(DesignAppPhase::Running) })
    }

    fn retry(&self, input: DesignBoardStartInput) -> BoxFuture<'static, DesignBoardStatus> {
        self.calls
            .lock()
            .unwrap()
            .push(RecordedCall { method: "boardRetry".to_owned(), payload: json!({ "appRoot": input.app_root }) });
        Box::pin(async { make_board_status(DesignAppPhase::Running) })
    }

    fn logs(
        &self,
        workspace_id: &str,
        app_root: &str,
        after: Option<usize>,
        max_bytes: usize,
    ) -> BoxFuture<'static, DesignAppLogs> {
        self.calls.lock().unwrap().push(RecordedCall {
            method: "boardLogs".to_owned(),
            payload: json!({ "workspaceId": workspace_id, "appRoot": app_root, "after": after, "maxBytes": max_bytes }),
        });
        Box::pin(async {
            DesignAppLogs { run: None, text: "board ready".to_owned(), from: 0, next: 11, end: 11, truncated: false }
        })
    }

    fn on_status(&self, _listener: Box<dyn Fn(DesignBoardSnapshot) + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        Box::new(|| {})
    }
}

struct Harness {
    handlers: HashMap<String, HandlerFn<FakeEvent>>,
    calls: Arc<Mutex<Vec<RecordedCall>>>,
    consent: Arc<DesignAppConsent>,
}

impl Harness {
    async fn invoke(&self, channel: &str, event: &FakeEvent, args: Vec<Value>) -> Result<Value, String> {
        let handler = self.handlers.get(channel).unwrap_or_else(|| panic!("{channel} is registered"));
        handler(event.clone(), args).await
    }
}

fn harness(enabled: bool, scaffold_override: Option<ScaffoldOverride>) -> Harness {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let consent = Arc::new(DesignAppConsent::new(DESIGN_APP_CONSENT_TIMEOUT_MS));
    let servers = Arc::new(FakeServers { calls: Arc::clone(&calls), scaffold_override });
    let calls_swo = Arc::clone(&calls);
    let handlers = register_design_app_handlers(DesignAppHandlerDeps {
        enabled: Arc::new(move || enabled),
        owner: Arc::new(owner_from_event),
        get_chat: Arc::new(|id| Box::pin(async move { lookup_chat(&id) })),
        workspace: Arc::new(|ws_id| {
            Box::pin(async move {
                match ws_id.as_str() {
                    "site" => Some(HandlerWorkspace {
                        id: "site".to_owned(),
                        folder_path: Some("/Users/person/site".to_owned()),
                        permission: WorkspacePermission::Ask,
                    }),
                    "remote-only" => Some(HandlerWorkspace {
                        id: "remote-only".to_owned(),
                        folder_path: None,
                        permission: WorkspacePermission::Ask,
                    }),
                    _ => None,
                }
            })
        }),
        servers,
        boards: None,
        discover_components: None,
        page_on_screen: Arc::new(|chat_id, page_id| {
            Box::pin(async move { chat_id == "site-chat" && page_id == "page-1" })
        }),
        consent: Arc::clone(&consent) as Arc<dyn ConsentService>,
        save_watch_off: Arc::new(move |ws_id| {
            calls_swo.lock().unwrap().push(RecordedCall { method: "saveWatchOff".to_owned(), payload: json!(ws_id) });
            if ws_id == "site" {
                vec![SaveWatchOffEntry { app_root: "apps/web".to_owned(), since: 4 }]
            } else {
                Vec::new()
            }
        }),
    });
    Harness { handlers, calls, consent }
}

fn person_channels() -> Vec<(&'static str, Vec<Value>)> {
    vec![
        ("designApp:status:get", vec![json!("site-chat")]),
        ("designApp:saveWatchOff:get", vec![json!("site-chat")]),
        ("designApp:start", vec![json!("site-chat")]),
        ("designApp:stop", vec![json!("site-chat"), json!(".")]),
        ("designApp:restart", vec![json!("site-chat"), json!("."), json!({})]),
        ("designApp:choose", vec![json!("site-chat"), json!(".")]),
        ("designApp:logs", vec![json!("site-chat"), json!("."), json!({})]),
        ("designApp:running", vec![json!("site-chat")]),
        ("designApp:connect", vec![json!("site-chat"), json!({ "port": 5173, "pid": 300 })]),
        ("designApp:retry", vec![json!("site-chat"), json!(".")]),
        ("designApp:scaffold", vec![json!("site-chat"), json!({ "pageId": "page-1" })]),
        ("designApp:boardStatus:get", vec![json!("site-chat")]),
        ("designApp:boardStart", vec![json!("site-chat"), json!(".")]),
        ("designApp:boardStop", vec![json!("site-chat"), json!(".")]),
        ("designApp:boardRestart", vec![json!("site-chat"), json!(".")]),
        ("designApp:boardRetry", vec![json!("site-chat"), json!(".")]),
        ("designApp:boardLogs", vec![json!("site-chat"), json!("."), json!({})]),
        ("designApp:components", vec![json!("site-chat")]),
    ]
}

/// ts: every designApp channel is registered, and every handler refuses while the flag is off
#[tokio::test]
async fn every_design_app_channel_is_registered_and_refuses_while_flag_is_off() {
    let on = harness(true, None);
    let mut registered: Vec<String> = on.handlers.keys().cloned().collect();
    registered.sort();
    let mut expected: Vec<String> = person_channels().into_iter().map(|(ch, _)| ch.to_owned()).collect();
    expected.push("designApp:consentAnswer".to_owned());
    expected.sort();
    assert_eq!(registered, expected);

    let off = harness(false, None);
    let win = window_contents(1);
    for (channel, args) in person_channels() {
        let err = off.invoke(channel, &win.from_main, args).await.expect_err(channel);
        assert!(err.contains("not available"), "{channel}: {err}");
    }
    let ans = off.invoke("designApp:consentAnswer", &win.from_main, vec![json!("r1"), json!("allow")]).await.unwrap();
    assert_eq!(ans, json!(false));
    assert!(off.calls.lock().unwrap().is_empty());
}

/// ts: every designApp handler refuses a subframe sender
#[tokio::test]
async fn every_design_app_handler_refuses_a_subframe_sender() {
    let h = harness(true, None);
    let win = window_contents(1);
    for (channel, args) in person_channels() {
        let err = h.invoke(channel, &win.from_subframe, args).await.expect_err(channel);
        assert!(err.contains("Active renderer required"), "{channel}: {err}");
    }
    let ans = h.invoke("designApp:consentAnswer", &win.from_subframe, vec![json!("r1"), json!("allow")]).await.unwrap();
    assert_eq!(ans, json!(false));
    assert!(h.calls.lock().unwrap().is_empty());
}

/// ts: status:get, start, stop, restart, choose and logs refuse a Bot chat, a missing chat and a chat whose workspace has no folder
#[tokio::test]
async fn channels_refuse_bot_missing_and_folderless_chats() {
    let h = harness(true, None);
    let win = window_contents(1);
    for chat_id in ["bot-chat", "routine-chat", "missing-chat", "folderless-chat"] {
        for (channel, args) in person_channels() {
            let mut call_args = vec![json!(chat_id)];
            call_args.extend(args.into_iter().skip(1));
            assert!(h.invoke(channel, &win.from_main, call_args).await.is_err(), "{channel} {chat_id}");
        }
    }
    assert!(h.calls.lock().unwrap().is_empty());
}

/// ts: start passes by person, the sender's document owner and the workspace permission
#[tokio::test]
async fn start_passes_by_person_document_owner_and_permission() {
    let h = harness(true, None);
    let win = window_contents(3);
    h.invoke("designApp:start", &win.from_main, vec![json!("site-chat")]).await.unwrap();
    h.invoke("designApp:start", &win.from_main, vec![json!("site-chat"), json!("apps/web")]).await.unwrap();
    h.invoke("designApp:restart", &win.from_main, vec![json!("site-chat"), json!("."), json!({ "install": true })])
        .await
        .unwrap();
    h.invoke("designApp:choose", &win.from_main, vec![json!("site-chat"), json!("apps/web"), json!("storybook")])
        .await
        .unwrap();

    {
        let calls = h.calls.lock().unwrap();
        assert_eq!(calls[0].method, "start");
        assert_eq!(calls[0].payload["by"], json!("person"));
        assert_eq!(calls[0].payload["chatId"], json!("site-chat"));
        assert_eq!(calls[0].payload["workspaceId"], json!("site"));
        assert_eq!(calls[0].payload["permission"], json!("ask"));
        assert_eq!(calls[0].payload["appRoot"], Value::Null);
        assert_eq!(calls[0].payload["ownerId"], json!(3));
        assert_eq!(calls[0].payload["ownerDoc"], json!(win.from_main.document_id));
        assert_eq!(calls[1].payload["appRoot"], json!("apps/web"));
        assert_eq!(calls[2].method, "restart");
        assert_eq!(calls[2].payload["appRoot"], json!("."));
        assert_eq!(calls[2].payload["install"], json!(true));
        assert_eq!(calls[2].payload["by"], json!("person"));
        assert_eq!(calls[3].method, "choose");
        assert_eq!(calls[3].payload["appRoot"], json!("apps/web"));
        assert_eq!(calls[3].payload["script"], json!("storybook"));
        assert_eq!(calls[3].payload["by"], json!("person"));
    }

    h.invoke("designApp:stop", &win.from_main, vec![json!("site-chat"), json!(".")]).await.unwrap();
    assert_eq!(h.calls.lock().unwrap().last().unwrap().payload, json!({ "workspaceId": "site", "appRoot": "." }));

    let logs = h
        .invoke("designApp:logs", &win.from_main, vec![json!("site-chat"), json!("."), json!({ "after": 12 })])
        .await
        .unwrap();
    assert_eq!(logs, json!({ "text": "ready", "from": 0, "next": 5, "end": 5, "truncated": false }));
    assert_eq!(
        h.calls.lock().unwrap().last().unwrap().payload,
        json!({ "workspaceId": "site", "appRoot": ".", "after": 12, "run": null, "maxBytes": DESIGN_APP_LOG_MAX_BYTES })
    );

    h.invoke(
        "designApp:logs",
        &win.from_main,
        vec![json!("site-chat"), json!("."), json!({ "after": 12, "run": "job_00000002" })],
    )
    .await
    .unwrap();
    assert_eq!(h.calls.lock().unwrap().last().unwrap().payload["run"], json!("job_00000002"));

    h.invoke("designApp:status:get", &win.from_main, vec![json!("site-chat")]).await.unwrap();
    assert_eq!(h.calls.lock().unwrap().last().unwrap().method, "snapshot");
    assert_eq!(h.calls.lock().unwrap().last().unwrap().payload, json!("site"));
}

/// ts: consentAnswer from another window is refused
#[tokio::test]
async fn consent_answer_from_another_window_is_refused() {
    let h = harness(true, None);
    let asking = window_contents(1);
    let other = window_contents(2);
    let sent = Arc::new(Mutex::new(Vec::new()));
    let owner: Arc<dyn DesignAppConsentOwner> = Arc::new(FakeOwner {
        id: asking.from_main.window_id,
        document_id: asking.from_main.document_id.clone(),
        destroyed: Arc::clone(&asking.from_main.destroyed),
        sent: Arc::clone(&sent),
    });

    let pending = h.consent.request(ConsentRequestInput {
        key: "site\0.".to_owned(),
        by: DesignAppConsentBy::Person,
        request: ConsentCard::Launch(LaunchConsentCard {
            chat_id: "site-chat".to_owned(),
            workspace_id: "site".to_owned(),
            app_root: ".".to_owned(),
            package_name: None,
            framework_label: "Vite".to_owned(),
            reason: "first".to_owned(),
            run_command: "npm run dev".to_owned(),
            install_command: None,
            scripts: Vec::new(),
            launch_files: Vec::new(),
            saves_choice: false,
        }),
        owner: Some(owner),
        signal: None,
    });

    let request_id = sent.lock().unwrap()[0].1["requestId"].as_str().unwrap().to_owned();
    assert_eq!(
        h.invoke("designApp:consentAnswer", &other.from_main, vec![json!(request_id), json!("allow")],).await.unwrap(),
        json!(false)
    );
    assert_eq!(
        h.invoke("designApp:consentAnswer", &asking.from_main, vec![json!(request_id), json!("maybe")],).await.unwrap(),
        json!(false)
    );
    assert_eq!(
        h.invoke("designApp:consentAnswer", &asking.from_main, vec![json!(request_id), json!("allow")],).await.unwrap(),
        json!(true)
    );
    assert_eq!(pending.await, DesignAppConsentResult::Allow);
}

/// ts: malformed arguments are refused
#[tokio::test]
async fn malformed_arguments_are_refused() {
    let h = harness(true, None);
    let win = window_contents(1);
    let bad: Vec<(&str, Vec<Value>)> = vec![
        ("designApp:status:get", vec![]),
        ("designApp:status:get", vec![json!("")]),
        ("designApp:start", vec![json!("site-chat"), json!(5)]),
        ("designApp:start", vec![json!("site-chat"), json!("../x")]),
        ("designApp:start", vec![json!("site-chat"), json!("/etc")]),
        ("designApp:stop", vec![json!("site-chat")]),
        ("designApp:stop", vec![json!("site-chat"), json!("apps/../x")]),
        ("designApp:restart", vec![json!("site-chat"), json!("."), json!({ "install": "yes" })]),
        ("designApp:restart", vec![json!("site-chat"), json!("."), json!("install")]),
        ("designApp:choose", vec![json!("site-chat"), json!("."), json!(3)]),
        ("designApp:choose", vec![json!("site-chat"), json!("."), json!("")]),
        ("designApp:logs", vec![json!("site-chat"), json!("."), json!({ "after": -1 })]),
        ("designApp:logs", vec![json!("site-chat"), json!("."), json!({ "after": 1.5 })]),
        ("designApp:logs", vec![json!("site-chat"), json!("."), json!(true)]),
        ("designApp:logs", vec![json!("site-chat"), json!("."), json!({ "run": 7 })]),
        ("designApp:logs", vec![json!("site-chat"), json!("."), json!({ "run": "" })]),
    ];
    for (channel, args) in bad {
        assert!(h.invoke(channel, &win.from_main, args.clone()).await.is_err(), "{channel} {args:?}");
    }
    assert!(h.calls.lock().unwrap().is_empty());
}

/// ts: Enter on Aiden's design-mode card starts the workspace's app for the answering window, only with the flag on
#[tokio::test]
async fn enter_on_design_mode_card_starts_only_with_flag_on() {
    let win = window_contents(5);
    let owner = owner_from_event(&win.from_main).unwrap();
    let entered: Arc<Mutex<Vec<(String, String, u64)>>> = Arc::new(Mutex::new(Vec::new()));
    let broadcasts: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

    for enabled in [true, false] {
        let ent = Arc::clone(&entered);
        let bc = Arc::clone(&broadcasts);
        let deps = DesignModeCardEnterDeps {
            set_design_mode: Arc::new(|chat_id| {
                Box::pin(async move {
                    Some(DesignAppChat {
                        id: chat_id,
                        workspace_id: Some("site".to_owned()),
                        bot_id: None,
                        has_owner: false,
                        design_mode: Some(true),
                    })
                })
            }),
            broadcast_entered: Arc::new(move |cid| bc.lock().unwrap().push(cid.to_owned())),
            design_app_enabled: Arc::new(move || enabled),
            design_app_entered: Arc::new(move |cid, ws, ow| {
                ent.lock().unwrap().push((cid, ws, ow.id()));
            }),
        };
        run_design_mode_card_enter(&deps, Arc::clone(&owner), "site-chat").await;
    }

    assert_eq!(*entered.lock().unwrap(), vec![("site-chat".to_owned(), "site".to_owned(), 5)]);
    assert_eq!(*broadcasts.lock().unwrap(), vec!["site-chat".to_owned(), "site-chat".to_owned()]);
}

/// ts: running, connect and retry refuse a subframe, a Bot chat, a missing chat and a chat whose workspace has no folder
#[tokio::test]
async fn running_connect_and_retry_refuse_subframe_bot_missing_folderless() {
    let h = harness(true, None);
    let win = window_contents(1);
    let channels: Vec<(&str, Vec<Value>)> = person_channels()
        .into_iter()
        .filter(|(c, _)| matches!(*c, "designApp:running" | "designApp:connect" | "designApp:retry"))
        .collect();
    for (channel, args) in channels {
        let err = h.invoke(channel, &win.from_subframe, args.clone()).await.expect_err(channel);
        assert!(err.contains("Active renderer required"));
        for chat_id in ["bot-chat", "routine-chat", "missing-chat", "folderless-chat"] {
            let mut call_args = vec![json!(chat_id)];
            call_args.extend(args.iter().skip(1).cloned());
            assert!(h.invoke(channel, &win.from_main, call_args).await.is_err());
        }
    }
    assert!(h.calls.lock().unwrap().is_empty());
}

/// ts: connect takes only a whole port from 1 to 65535 and a positive whole pid
#[tokio::test]
async fn connect_takes_only_whole_port_1_to_65535_and_positive_whole_pid() {
    let h = harness(true, None);
    let win = window_contents(1);
    let bad: Vec<Value> = vec![
        Value::Null,
        json!("5173"),
        json!([5173, 300]),
        json!({ "port": "5173", "pid": 300 }),
        json!({ "port": 5173.5, "pid": 300 }),
        json!({ "port": 0, "pid": 300 }),
        json!({ "port": 70_000, "pid": 300 }),
        json!({ "port": -1, "pid": 300 }),
        json!({ "port": 5173 }),
        json!({ "port": 5173, "pid": 0 }),
        json!({ "port": 5173, "pid": -4 }),
        json!({ "port": 5173, "pid": 1.5 }),
        json!({ "port": 5173, "pid": "300" }),
        json!({ "port": 5173, "pid": 9_007_199_254_740_993_u64 }),
    ];
    for pick in bad {
        assert!(
            h.invoke("designApp:connect", &win.from_main, vec![json!("site-chat"), pick.clone()]).await.is_err(),
            "{pick}"
        );
    }
    assert!(h.calls.lock().unwrap().is_empty());
    h.invoke("designApp:connect", &win.from_main, vec![json!("site-chat"), json!({ "port": 65_535, "pid": 1 })])
        .await
        .unwrap();
    assert_eq!(h.calls.lock().unwrap().len(), 1);
}

/// ts: retry checks the app root like restart
#[tokio::test]
async fn retry_checks_app_root_like_restart() {
    let h = harness(true, None);
    let win = window_contents(1);
    for bad in [Value::Null, json!(5), json!(""), json!("../x"), json!("/etc"), json!("apps/../x"), json!("apps\\web")]
    {
        assert!(h.invoke("designApp:retry", &win.from_main, vec![json!("site-chat"), bad]).await.is_err());
    }
    assert!(h.calls.lock().unwrap().is_empty());
}

/// ts: connect and retry pass by person, the sender's document owner and the workspace permission; running returns the scan
#[tokio::test]
async fn connect_and_retry_pass_person_owner_and_permission_and_running_returns_scan() {
    let h = harness(true, None);
    let win = window_contents(4);
    let connected = h
        .invoke("designApp:connect", &win.from_main, vec![json!("site-chat"), json!({ "port": 5173, "pid": 300 })])
        .await
        .unwrap();
    assert_eq!(connected["source"], json!("attached"));
    h.invoke("designApp:retry", &win.from_main, vec![json!("site-chat"), json!("apps/web")]).await.unwrap();
    let scan = h.invoke("designApp:running", &win.from_main, vec![json!("site-chat")]).await.unwrap();
    assert_eq!(scan, serde_json::to_value(make_scan()).unwrap());

    let calls = h.calls.lock().unwrap();
    assert_eq!(calls[0].method, "connect");
    assert_eq!(calls[0].payload["workspaceId"], json!("site"));
    assert_eq!(calls[0].payload["chatId"], json!("site-chat"));
    assert_eq!(calls[0].payload["by"], json!("person"));
    assert_eq!(calls[0].payload["permission"], json!("ask"));
    assert_eq!(calls[0].payload["port"], json!(5173));
    assert_eq!(calls[0].payload["pid"], json!(300));
    assert_eq!(calls[0].payload["ownerId"], json!(4));
    assert_eq!(calls[0].payload["ownerDoc"], json!(win.from_main.document_id));

    assert_eq!(calls[1].method, "retry");
    assert_eq!(calls[1].payload["appRoot"], json!("apps/web"));
    assert_eq!(calls[1].payload["by"], json!("person"));
    assert_eq!(calls[1].payload["permission"], json!("ask"));
    assert_eq!(calls[1].payload["ownerId"], json!(4));

    assert_eq!(calls[2].method, "running");
    assert_eq!(calls[2].payload["workspaceId"], json!("site"));
    assert_eq!(calls[2].payload["permission"], json!("ask"));
    assert_eq!(calls[2].payload["ownerDoc"], json!(win.from_main.document_id));
}

/// ts: Enter on Aiden's design-mode card starts no app for a chat the designApp:* channels refuse
#[tokio::test]
async fn enter_on_design_mode_card_starts_no_app_for_refused_chats() {
    let win = window_contents(6);
    let owner = owner_from_event(&win.from_main).unwrap();
    let h = harness(true, None);
    let entered: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let ent = Arc::clone(&entered);
    let deps = DesignModeCardEnterDeps {
        set_design_mode: Arc::new(|cid| Box::pin(async move { lookup_chat(&cid) })),
        broadcast_entered: Arc::new(|_| {}),
        design_app_enabled: Arc::new(|| true),
        design_app_entered: Arc::new(move |cid, _, _| ent.lock().unwrap().push(cid)),
    };
    for chat_id in ["site-chat", "bot-chat", "routine-chat"] {
        let refused = h.invoke("designApp:start", &win.from_main, vec![json!(chat_id)]).await.is_err();
        run_design_mode_card_enter(&deps, Arc::clone(&owner), chat_id).await;
        assert_eq!(entered.lock().unwrap().iter().any(|c| c == chat_id), !refused);
    }
    assert_eq!(*entered.lock().unwrap(), vec!["site-chat".to_owned()]);
}

/// ts: 3d: designApp:scaffold passes by person, the sender's owner, the permission and the page on screen
#[tokio::test]
async fn scaffold_passes_person_owner_permission_and_page_on_screen() {
    let h = harness(true, None);
    let win = window_contents(1);
    let answer = h
        .invoke("designApp:scaffold", &win.from_main, vec![json!("site-chat"), json!({ "pageId": "page-1" })])
        .await
        .unwrap();
    assert_eq!(answer["status"], json!("existing"));
    let calls = h.calls.lock().unwrap();
    let call = calls.iter().find(|c| c.method == "scaffold").unwrap();
    assert_eq!(call.payload["workspaceId"], json!("site"));
    assert_eq!(call.payload["chatId"], json!("site-chat"));
    assert_eq!(call.payload["by"], json!("person"));
    assert_eq!(call.payload["permission"], json!("ask"));
    assert_eq!(call.payload["pageId"], json!("page-1"));
    assert_eq!(call.payload["ownerId"], json!(1));
    assert_eq!(call.payload["ownerDoc"], json!(win.from_main.document_id));
}

/// ts: 3d: a page id that isn't on screen, or a chat not in design mode, is refused before the service
#[tokio::test]
async fn scaffold_refuses_offscreen_page_or_non_design_mode_chat() {
    let h = harness(true, None);
    let win = window_contents(1);
    let err = h
        .invoke("designApp:scaffold", &win.from_main, vec![json!("site-chat"), json!({ "pageId": "page-9" })])
        .await
        .unwrap_err();
    assert!(err.contains("page"));
    let err = h
        .invoke("designApp:scaffold", &win.from_main, vec![json!("chat-chat"), json!({ "pageId": "page-1" })])
        .await
        .unwrap_err();
    assert!(err.contains("design mode"));
    let long_id = "x".repeat(201);
    for bad in [
        Value::Null,
        json!({}),
        json!({ "pageId": 3 }),
        json!({ "pageId": "" }),
        json!({ "pageId": long_id }),
        json!("page-1"),
    ] {
        assert!(h.invoke("designApp:scaffold", &win.from_main, vec![json!("site-chat"), bad]).await.is_err());
    }
    assert!(h.calls.lock().unwrap().is_empty());
}

/// ts: 3d: the service's own answers resolve, a refused offer and a declined card included
#[tokio::test]
async fn scaffold_service_answers_resolve_including_refused_and_declined() {
    let answers = vec![
        DesignAppScaffoldResult::Problem {
            problem: DesignAppProblem::ScaffoldRefused { why: MockRefusal::WorkspaceRunner, folder: None },
        },
        DesignAppScaffoldResult::Problem { problem: DesignAppProblem::ConsentDeclined },
        DesignAppScaffoldResult::Problem { problem: DesignAppProblem::NodeMissing },
    ];
    for expected in answers {
        let exp = expected.clone();
        let h = harness(true, Some(Arc::new(move |_| exp.clone())));
        let win = window_contents(1);
        let got = h
            .invoke("designApp:scaffold", &win.from_main, vec![json!("site-chat"), json!({ "pageId": "page-1" })])
            .await
            .unwrap();
        assert_eq!(got, serde_json::to_value(&expected).unwrap());
    }
}

/// ts: saveWatchOff:get answers the chat's workspace apps whose save watch is off this run (S314)
#[tokio::test]
async fn save_watch_off_get_answers_workspace_apps() {
    let h = harness(true, None);
    let win = window_contents(1);
    let got = h.invoke("designApp:saveWatchOff:get", &win.from_main, vec![json!("site-chat")]).await.unwrap();
    assert_eq!(got, json!([{ "appRoot": "apps/web", "since": 4 }]));
    let calls = h.calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].method, "saveWatchOff");
    assert_eq!(calls[0].payload, json!("site"));
}

/// ts: 6a (S413): board and component channels require live enabled and forward person args cleanly
#[tokio::test]
async fn board_and_component_channels_require_live_enabled_and_forward_args() {
    let calls: Arc<Mutex<Vec<RecordedCall>>> = Arc::new(Mutex::new(Vec::new()));
    let enabled = Arc::new(AtomicBool::new(false));
    let enabled_ref = Arc::clone(&enabled);
    let calls_dc = Arc::clone(&calls);

    let handlers = register_design_app_handlers(DesignAppHandlerDeps {
        enabled: Arc::new(move || enabled_ref.load(Ordering::Relaxed)),
        owner: Arc::new(owner_from_event),
        get_chat: Arc::new(|id| Box::pin(async move { lookup_chat(&id) })),
        workspace: Arc::new(|ws_id| {
            Box::pin(async move {
                if ws_id == "site" {
                    Some(HandlerWorkspace {
                        id: "site".to_owned(),
                        folder_path: Some("/Users/person/site".to_owned()),
                        permission: WorkspacePermission::Ask,
                    })
                } else {
                    None
                }
            })
        }),
        servers: Arc::new(FakeServers { calls: Arc::clone(&calls), scaffold_override: None }),
        boards: Some(Arc::new(FakeBoards { calls: Arc::clone(&calls) })),
        discover_components: Some(Arc::new(move |workspace_root, app_root| {
            calls_dc.lock().unwrap().push(RecordedCall {
                method: "discoverComponents".to_owned(),
                payload: json!({ "workspaceRoot": workspace_root, "appRoot": app_root }),
            });
            Box::pin(async move {
                DesignComponentDiscovery::Ok {
                    app_root: app_root.unwrap_or_else(|| ".".to_owned()),
                    framework: None,
                    setup_file: None,
                    setup_error: None,
                    files: Vec::new(),
                    truncated: false,
                }
            })
        })),
        page_on_screen: Arc::new(|_, _| Box::pin(async { true })),
        consent: Arc::new(DesignAppConsent::new(DESIGN_APP_CONSENT_TIMEOUT_MS)),
        save_watch_off: Arc::new(|_| Vec::new()),
    });

    let win = window_contents(2);
    for (ch, args) in [
        ("designApp:boardStatus:get", vec![json!("site-chat")]),
        ("designApp:boardStart", vec![json!("site-chat"), json!(".")]),
        ("designApp:boardStop", vec![json!("site-chat"), json!(".")]),
        ("designApp:boardRestart", vec![json!("site-chat"), json!(".")]),
        ("designApp:boardRetry", vec![json!("site-chat"), json!(".")]),
        ("designApp:boardLogs", vec![json!("site-chat"), json!(".")]),
        ("designApp:components", vec![json!("site-chat")]),
    ] {
        let err = handlers[ch](win.from_main.clone(), args).await.unwrap_err();
        assert!(err.contains("not available"), "{ch}: {err}");
    }
    assert!(calls.lock().unwrap().is_empty());

    enabled.store(true, Ordering::Relaxed);
    handlers["designApp:boardStatus:get"](win.from_main.clone(), vec![json!("site-chat")]).await.unwrap();
    handlers["designApp:boardStart"](win.from_main.clone(), vec![json!("site-chat"), json!(".")]).await.unwrap();
    handlers["designApp:boardStop"](win.from_main.clone(), vec![json!("site-chat"), json!(".")]).await.unwrap();
    handlers["designApp:boardRestart"](win.from_main.clone(), vec![json!("site-chat"), json!(".")]).await.unwrap();
    handlers["designApp:boardRetry"](win.from_main.clone(), vec![json!("site-chat"), json!(".")]).await.unwrap();
    handlers["designApp:boardLogs"](win.from_main.clone(), vec![json!("site-chat"), json!("."), json!({ "after": 0 })])
        .await
        .unwrap();
    handlers["designApp:components"](win.from_main.clone(), vec![json!("site-chat"), json!("apps/web")]).await.unwrap();

    let methods: Vec<String> = calls.lock().unwrap().iter().map(|c| c.method.clone()).collect();
    assert_eq!(
        methods,
        vec![
            "boardSnapshot",
            "boardStart",
            "boardStop",
            "boardRestart",
            "boardRetry",
            "boardLogs",
            "discoverComponents",
        ]
    );
}

#[tokio::test]
async fn handler_distinguishes_json_null_from_absent_and_accepts_integral_floats() {
    let h = harness(true, None);
    let win = window_contents(2);

    // Explicit `null` for optional string argument is rejected (differs from omitted/undefined).
    assert!(h.invoke("designApp:start", &win.from_main, vec![json!("site-chat"), Value::Null]).await.is_err());

    // Integral float (1.0, 5173.0) is accepted like JS Number.isInteger, while fractional (5173.5) is rejected.
    h.invoke("designApp:connect", &win.from_main, vec![json!("site-chat"), json!({ "port": 5173.0, "pid": 42.0 })])
        .await
        .unwrap();
    assert!(
        h.invoke("designApp:connect", &win.from_main, vec![json!("site-chat"), json!({ "port": 5173.5, "pid": 42 })])
            .await
            .is_err()
    );
    h.invoke("designApp:logs", &win.from_main, vec![json!("site-chat"), json!("."), json!({ "after": 0.0 })])
        .await
        .unwrap();
    assert!(
        h.invoke("designApp:logs", &win.from_main, vec![json!("site-chat"), json!("."), json!({ "after": 1.5 })])
            .await
            .is_err()
    );
}
