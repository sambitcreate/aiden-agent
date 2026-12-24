//! port-of: main/handlers/mcp-controls.test.ts

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_json::{Value, json};
use aiden_mcp::approvals::McpStdioApprovalStore;
use aiden_mcp::catalog::ConnectorCatalogEntry;
use aiden_mcp::controls::{
    Admission, IsCurrent, McpAuthorizeOutcome, McpControlDependencies, McpControlStatus, McpControls,
    McpDraftCredentials, McpLaunchEnvEntry, McpPendingLaunchApproval, McpSignInState,
};
use aiden_mcp::dependents::{McpDependent, McpServerDependents};
use aiden_mcp::failure_diagnostics::McpDiagnosticsReporter;
use aiden_mcp::mac_apps::{BundleInfoKey, McpMacAppProbe, McpMacAppStatus};
use aiden_mcp::presets::{McpPresetHost, mcp_presets, server_from_preset};
use aiden_mcp::rpc::{AbortSignal, McpError};
use aiden_mcp::secrets::mcp_stdio_launch_fingerprint;
use aiden_mcp::server::{McpServer, McpTransport};
use aiden_mcp::status_events::{McpLiveState, McpLiveStatus, McpLiveStatusRegistry, McpToolSummary};
use async_trait::async_trait;
use futures_util::future::BoxFuture;
use tokio::sync::Notify;

fn host() -> McpPresetHost {
    McpPresetHost { platform: "darwin".to_owned(), homedir: "/Users/me".to_owned() }
}

fn linear() -> McpServer {
    McpServer {
        id: "custom-linear".to_owned(),
        name: "Linear".to_owned(),
        transport: McpTransport::Http,
        url: Some("https://mcp.test/sse".to_owned()),
        oauth: true,
        enabled: true,
        ..McpServer::default()
    }
}

fn linear_value() -> Value {
    json!({
        "id": "custom-linear",
        "name": "Linear",
        "transport": "http",
        "url": "https://mcp.test/sse",
        "oauth": true,
        "enabled": true,
    })
}

fn files() -> McpServer {
    McpServer {
        id: "files".to_owned(),
        name: "Files".to_owned(),
        transport: McpTransport::Stdio,
        command: Some("npx".to_owned()),
        enabled: true,
        ..McpServer::default()
    }
}

fn connected() -> McpControlStatus {
    McpControlStatus {
        connected: true,
        tool_count: 3,
        tools: vec!["a".to_owned(), "b".to_owned(), "c".to_owned()],
        server_capabilities: Some(json!({})),
        ..McpControlStatus::default()
    }
}

#[derive(Default)]
struct Gate {
    released: std::sync::atomic::AtomicBool,
    notify: Notify,
}

impl Gate {
    fn open(&self) {
        self.released.store(true, std::sync::atomic::Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    async fn wait(&self) {
        while !self.released.load(std::sync::atomic::Ordering::SeqCst) {
            self.notify.notified().await;
        }
    }
}

#[derive(Default)]
struct State {
    saved: Vec<McpServer>,
    log: Vec<String>,
    drafts: Vec<(McpServer, McpDraftCredentials)>,
    admitted: Vec<String>,
    saved_changed: bool,
    sign_in: McpSignInState,
    waiting: BTreeSet<String>,
    authorizations: Vec<(McpServer, AbortSignal)>,
    authorize_result: McpAuthorizeOutcome,
    connected: McpControlStatus,
}

enum Approvals {
    None,
    Real(Arc<McpStdioApprovalStore>),
}

impl Approvals {
    async fn is_approved(&self, server: &McpServer) -> bool {
        match self {
            Self::None => false,
            Self::Real(store) => store.is_approved(server).await,
        }
    }

    async fn approve_shown(&self, server: &McpServer, fingerprint: &str) -> Result<bool, String> {
        match self {
            Self::None => Ok(false),
            Self::Real(store) => store.approve_shown(server, fingerprint).await,
        }
    }
}

/// A Mac with iMCP installed in /Applications and not running.
struct MacProbe {
    opened: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl McpMacAppProbe for MacProbe {
    fn platform(&self) -> String {
        "darwin".to_owned()
    }

    fn homedir(&self) -> String {
        "/Users/me".to_owned()
    }

    async fn is_trusted_server(&self, file: &str) -> bool {
        tokio::task::yield_now().await;
        file == "/Applications/iMCP.app/Contents/MacOS/imcp-server"
    }

    async fn bundle_info(&self, bundle: &str, key: BundleInfoKey) -> Option<String> {
        (bundle == "/Applications/iMCP.app" && key == BundleInfoKey::BundleIdentifier)
            .then(|| "co.dododo.iMCP".to_owned())
    }

    async fn is_running(&self, _process_name: &str) -> bool {
        false
    }

    async fn open(&self, bundle: &str) -> Result<(), String> {
        self.opened.lock().unwrap_or_else(PoisonError::into_inner).push(bundle.to_owned());
        Ok(())
    }
}

struct Fixture {
    state: Mutex<State>,
    gate: Mutex<Option<Arc<Gate>>>,
    owner: aiden_mcp::controls::McpControlOwner,
    approvals: Approvals,
    registry: McpLiveStatusRegistry,
    reporter: Option<Arc<McpDiagnosticsReporter>>,
    live: Mutex<Vec<McpLiveStatus>>,
    opened: Arc<Mutex<Vec<String>>>,
}

impl Fixture {
    fn new(saved: Vec<McpServer>, registry: McpLiveStatusRegistry, approvals: Approvals) -> Self {
        Self {
            state: Mutex::new(State {
                saved,
                connected: connected(),
                authorize_result: McpAuthorizeOutcome { authorized: true, connection_error: None },
                ..State::default()
            }),
            gate: Mutex::new(None),
            owner: aiden_mcp::controls::McpControlOwner::new(),
            approvals,
            registry,
            reporter: None,
            live: Mutex::new(vec![McpLiveStatus {
                server_id: "custom-linear".to_owned(),
                state: Some(McpLiveState::Connected),
                tool_count: Some(3),
                ..McpLiveStatus::default()
            }]),
            opened: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn hold_authorize(self: &Arc<Self>) -> Arc<Gate> {
        let gate = Arc::new(Gate::default());
        *self.gate.lock().unwrap_or_else(PoisonError::into_inner) = Some(gate.clone());
        gate
    }

    fn mutate(&self, change: impl FnOnce(&mut State)) {
        change(&mut self.state.lock().unwrap_or_else(PoisonError::into_inner));
    }

    fn read<T>(&self, read: impl FnOnce(&State) -> T) -> T {
        read(&self.state.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn pending(&self) -> Vec<McpPendingLaunchApproval> {
        let saved = self.read(|state| state.saved.clone());
        let mut pending = Vec::new();
        for server in saved {
            if server.transport != McpTransport::Stdio {
                continue;
            }
            pending.push(McpPendingLaunchApproval {
                server_id: server.id.clone(),
                fingerprint: mcp_stdio_launch_fingerprint(&server),
                command: server.command.clone().unwrap_or_default(),
                args: server.args.clone(),
                env: server
                    .env
                    .iter()
                    .map(|(name, value)| McpLaunchEnvEntry { name: name.clone(), value: value.clone() })
                    .collect(),
            });
        }
        pending
    }
}

impl McpControlDependencies for Fixture {
    fn owner(&self, event: &str) -> Result<aiden_mcp::controls::McpControlOwner, String> {
        if event != "settings" {
            return Err("Untrusted document".to_owned());
        }
        Ok(self.owner.clone())
    }

    fn configured<'a>(&'a self, server_id: &'a str) -> BoxFuture<'a, Option<McpServer>> {
        Box::pin(async move { self.read(|state| state.saved.iter().find(|server| server.id == server_id).cloned()) })
    }

    fn authorize<'a>(
        &'a self,
        server: &'a McpServer,
        _is_current: IsCurrent,
        signal: &'a AbortSignal,
    ) -> BoxFuture<'a, Result<McpAuthorizeOutcome, McpError>> {
        let gate = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.authorizations.push((server.clone(), signal.clone()));
            self.gate.lock().unwrap_or_else(PoisonError::into_inner).clone()
        };
        Box::pin(async move {
            if let Some(gate) = gate {
                gate.wait().await;
            }
            signal.check()?;
            Ok(self.read(|state| state.authorize_result.clone()))
        })
    }

    fn report_authorize_failure(&self, server: &McpServer, error: &McpError) {
        if let Some(reporter) = &self.reporter {
            let server = aiden_mcp::failure_diagnostics::McpDiagnosticServer::from(server);
            reporter.sign_in_failed(&server, error);
        }
    }

    fn report_authorize_success(&self, server: &McpServer) {
        if let Some(reporter) = &self.reporter {
            reporter.recovered(&aiden_mcp::failure_diagnostics::McpDiagnosticServer::from(server));
        }
    }

    fn cancel_authorization(&self, server_id: &str) -> bool {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let had = state.waiting.remove(server_id);
        state.log.push(format!("cancel:{server_id}:{had}"));
        had
    }

    fn sign_out<'a>(&'a self, server: &'a McpServer, _is_current: IsCurrent) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            self.mutate(|state| state.log.push(format!("signOut:{}", server.id)));
            Ok(())
        })
    }

    fn test_draft<'a>(
        &'a self,
        server: &'a McpServer,
        credentials: &'a McpDraftCredentials,
        _is_current: IsCurrent,
    ) -> BoxFuture<'a, McpControlStatus> {
        Box::pin(async move {
            self.mutate(|state| state.drafts.push((server.clone(), credentials.clone())));
            self.read(|state| state.connected.clone())
        })
    }

    fn admit_saved<'a>(
        &'a self,
        saved: &'a McpServer,
        operation: Admission<'a>,
        _is_current: IsCurrent,
    ) -> BoxFuture<'a, Result<McpControlStatus, String>> {
        Box::pin(async move {
            self.mutate(|state| state.admitted.push(saved.id.clone()));
            if self.read(|state| state.saved_changed) {
                return Err("This MCP server configuration changed. Try again.".to_owned());
            }
            operation().await
        })
    }

    fn sign_in_state<'a>(&'a self, _server: &'a McpServer) -> BoxFuture<'a, McpSignInState> {
        Box::pin(async move { self.read(|state| state.sign_in) })
    }

    fn dependents<'a>(&'a self, server_id: &'a str) -> BoxFuture<'a, McpServerDependents> {
        Box::pin(async move {
            McpServerDependents {
                schedules: vec![McpDependent { id: "t1".to_owned(), name: format!("uses {server_id}") }],
                bots: Vec::new(),
            }
        })
    }

    fn live_status(&self) -> Vec<McpLiveStatus> {
        self.live.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn tool_list(&self, server_id: &str) -> Option<Vec<McpToolSummary>> {
        self.registry.tools(server_id)
    }

    fn pending_launch_approvals<'a>(&'a self) -> BoxFuture<'a, Vec<McpPendingLaunchApproval>> {
        Box::pin(async move {
            let mut pending = Vec::new();
            for approval in self.pending() {
                let server =
                    self.read(|state| state.saved.iter().find(|server| server.id == approval.server_id).cloned());
                let Some(server) = server else { continue };
                if self.approvals.is_approved(&server).await {
                    continue;
                }
                pending.push(approval);
            }
            pending
        })
    }

    fn approve_launch<'a>(
        &'a self,
        server: &'a McpServer,
        fingerprint: &'a str,
        _is_current: IsCurrent,
    ) -> BoxFuture<'a, Result<bool, String>> {
        Box::pin(async move { self.approvals.approve_shown(server, fingerprint).await })
    }

    fn launch_approved<'a>(&'a self, server: &'a McpServer) -> BoxFuture<'a, bool> {
        Box::pin(async move { self.approvals.is_approved(server).await })
    }

    fn mac_app_status<'a>(&'a self, preset: &'a ConnectorCatalogEntry) -> BoxFuture<'a, McpMacAppStatus> {
        Box::pin(async move {
            let probe = MacProbe { opened: self.opened.clone() };
            aiden_mcp::mac_apps::mcp_mac_app_status(preset, &probe).await
        })
    }

    fn open_mac_app<'a>(
        &'a self,
        preset: &'a ConnectorCatalogEntry,
        is_current: IsCurrent,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let probe = MacProbe { opened: self.opened.clone() };
            aiden_mcp::mac_apps::open_mcp_mac_app(preset, &probe, || is_current()).await
        })
    }
}

fn setup(saved: Vec<McpServer>) -> (Arc<Fixture>, McpControls) {
    setup_with(saved, McpLiveStatusRegistry::new(), Approvals::None)
}

fn setup_with(
    saved: Vec<McpServer>,
    registry: McpLiveStatusRegistry,
    approvals: Approvals,
) -> (Arc<Fixture>, McpControls) {
    let fixture = Arc::new(Fixture::new(saved, registry, approvals));
    let controls = McpControls::new(fixture.clone(), host());
    (fixture, controls)
}

fn message<T>(result: Result<T, aiden_mcp::controls::McpControlError>) -> String {
    match result {
        Ok(_) => panic!("expected a rejection"),
        Err(error) => error.to_string(),
    }
}

/// ts: cancel sign-in reports whether a sign-in was waiting and requires the live document
#[tokio::test]
async fn cancel_sign_in_reports_whether_a_sign_in_was_waiting_and_requires_the_live_document() {
    let (fixture, controls) = setup(vec![linear()]);
    fixture.mutate(|state| {
        state.waiting.insert("custom-linear".to_owned());
    });
    assert!(controls.cancel_authorize("settings", Some(&Value::from("custom-linear"))).expect("cancel"));
    assert!(!controls.cancel_authorize("settings", Some(&Value::from("custom-linear"))).expect("cancel"));
    assert!(message(controls.cancel_authorize("foreign", Some(&Value::from("custom-linear")))).contains("Untrusted"));
    fixture.owner.destroy();
    assert!(
        message(controls.cancel_authorize("settings", Some(&Value::from("custom-linear"))))
            .contains("active application document")
    );
}

/// ts: authorize runs browser sign-in only for OAuth servers from the live document and reports a kept sign-in's connection error
#[tokio::test]
async fn authorize_runs_browser_sign_in_only_for_oauth_servers_from_the_live_document_and_reports_a_kept_sign_ins_connection_error()
 {
    let api_key_preset =
        mcp_presets().into_iter().find(|preset| preset.auth.kind() == "apiKey").expect("api key preset");
    let api_key_server = server_from_preset(&api_key_preset, None, &host()).expect("preset server");
    let (fixture, controls) = setup(vec![linear()]);
    let mut renamed = linear_value();
    renamed.as_object_mut().unwrap().insert("name", Value::from("  Linear  "));
    assert_eq!(
        controls.authorize("settings", &renamed).await.expect("authorize"),
        McpAuthorizeOutcome { authorized: true, connection_error: None }
    );
    assert_eq!(fixture.read(|state| state.authorizations[0].0.id.clone()), "custom-linear");
    fixture.mutate(|state| {
        state.authorize_result = McpAuthorizeOutcome {
            authorized: true,
            connection_error: Some("MCP HTTP request failed with status 503".to_owned()),
        };
    });
    assert_eq!(
        controls.authorize("settings", &linear_value()).await.expect("authorize"),
        McpAuthorizeOutcome {
            authorized: true,
            connection_error: Some("MCP HTTP request failed with status 503".to_owned()),
        }
    );
    let api_key_value = server_value(&api_key_server);
    assert!(message(controls.authorize("settings", &api_key_value).await).contains("does not use browser sign-in"));
    let local_preset = mcp_presets().into_iter().find(|preset| preset.id == "figma-desktop").expect("figma");
    let local_value = server_value(&server_from_preset(&local_preset, None, &host()).expect("figma server"));
    assert!(message(controls.authorize("settings", &local_value).await).contains("does not use browser sign-in"));
    // A connector marked unavailable is refused before any sign-in starts.
    let hosted_figma = json!({
        "id": "preset-figma",
        "name": "Figma",
        "transport": "http",
        "url": "https://mcp.figma.com/mcp",
        "oauth": true,
        "presetId": "figma",
        "enabled": true,
    });
    assert!(message(controls.authorize("settings", &hosted_figma).await).contains("isn’t approved yet"));
    assert!(message(controls.test_draft("settings", &hosted_figma, None).await).contains("isn’t approved yet"));
    let files = json!({ "id": "files", "name": "Files", "transport": "stdio", "command": "npx", "enabled": true });
    assert!(message(controls.authorize("settings", &files).await).contains("does not use browser sign-in"));
    let mut no_oauth = linear_value();
    no_oauth.as_object_mut().unwrap().insert("oauth", Value::Bool(false));
    assert!(message(controls.authorize("settings", &no_oauth).await).contains("does not use browser sign-in"));
    let mut padded_client = linear_value();
    padded_client.as_object_mut().unwrap().insert("oauthClientId", Value::from(" padded "));
    assert!(message(controls.authorize("settings", &padded_client).await).contains("OAuth client ID"));
    assert!(message(controls.authorize("foreign", &linear_value()).await).contains("Untrusted"));
    assert_eq!(fixture.read(|state| state.authorizations.len()), 2);
    assert_eq!(fixture.owner.watcher_count(), 0, "each sign-in stops watching its document");
}

fn server_value(server: &McpServer) -> Value {
    let mut value = server.to_value();
    // `parseMcpServer` reads the wire shape; the record's `to_value` is that shape.
    if let Some(object) = value.as_object_mut() {
        object.remove("exposure");
        object.remove("hiddenTools");
    }
    value
}

/// ts: authorize is aborted when its document goes away
#[tokio::test]
async fn authorize_is_aborted_when_its_document_goes_away() {
    let (fixture, controls) = setup(vec![linear()]);
    let gate = fixture.hold_authorize();
    let controls = Arc::new(controls);
    let pending = {
        let controls = controls.clone();
        let value = linear_value();
        tokio::spawn(async move { controls.authorize("settings", &value).await })
    };
    tokio::task::yield_now().await;
    fixture.owner.destroy();
    gate.open();
    let error = message(pending.await.expect("task"));
    assert!(error.contains("no longer active"), "{error}");
    assert!(fixture.read(|state| state.authorizations[0].1.is_aborted()));
    assert!(message(controls.authorize("settings", &linear_value()).await).contains("active application document"));
}

/// ts: sign out stops a waiting sign-in first, then clears the configured OAuth server
#[tokio::test]
async fn sign_out_stops_a_waiting_sign_in_first_then_clears_the_configured_oauth_server() {
    let (fixture, controls) = setup(vec![linear(), files()]);
    fixture.mutate(|state| {
        state.waiting.insert("custom-linear".to_owned());
    });
    assert!(controls.sign_out("settings", Some(&Value::from("custom-linear"))).await.is_ok());
    assert_eq!(
        fixture.read(|state| state.log.clone()),
        vec!["cancel:custom-linear:true".to_owned(), "signOut:custom-linear".to_owned()]
    );
    assert!(
        message(controls.sign_out("settings", Some(&Value::from("files"))).await)
            .contains("does not use browser sign-in")
    );
    assert!(message(controls.sign_out("settings", Some(&Value::from("gone"))).await).contains("no longer configured"));
    assert_eq!(fixture.read(|state| state.log.iter().filter(|entry| entry.starts_with("signOut")).count()), 1);
}

/// ts: testing a draft validates like save and never lends saved sign-in to a changed endpoint
#[tokio::test]
async fn testing_a_draft_validates_like_save_and_never_lends_saved_sign_in_to_a_changed_endpoint() {
    let (fixture, controls) = setup(vec![linear()]);
    let mut renamed = linear_value();
    renamed.as_object_mut().unwrap().insert("name", Value::from("Renamed"));
    let status = controls.test_draft("settings", &renamed, None).await.expect("renamed draft");
    assert!(status.connected);
    assert_eq!(
        fixture.read(|state| state.drafts.last().map(|(_, credentials)| credentials.clone())),
        Some(McpDraftCredentials { api_key: None, matches_saved: true, saved_destination: true })
    );
    let mut changed = linear_value();
    changed.as_object_mut().unwrap().insert("url", Value::from("https://other.test/mcp"));
    let status = controls.test_draft("settings", &changed, None).await.expect("changed draft");
    assert!(!status.connected);
    assert!(status.error.unwrap_or_default().contains("Authorize this server"));
    assert_eq!(fixture.read(|state| state.drafts.len()), 1);
    // A brand-new stdio server is tested without a saved record.
    controls
        .test_draft(
            "settings",
            &json!({ "id": "new", "name": "New", "transport": "stdio", "command": "npx", "enabled": true }),
            None,
        )
        .await
        .expect("new draft");
    assert_eq!(
        fixture.read(|state| state.drafts.last().map(|(_, credentials)| credentials.clone())),
        Some(McpDraftCredentials { api_key: None, matches_saved: false, saved_destination: false })
    );
    // Same validation as save.
    assert!(
        message(controls.test_draft("settings", &json!({ "id": "", "name": "x" }), None).await).contains("non-empty")
    );
    // Only API-key presets accept a pasted key.
    assert!(
        message(
            controls
                .test_draft(
                    "settings",
                    &json!({ "id": "new", "name": "New", "transport": "stdio", "command": "npx" }),
                    Some(&Value::from("sk-1")),
                )
                .await
        )
        .contains("does not take an API key")
    );
    assert_eq!(fixture.read(|state| state.drafts.len()), 2);
}

/// ts: a draft borrowing saved credentials is tested only under admission for that saved record, with its sign-in state
#[tokio::test]
async fn a_draft_borrowing_saved_credentials_is_tested_only_under_admission_for_that_saved_record_with_its_sign_in_state()
 {
    let (fixture, controls) = setup(vec![linear()]);
    fixture.mutate(|state| {
        state.sign_in = McpSignInState { authorized: false, needs_sign_in: true, has_session: true };
    });
    let mut renamed = linear_value();
    renamed.as_object_mut().unwrap().insert("name", Value::from("Renamed"));
    let status = controls.test_draft("settings", &renamed, None).await.expect("renamed");
    assert_eq!(fixture.read(|state| state.admitted.clone()), vec!["custom-linear".to_owned()]);
    assert_eq!(status.authorized, Some(false));
    assert_eq!(status.needs_sign_in, Some(true));
    assert_eq!(status.has_session, Some(true), "Sign out stays available for a broken sign-in");
    // A brand-new draft borrows nothing: no admission, no sign-in fields.
    let fresh = controls
        .test_draft(
            "settings",
            &json!({ "id": "new", "name": "New", "transport": "stdio", "command": "npx", "enabled": true }),
            None,
        )
        .await
        .expect("fresh");
    assert_eq!(fixture.read(|state| state.admitted.clone()), vec!["custom-linear".to_owned()]);
    assert_eq!(fresh.authorized, None);
    // The saved record changed between comparison and admission: nothing is tested.
    fixture.mutate(|state| state.saved_changed = true);
    let before = fixture.read(|state| state.drafts.len());
    assert!(message(controls.test_draft("settings", &linear_value(), None).await).contains("configuration changed"));
    assert_eq!(fixture.read(|state| state.drafts.len()), before);
}

/// ts: dependents and live status are read through the live document
#[tokio::test]
async fn dependents_and_live_status_are_read_through_the_live_document() {
    let (_, controls) = setup(vec![linear()]);
    assert_eq!(
        controls.dependents("settings", Some(&Value::from("custom-linear"))).await.expect("dependents"),
        McpServerDependents {
            schedules: vec![McpDependent { id: "t1".to_owned(), name: "uses custom-linear".to_owned() }],
            bots: Vec::new(),
        }
    );
    let live = controls.live_status("settings").expect("live");
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].server_id, "custom-linear");
    assert_eq!(live[0].tool_count, Some(3));
    assert!(message(controls.dependents("settings", Some(&Value::from(42))).await).contains("Expected"));
}

/// ts: an API-key preset draft is tested with the pasted key, unsaved
#[tokio::test]
async fn an_api_key_preset_draft_is_tested_with_the_pasted_key_unsaved() {
    let preset = mcp_presets().into_iter().find(|preset| preset.auth.kind() == "apiKey").expect("api key");
    let (fixture, controls) = setup(Vec::new());
    let draft = server_from_preset(&preset, None, &host()).expect("draft");
    controls
        .test_draft("settings", &server_value(&draft), Some(&Value::from("  sk-draft  ")))
        .await
        .expect("draft test");
    let (server, credentials) = fixture.read(|state| state.drafts.last().cloned()).expect("draft");
    assert_eq!(
        credentials,
        McpDraftCredentials { api_key: Some("sk-draft".to_owned()), matches_saved: false, saved_destination: false }
    );
    assert!(server.headers.is_empty());
}

/// ts: the tool list comes from the last discovery, bounded, and is null before any discovery
#[tokio::test]
async fn the_tool_list_comes_from_the_last_discovery_bounded_and_is_null_before_any_discovery() {
    let registry = McpLiveStatusRegistry::new();
    let pushed: Arc<Mutex<Vec<McpLiveStatus>>> = Arc::new(Mutex::new(Vec::new()));
    let recorded = pushed.clone();
    registry.subscribe(move |status| {
        recorded.lock().unwrap_or_else(PoisonError::into_inner).push(status.clone());
    });
    let (_, controls) = setup_with(vec![linear()], registry.clone(), Approvals::None);
    assert_eq!(controls.tool_list("settings", Some(&Value::from("custom-linear"))).expect("tool list"), None);
    let tools = vec![
        McpToolSummary {
            name: "create_issue".to_owned(),
            title: Some("  Create\n issue  ".to_owned()),
            read_only: None,
        },
        McpToolSummary { name: "search".to_owned(), title: None, read_only: None },
        McpToolSummary { name: "x".repeat(300), title: Some("Too long a name".to_owned()), read_only: None },
    ];
    registry.inventory("custom-linear", 3, false, Some(&tools));
    let listed = controls.tool_list("settings", Some(&Value::from("custom-linear"))).expect("tool list");
    assert_eq!(
        listed,
        Some(vec![
            McpToolSummary { name: "create_issue".to_owned(), title: Some("Create issue".to_owned()), read_only: None },
            McpToolSummary { name: "search".to_owned(), title: None, read_only: None },
        ])
    );
    // Pushes stay small: `McpLiveStatus` has no tool-name field, so names never ride on live
    // status (the full list is the separate `toolList` read below).
    assert!(!pushed.lock().unwrap_or_else(PoisonError::into_inner).is_empty());
    registry.forget("custom-linear");
    assert_eq!(controls.tool_list("settings", Some(&Value::from("custom-linear"))).expect("tool list"), None);
    assert!(message(controls.tool_list("foreign", Some(&Value::from("custom-linear")))).contains("Untrusted"));
}

/// ts: stored header values are lent to a draft only while it reaches the saved endpoint
#[tokio::test]
async fn stored_header_values_are_lent_to_a_draft_only_while_it_reaches_the_saved_endpoint() {
    let marker = format!("aiden-secret:v1:{}", "a".repeat(32));
    let mut keyed = linear();
    keyed.id = "keyed".to_owned();
    keyed.name = "Keyed".to_owned();
    keyed.url = Some("https://keyed.test/mcp".to_owned());
    keyed.oauth = false;
    keyed.headers.insert("Authorization".to_owned(), marker.clone());
    let (fixture, controls) = setup(vec![keyed.clone()]);
    let mut draft = server_value(&keyed);
    let mut headers = keyed.headers.clone();
    headers.insert("X-New".to_owned(), "typed".to_owned());
    draft.as_object_mut().unwrap().insert("headers", json!(headers));
    controls.test_draft("settings", &draft, None).await.expect("draft");
    assert_eq!(
        fixture.read(|state| state.drafts.last().map(|(_, credentials)| credentials.clone())),
        Some(McpDraftCredentials { api_key: None, matches_saved: false, saved_destination: true })
    );
    let mut elsewhere = server_value(&keyed);
    elsewhere.as_object_mut().unwrap().insert("url", Value::from("https://elsewhere.test/mcp"));
    controls.test_draft("settings", &elsewhere, None).await.expect("draft");
    assert_eq!(
        fixture.read(|state| state.drafts.last().map(|(_, credentials)| credentials.clone())),
        Some(McpDraftCredentials { api_key: None, matches_saved: false, saved_destination: false })
    );
}

/// ts: local servers added outside Aiden are listed with what they run and approved only as shown
#[tokio::test]
async fn local_servers_added_outside_aiden_are_listed_with_what_they_run_and_approved_only_as_shown() {
    let directory = tempfile::tempdir().expect("temp dir");
    let path = directory.path().join("approvals.json");
    let store = Arc::new(McpStdioApprovalStore::new(move || path.clone()));
    let mut local = files();
    local.args = vec!["-y".to_owned(), "server".to_owned()];
    local.env.insert("TOKEN".to_owned(), format!("aiden-secret:v1:{}", "b".repeat(32)));
    let (fixture, controls) =
        setup_with(vec![linear(), local.clone()], McpLiveStatusRegistry::new(), Approvals::Real(store.clone()));
    let pending_list = controls.launch_approvals("settings").await.expect("pending");
    assert_eq!(pending_list.len(), 1);
    let pending = &pending_list[0];
    assert_eq!(pending.server_id, "files");
    assert_eq!(pending.command, "npx");
    assert_eq!(pending.args, vec!["-y".to_owned(), "server".to_owned()]);

    // Testing the saved command is a launch too: refused until approved, while a command the
    // person typed may run.
    let blocked = controls.test_draft("settings", &server_value(&local), None).await.expect("blocked");
    assert!(!blocked.connected);
    assert!(blocked.error.unwrap_or_default().contains("Approve this server"));
    assert_eq!(fixture.read(|state| state.drafts.len()), 0);
    let mut changed_command = server_value(&local);
    changed_command.as_object_mut().unwrap().insert("command", Value::from("node"));
    controls.test_draft("settings", &changed_command, None).await.expect("changed command");
    assert_eq!(fixture.read(|state| state.drafts.len()), 1);

    // config.json changed after Settings showed the command: nothing is approved.
    let changed = McpServer { args: vec!["-y".to_owned(), "other".to_owned()], ..local.clone() };
    fixture.mutate(|state| state.saved[1] = changed.clone());
    assert!(
        message(
            controls
                .approve_launch(
                    "settings",
                    Some(&Value::from("files")),
                    Some(&Value::from(pending.fingerprint.as_str()))
                )
                .await
        )
        .contains("command changed")
    );
    assert!(!store.is_approved(&changed).await);

    fixture.mutate(|state| state.saved[1] = local.clone());
    assert!(
        controls
            .approve_launch("settings", Some(&Value::from("files")), Some(&Value::from(pending.fingerprint.as_str())))
            .await
            .is_ok()
    );
    assert!(store.is_approved(&local).await);
    assert_eq!(controls.launch_approvals("settings").await.expect("pending"), Vec::new());
    controls.test_draft("settings", &server_value(&local), None).await.expect("approved");
    assert_eq!(fixture.read(|state| state.drafts.len()), 2, "an approved saved command can be tested");
    assert!(
        message(
            controls
                .approve_launch(
                    "settings",
                    Some(&Value::from("custom-linear")),
                    Some(&Value::from(pending.fingerprint.as_str()))
                )
                .await
        )
        .contains("Only local")
    );
    assert!(
        message(controls.approve_launch("settings", Some(&Value::from("files")), Some(&Value::from("nope"))).await)
            .contains("Invalid launch fingerprint")
    );
    assert!(
        message(
            controls
                .approve_launch(
                    "foreign",
                    Some(&Value::from("files")),
                    Some(&Value::from(pending.fingerprint.as_str()))
                )
                .await
        )
        .contains("Untrusted")
    );
}

/// ts: Mac app status and Open serve only a Mac app connector, from the live document
#[tokio::test]
async fn mac_app_status_and_open_serve_only_a_mac_app_connector_from_the_live_document() {
    let (fixture, controls) = setup(Vec::new());
    let status = controls.mac_app_status("settings", Some(&Value::from("imcp"))).await.expect("status");
    assert_eq!(
        status,
        McpMacAppStatus {
            supported: true,
            installed: true,
            command: Some("/Applications/iMCP.app/Contents/MacOS/imcp-server".to_owned()),
            version: None,
            open: false,
        }
    );
    controls.open_mac_app("settings", Some(&Value::from("imcp"))).await.expect("open");
    assert_eq!(
        *fixture.opened.lock().unwrap_or_else(PoisonError::into_inner),
        vec!["/Applications/iMCP.app".to_owned()]
    );
    for preset_id in
        [Value::from("notion"), Value::from("figma-desktop"), Value::from("unknown"), Value::from(""), Value::from(42)]
    {
        let status_error = message(controls.mac_app_status("settings", Some(&preset_id)).await);
        assert!(status_error.contains("Mac app") || status_error.contains("presetId"), "{preset_id:?}: {status_error}");
        let open_error = message(controls.open_mac_app("settings", Some(&preset_id)).await);
        assert!(open_error.contains("Mac app") || open_error.contains("presetId"), "{preset_id:?}: {open_error}");
    }
    assert!(message(controls.open_mac_app("foreign", Some(&Value::from("imcp"))).await).contains("Untrusted"));
    fixture.owner.destroy();
    assert!(
        message(controls.open_mac_app("settings", Some(&Value::from("imcp"))).await)
            .contains("active application document")
    );
    assert_eq!(
        *fixture.opened.lock().unwrap_or_else(PoisonError::into_inner),
        vec!["/Applications/iMCP.app".to_owned()],
        "nothing else was opened"
    );
}

/// ts: losing Settings authority during the installed-app probe prevents the OS open
#[tokio::test]
async fn losing_settings_authority_during_the_installed_app_probe_prevents_the_os_open() {
    let (fixture, controls) = setup(Vec::new());
    let controls = Arc::new(controls);
    let opening = {
        let controls = controls.clone();
        tokio::spawn(async move { controls.open_mac_app("settings", Some(&Value::from("imcp"))).await })
    };
    tokio::task::yield_now().await;
    fixture.owner.destroy();
    let error = message(opening.await.expect("task"));
    assert!(error.contains("active application document"), "{error}");
    assert!(fixture.opened.lock().unwrap_or_else(PoisonError::into_inner).is_empty());
}
