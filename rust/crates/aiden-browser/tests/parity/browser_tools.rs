//! port-of: main/services/browser-tools.test.ts

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_agent_core::{AgentTool, AgentToolResult, ToolFailure};
use aiden_browser::tools::{
    BROWSER_AGENT_GUIDANCE, BROWSER_TOOL_NAMES, BrowserAbortSignal, BrowserAgentTool, BrowserToolCommandResult,
    BrowserToolContext, BrowserToolPort, BrowserToolProfile, can_use_browser_tools, create_browser_agent_tool_set,
    normalize_browser_tool_url,
};
use aiden_browser::types::{
    BrowserAgentAccess, BrowserAgentAccessOverride, BrowserAppearance, BrowserDefaults, BrowserImage, BrowserRecording,
    BrowserSnapshot, BrowserState, BrowserTab, BrowserViewport, BrowserViewportMode, built_in_browser_profiles,
};
use aiden_json::{Object, Value};
use aiden_pi_ai::Content;
use async_trait::async_trait;
use serde_json::json;

type HandlerFuture = Pin<Box<dyn Future<Output = Result<BrowserToolCommandResult, String>> + Send>>;
type Handler = Arc<dyn Fn(serde_json::Value, BrowserAbortSignal) -> HandlerFuture + Send + Sync>;

fn tab(id: &str) -> BrowserTab {
    BrowserTab {
        presentation_chat_id: None,
        selected_in_chat: None,
        id: id.to_owned(),
        workspace_id: "workspace".to_owned(),
        profile_id: "default".to_owned(),
        url: "https://example.test/".to_owned(),
        title: id.to_owned(),
        favicon: None,
        loading: false,
        can_go_back: false,
        can_go_forward: false,
        error: None,
        crashed: false,
        audible: false,
        muted: false,
        viewport: BrowserViewport {
            mode: BrowserViewportMode::Fill,
            width: 1280,
            height: 720,
            device_name: None,
            ratio_locked: None,
        },
        appearance: BrowserAppearance::System,
        zoom: 1.0,
        recording: false,
        grabbing: None,
        agent_controlling: false,
        floating: false,
        picture_in_picture: None,
        visible: Some(true),
        held_for_person: None,
    }
}

fn initial_state(empty: bool) -> BrowserState {
    BrowserState {
        workspace_id: "workspace".to_owned(),
        revision: 1,
        tabs: if empty { Vec::new() } else { vec![tab("first"), tab("second")] },
        active_tab_id: (!empty).then(|| "first".to_owned()),
        selected_tab_id_by_chat: None,
        profiles: built_in_browser_profiles(),
        defaults: BrowserDefaults::default(),
        agent_access_override: BrowserAgentAccessOverride::Inherit,
        agent_access_allowed: true,
        history: Vec::new(),
        servers: Vec::new(),
    }
}

#[derive(Default)]
struct Port {
    state: Mutex<Option<BrowserState>>,
    calls: Mutex<Vec<serde_json::Value>>,
    handler: Mutex<Option<Handler>>,
}

impl Port {
    fn state(&self) -> BrowserState {
        self.state.lock().unwrap().clone().unwrap()
    }
}

#[async_trait]
impl BrowserToolPort for Port {
    async fn get_state(&self) -> Result<BrowserState, String> {
        Ok(self.state())
    }

    async fn command(
        &self,
        command: serde_json::Value,
        signal: &BrowserAbortSignal,
        _call_id: &str,
    ) -> Result<BrowserToolCommandResult, String> {
        let n = {
            let mut calls = self.calls.lock().unwrap();
            calls.push(command.clone());
            calls.len()
        };
        let handler = self.handler.lock().unwrap().clone();
        if let Some(handler) = handler {
            return handler(command, signal.clone()).await;
        }
        let action = command["action"].as_str().unwrap_or_default();
        if action == "create" {
            let mut created = tab(&format!("created-{n}"));
            created.visible = Some(command.get("show") != Some(&json!(false)));
            let mut state = self.state();
            state.tabs.push(created.clone());
            *self.state.lock().unwrap() = Some(state.clone());
            return Ok(BrowserToolCommandResult { tab_id: Some(created.id), ..BrowserToolCommandResult::state(state) });
        }
        let state = self.state();
        if action == "snapshot" {
            let tab_id = command["tabId"].as_str().unwrap_or_default();
            let snapshot = BrowserSnapshot {
                tab: state.tabs.iter().find(|t| t.id == tab_id).cloned().unwrap(),
                text: "Example".to_owned(),
                elements: Vec::new(),
                image: Some(BrowserImage {
                    data: "image-base64".to_owned(),
                    mime_type: "image/png".to_owned(),
                    width: 100,
                    height: 100,
                }),
                image_note: None,
                diagnostics: Vec::new(),
                accessibility_tree: Some(json!({ "nodes": [] })),
                console_entries: None,
                network_entries: Some(vec![json!({ "status": 200 })]),
                action_timeline: Some(Vec::new()),
            };
            return Ok(BrowserToolCommandResult { snapshot: Some(snapshot), ..BrowserToolCommandResult::state(state) });
        }
        if action == "evaluate" {
            return Ok(BrowserToolCommandResult {
                value: Some(json!({ "title": "Example" })),
                ..BrowserToolCommandResult::state(state)
            });
        }
        Ok(BrowserToolCommandResult::state(state))
    }
}

struct Harness {
    abort: BrowserAbortSignal,
    port: Arc<Port>,
    tools: Vec<Arc<BrowserAgentTool>>,
}

#[derive(Default)]
struct HarnessOptions {
    supports_images: Option<bool>,
    empty: bool,
    profile: Option<BrowserToolProfile>,
}

fn harness(options: HarnessOptions) -> Harness {
    let abort = BrowserAbortSignal::new();
    let port = Arc::new(Port::default());
    *port.state.lock().unwrap() = Some(initial_state(options.empty));
    let tools = create_browser_agent_tool_set(BrowserToolContext {
        workspace_id: "workspace".to_owned(),
        chat_id: "chat".to_owned(),
        generation_id: "generation".to_owned(),
        signal: abort.clone(),
        supports_images: options.supports_images.unwrap_or(true),
        port: Arc::clone(&port) as Arc<dyn BrowserToolPort>,
        revalidate: None,
        selection: None,
        profile: options.profile.unwrap_or_default(),
    })
    .unwrap();
    Harness { abort, port, tools }
}

impl Harness {
    fn state(&self) -> BrowserState {
        self.port.state()
    }
    fn set_state(&self, next: BrowserState) {
        *self.port.state.lock().unwrap() = Some(next);
    }
    fn set_handler<F, Fut>(&self, f: F)
    where
        F: Fn(serde_json::Value, BrowserAbortSignal) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<BrowserToolCommandResult, String>> + Send + 'static,
    {
        *self.port.handler.lock().unwrap() = Some(Arc::new(move |c, s| Box::pin(f(c, s))));
    }
    fn clear_handler(&self) {
        *self.port.handler.lock().unwrap() = None;
    }
    fn calls(&self) -> Vec<serde_json::Value> {
        self.port.calls.lock().unwrap().clone()
    }
    fn tool(&self, name: &str) -> Arc<BrowserAgentTool> {
        Arc::clone(self.tools.iter().find(|t| t.name() == name).unwrap_or_else(|| panic!("{name}")))
    }
    async fn call(&self, name: &str, args: serde_json::Value) -> Result<AgentToolResult, ToolFailure> {
        self.call_with(name, args, None).await
    }
    async fn call_with(
        &self,
        name: &str,
        args: serde_json::Value,
        signal: Option<BrowserAbortSignal>,
    ) -> Result<AgentToolResult, ToolFailure> {
        self.tool(name).execute_with_signal("call", object(args), signal).await
    }
}

fn object(args: serde_json::Value) -> Object {
    match aiden_json::parse(&args.to_string()).unwrap() {
        Value::Object(o) => o,
        _ => Object::new(),
    }
}

fn output(result: &AgentToolResult) -> serde_json::Value {
    let text = result
        .content
        .iter()
        .find_map(|part| match part {
            Content::Text(t) => Some(t.text.clone()),
            _ => None,
        })
        .expect("text content");
    serde_json::from_str(&text).unwrap()
}

fn rejects(result: Result<AgentToolResult, ToolFailure>, pattern: &str) {
    match result {
        Ok(_) => panic!("expected a rejection matching {pattern}"),
        Err(ToolFailure(message)) => assert!(message.contains(pattern), "{message:?} does not match {pattern}"),
    }
}

fn image_count(result: &AgentToolResult) -> usize {
    result.content.iter().filter(|c| matches!(c, Content::Image(_))).count()
}

/// `estimateStaticContextTokens({ systemPrompt, tools })`: UTF-16 length of the prompt and each
/// tool's `{ name, label, description, parameters }` JSON, over four, rounded up.
fn estimate_static_context_tokens(system_prompt: &str, tools: &[Arc<BrowserAgentTool>]) -> f64 {
    let mut chars = system_prompt.encode_utf16().count() as f64;
    for tool in tools {
        let decl = aiden_agent_core::tool_declaration(tool.as_ref());
        let obj = aiden_json::json!({
            "name": decl.name,
            "label": tool.label(),
            "description": decl.description,
            "parameters": decl.parameters,
        });
        chars += aiden_json::to_string(&obj).encode_utf16().count() as f64;
    }
    (chars / 4.0).ceil()
}

/// ts: native browser tools require a foreground ordinary workspace rather than a Bot adapter or headless owner
#[test]
fn native_browser_tools_require_a_foreground_ordinary_workspace_rather_than_a_bot_adapter_or_headless_owner() {
    assert!(can_use_browser_tools("full", true, false, false));
    assert!(can_use_browser_tools("ask", true, false, false));
    for (permission, renderer_owner, assistant_mode, bot) in [
        ("full", false, false, false),
        ("full", true, false, true),
        ("full", true, true, false),
        ("none", true, false, false),
        ("read-only", true, false, false),
    ] {
        assert!(!can_use_browser_tools(permission, renderer_owner, assistant_mode, bot));
    }
}

/// ts: workspace browser access overrides global defaults and inherit follows the global policy
#[tokio::test]
async fn workspace_browser_access_overrides_global_defaults_and_inherit_follows_the_global_policy() {
    let h = harness(HarnessOptions::default());
    let mut s = h.state();
    s.defaults.agent_access = BrowserAgentAccess::Off;
    s.agent_access_override = BrowserAgentAccessOverride::Allow;
    h.set_state(s);
    h.call("browser_snapshot", json!({ "includeImage": false })).await.unwrap();
    let mut s = h.state();
    s.agent_access_override = BrowserAgentAccessOverride::Inherit;
    h.set_state(s);
    rejects(h.call("browser_snapshot", json!({ "includeImage": false })).await, "disabled");
    let mut s = h.state();
    s.defaults.agent_access = BrowserAgentAccess::Allow;
    s.agent_access_override = BrowserAgentAccessOverride::Off;
    h.set_state(s);
    rejects(h.call("browser_snapshot", json!({ "includeImage": false })).await, "disabled");
}

// v0.74 renamed it to 15 operations and added `browser_close` (browser-tools.test.ts:157).
/// ts: exposes the complete 14-operation reference browser surface
#[test]
fn exposes_the_complete_15_operation_reference_browser_surface() {
    let h = harness(HarnessOptions::default());
    assert_eq!(h.tools.iter().map(|t| t.name()).collect::<Vec<_>>(), BROWSER_TOOL_NAMES.to_vec());
    assert_eq!(h.tools.len(), 15);
    for tool in &h.tools {
        assert_eq!(tool.parameters().get("additionalProperties"), Some(&Value::Bool(false)));
    }
    let workspace = harness(HarnessOptions { profile: Some(BrowserToolProfile::Workspace), ..Default::default() });
    assert_eq!(workspace.tools.iter().map(|t| t.name()).collect::<Vec<_>>(), BROWSER_TOOL_NAMES.to_vec());
}

/// ts: the loaded browser tools stay small, and the limits left out of them still hold
#[tokio::test]
async fn the_loaded_browser_tools_stay_small_and_the_limits_left_out_of_them_still_hold() {
    let h = harness(HarnessOptions::default());
    // About 2,950 estimated tokens before the descriptions and schemas were trimmed.
    assert!(estimate_static_context_tokens(BROWSER_AGENT_GUIDANCE, &h.tools) < 1_800.0);
    // The model is not shown length and range limits, but a call past one is refused before it reaches the browser.
    rejects(h.call("browser_resize", json!({ "mode": "freeform", "width": 100, "height": 800 })).await, "width");
    rejects(h.call("browser_click", json!({ "locator": "" })).await, "locator");
    let long = format!("https://example.test/{}", "a".repeat(2_100));
    rejects(h.call("browser_navigate", json!({ "url": long })).await, "url");
    rejects(h.call("browser_wait_for", json!({ "text": "Done", "timeoutMs": 120_000 })).await, "timeoutMs");
    rejects(h.call("browser_resize", json!({ "mode": "zoomed" })).await, "mode");
    assert_eq!(h.calls().len(), 0);
    h.call("browser_resize", json!({ "mode": "freeform", "width": 390, "height": 844 })).await.unwrap();
    assert_eq!(h.calls().iter().map(|c| c["action"].clone()).collect::<Vec<_>>(), vec![json!("viewport")]);
}

/// ts: a Bot's browser has no page scripts or recording, and opens web pages only
#[tokio::test]
async fn a_bot_s_browser_has_no_page_scripts_or_recording_and_opens_web_pages_only() {
    let h = harness(HarnessOptions { profile: Some(BrowserToolProfile::Bot), ..Default::default() });
    assert_eq!(
        h.tools.iter().map(|t| t.name()).collect::<Vec<_>>(),
        vec![
            "browser_status",
            "browser_open",
            "browser_close",
            "browser_navigate",
            "browser_resize",
            "browser_set_appearance",
            "browser_snapshot",
            "browser_click",
            "browser_type",
            "browser_press",
            "browser_scroll",
            "browser_wait_for",
        ]
    );
    let open = h.tool("browser_open");
    assert!(open.parameters().get("properties").and_then(|p| p.get("path")).is_none());
    for args in [json!({ "url": "file:///tmp/sample.html" }), json!({ "url": "/tmp/sample.html" })] {
        rejects(h.call("browser_open", args).await, "web pages only");
    }
    assert!(h.call("browser_open", json!({ "path": "/tmp/sample.html" })).await.is_err());
    rejects(h.call("browser_navigate", json!({ "url": "file:///tmp/sample.html" })).await, "web pages only");
    assert_eq!(h.calls().len(), 0);
    h.call("browser_navigate", json!({ "url": "https://example.test/next" })).await.unwrap();
    assert_eq!(h.calls().iter().map(|c| c["action"].clone()).collect::<Vec<_>>(), vec![json!("navigate")]);
}

/// ts: pins default tab per generation and only changes it after a successful explicit target
#[tokio::test]
async fn pins_default_tab_per_generation_and_only_changes_it_after_a_successful_explicit_target() {
    let h = harness(HarnessOptions::default());
    assert_eq!(output(&h.call("browser_status", json!({})).await.unwrap())["tabId"], "first");
    let mut s = h.state();
    s.active_tab_id = Some("second".to_owned());
    h.set_state(s);
    h.call("browser_click", json!({ "x": 10, "y": 20 })).await.unwrap();
    assert_eq!(h.calls().last().unwrap()["tabId"], "first");
    h.call("browser_snapshot", json!({ "tabId": "second", "includeImage": false })).await.unwrap();
    h.call("browser_type", json!({ "text": "hello" })).await.unwrap();
    assert_eq!(h.calls().last().unwrap()["tabId"], "second");
    rejects(h.call("browser_click", json!({ "tabId": "foreign", "x": 1, "y": 1 })).await, "does not belong");
    assert_eq!(output(&h.call("browser_status", json!({})).await.unwrap())["tabId"], "second");
}

/// ts: does not switch to another tab after the generation's tab closes
#[tokio::test]
async fn does_not_switch_to_another_tab_after_the_generation_s_tab_closes() {
    let h = harness(HarnessOptions::default());
    h.call("browser_status", json!({})).await.unwrap();
    let mut s = h.state();
    s.tabs = vec![tab("second")];
    s.active_tab_id = Some("second".to_owned());
    h.set_state(s);
    rejects(h.call("browser_type", json!({ "text": "private" })).await, "browser_open");
    assert_eq!(h.calls().len(), 0);
}

/// ts: opens hidden tabs and correlates the exact new tab amid another generation's create
#[tokio::test]
async fn opens_hidden_tabs_and_correlates_the_exact_new_tab_amid_another_generation_s_create() {
    let h = harness(HarnessOptions { empty: true, ..Default::default() });
    let base = h.state();
    h.set_handler(move |_, _| {
        let mut state = base.clone();
        let mut mine = tab("mine");
        mine.visible = Some(false);
        state.tabs = vec![tab("other-generation"), mine];
        async move {
            Ok(BrowserToolCommandResult { tab_id: Some("mine".to_owned()), ..BrowserToolCommandResult::state(state) })
        }
    });
    let result = output(&h.call("browser_open", json!({ "url": "localhost:5173", "open": false })).await.unwrap());
    assert_eq!(result["tabId"], "mine");
    assert_eq!(result["visible"], false);
    assert_eq!(h.calls()[0], json!({ "action": "create", "url": "http://localhost:5173/", "show": false }));
}

/// ts: rejects cross-workspace state before any action
#[tokio::test]
async fn rejects_cross_workspace_state_before_any_action() {
    let h = harness(HarnessOptions::default());
    let mut s = h.state();
    s.workspace_id = "other".to_owned();
    h.set_state(s);
    rejects(h.call("browser_open", json!({})).await, "authority changed");
    assert_eq!(h.calls().len(), 0);
}

/// ts: checks agent-access revocation for every invocation
#[tokio::test]
async fn checks_agent_access_revocation_for_every_invocation() {
    let h = harness(HarnessOptions::default());
    h.call("browser_status", json!({})).await.unwrap();
    let mut s = h.state();
    s.defaults.agent_access = BrowserAgentAccess::Off;
    h.set_state(s);
    rejects(h.call("browser_type", json!({ "text": "private" })).await, "disabled");
    assert_eq!(h.calls().len(), 0);
}

struct FlippingPort {
    state: BrowserState,
    current: Arc<AtomicBool>,
    calls: Mutex<Vec<serde_json::Value>>,
}

#[async_trait]
impl BrowserToolPort for FlippingPort {
    async fn get_state(&self) -> Result<BrowserState, String> {
        self.current.store(false, Ordering::SeqCst);
        Ok(self.state.clone())
    }
    async fn command(
        &self,
        command: serde_json::Value,
        _signal: &BrowserAbortSignal,
        _call_id: &str,
    ) -> Result<BrowserToolCommandResult, String> {
        self.calls.lock().unwrap().push(command);
        Ok(BrowserToolCommandResult::state(self.state.clone()))
    }
}

/// ts: revalidates generation authority after the asynchronous state read before dispatch
#[tokio::test]
async fn revalidates_generation_authority_after_the_asynchronous_state_read_before_dispatch() {
    let h = harness(HarnessOptions::default());
    let current = Arc::new(AtomicBool::new(true));
    let port = Arc::new(FlippingPort { state: h.state(), current: Arc::clone(&current), calls: Mutex::default() });
    let check = Arc::clone(&current);
    let tools = create_browser_agent_tool_set(BrowserToolContext {
        workspace_id: "workspace".to_owned(),
        chat_id: "chat".to_owned(),
        generation_id: "generation".to_owned(),
        signal: BrowserAbortSignal::new(),
        supports_images: true,
        port: Arc::clone(&port) as Arc<dyn BrowserToolPort>,
        revalidate: Some(Arc::new(move || {
            let ok = check.load(Ordering::SeqCst);
            Box::pin(async move { if ok { Ok(()) } else { Err("Workspace access changed".to_owned()) } })
        })),
        selection: None,
        profile: BrowserToolProfile::Workspace,
    })
    .unwrap();
    let typ = tools.iter().find(|t| t.name() == "browser_type").unwrap();
    rejects(
        typ.execute_with_signal("call", object(json!({ "text": "private" })), None).await,
        "Workspace access changed",
    );
    assert_eq!(port.calls.lock().unwrap().len(), 0);
}

/// ts: cancelled generations and tool calls cannot dispatch and stale results are discarded
#[tokio::test]
async fn cancelled_generations_and_tool_calls_cannot_dispatch_and_stale_results_are_discarded() {
    let h = harness(HarnessOptions::default());
    let controller = BrowserAbortSignal::new();
    controller.abort("call cancelled");
    rejects(h.call_with("browser_snapshot", json!({}), Some(controller)).await, "call cancelled");
    assert_eq!(h.calls().len(), 0);
    let generation = h.abort.clone();
    let port = Arc::clone(&h.port);
    h.set_handler(move |_, signal| {
        generation.abort("generation ended");
        assert!(signal.is_aborted());
        let state = port.state();
        async move { Ok(BrowserToolCommandResult::state(state)) }
    });
    rejects(h.call("browser_click", json!({ "x": 5, "y": 5 })).await, "generation ended");
    rejects(h.call("browser_open", json!({})).await, "generation ended");
    assert_eq!(h.calls().len(), 1);
}

/// ts: serializes concurrent actions and recovers the queue after failure
#[tokio::test]
async fn serializes_concurrent_actions_and_recovers_the_queue_after_failure() {
    let h = Arc::new(harness(HarnessOptions::default()));
    let started = Arc::new(tokio::sync::Notify::new());
    let (release, blocked) = tokio::sync::watch::channel(false);
    let port = Arc::clone(&h.port);
    let on_start = Arc::clone(&started);
    h.set_handler(move |command, _| {
        let port = Arc::clone(&port);
        let on_start = Arc::clone(&on_start);
        let mut blocked = blocked.clone();
        async move {
            if command["action"] == "click" {
                on_start.notify_one();
                while !*blocked.borrow() {
                    blocked.changed().await.unwrap();
                }
                return Err("covered".to_owned());
            }
            Ok(BrowserToolCommandResult::state(port.state()))
        }
    });
    let first = {
        let h = Arc::clone(&h);
        tokio::spawn(async move { h.call("browser_click", json!({ "x": 10, "y": 20 })).await })
    };
    started.notified().await;
    let second = {
        let h = Arc::clone(&h);
        tokio::spawn(async move { h.call("browser_type", json!({ "text": "after" })).await })
    };
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
    assert_eq!(h.calls().len(), 1);
    release.send(true).unwrap();
    rejects(first.await.unwrap(), "covered");
    rejects(second.await.unwrap(), "fresh snapshot");
    h.call("browser_type", json!({ "text": "fresh request" })).await.unwrap();
    assert_eq!(h.calls()[1]["action"], "type");
}

/// ts: snapshot returns image separately and keeps all page diagnostics in text-only output
#[tokio::test]
async fn snapshot_returns_image_separately_and_keeps_all_page_diagnostics_in_text_only_output() {
    let h = harness(HarnessOptions::default());
    let result = h.call("browser_snapshot", json!({})).await.unwrap();
    assert_eq!(image_count(&result), 1);
    assert!(output(&result).get("image").is_none());
    assert_eq!(output(&result)["networkEntries"][0]["status"], 200);
    assert!(output(&result)["contextBudget"]["serializedCharacters"].as_u64().unwrap() <= 32_000);
    let text_only = h.call("browser_snapshot", json!({ "includeImage": false })).await.unwrap();
    assert_eq!(image_count(&text_only), 0);
    assert_eq!(output(&text_only)["accessibilityTree"], json!({ "nodes": [] }));
    let non_vision = harness(HarnessOptions { supports_images: Some(false), ..Default::default() });
    assert_eq!(non_vision.call("browser_snapshot", json!({})).await.unwrap().content.len(), 1);
    assert_eq!(non_vision.calls()[0]["includeImage"], false);
}

/// ts: navigation preserves readiness and confines environment-port paths
#[tokio::test]
async fn navigation_preserves_readiness_and_confines_environment_port_paths() {
    let h = harness(HarnessOptions::default());
    h.call(
        "browser_navigate",
        json!({ "target": { "kind": "environment-port", "port": 5173, "path": "/settings?x=1#top" }, "readiness": "domContentLoaded", "timeoutMs": 1000 }),
    )
    .await
    .unwrap();
    assert_eq!(
        h.calls()[0],
        json!({ "action": "navigate", "tabId": "first", "url": "http://localhost:5173/settings?x=1#top", "readiness": "domContentLoaded", "timeoutMs": 1000 })
    );
    for path in ["//evil.test", "https://evil.test", "\\evil.test"] {
        rejects(
            h.call("browser_navigate", json!({ "target": { "kind": "environment-port", "port": 5173, "path": path } }))
                .await,
            "selected local server",
        );
    }
}

/// ts: semantic targets, key modifiers, scroll containers and evaluation options reach the same tab
#[tokio::test]
async fn semantic_targets_key_modifiers_scroll_containers_and_evaluation_options_reach_the_same_tab() {
    let h = harness(HarnessOptions::default());
    h.call("browser_click", json!({ "locator": "role=button[name='Save']", "timeoutMs": 500 })).await.unwrap();
    h.call("browser_type", json!({ "selector": "textarea", "text": "literal", "clear": true })).await.unwrap();
    h.call("browser_press", json!({ "key": "Enter", "modifiers": ["Meta", "Shift"] })).await.unwrap();
    h.call("browser_scroll", json!({ "locator": "role=list", "deltaY": 400 })).await.unwrap();
    assert_eq!(
        output(
            &h.call(
                "browser_evaluate",
                json!({ "expression": "document.title", "awaitPromise": false, "returnByValue": false })
            )
            .await
            .unwrap()
        ),
        json!({ "title": "Example" })
    );
    h.call(
        "browser_wait_for",
        json!({ "locator": "text=Done", "text": "Saved", "urlIncludes": "/saved", "timeoutMs": 800 }),
    )
    .await
    .unwrap();
    let calls = h.calls();
    assert!(calls.iter().all(|c| c.get("tabId") == Some(&json!("first"))));
    assert_eq!(
        calls[2],
        json!({ "action": "press", "tabId": "first", "key": "Enter", "modifiers": ["Meta", "Shift"] })
    );
    assert_eq!(calls[3]["locator"], "role=list");
    assert_eq!(calls[4]["returnByValue"], false);
    assert_eq!(calls[5]["urlIncludes"], "/saved");
}

/// ts: rejects ambiguous targets, invalid limits, unsupported URLs and injected scope before dispatch
#[tokio::test]
async fn rejects_ambiguous_targets_invalid_limits_unsupported_urls_and_injected_scope_before_dispatch() {
    let h = harness(HarnessOptions::default());
    let mut infinite = Object::new();
    infinite.insert("x", Value::from(f64::INFINITY));
    infinite.insert("y", Value::from(2.0));
    let mut nan = Object::new();
    nan.insert("x", Value::from(f64::NAN));
    nan.insert("y", Value::from(2.0));
    let invalid: Vec<(&str, Object)> = vec![
        ("browser_click", object(json!({ "x": 1 }))),
        ("browser_click", object(json!({ "locator": "button", "selector": "button" }))),
        ("browser_click", object(json!({ "selector": "button", "x": 1, "y": 2 }))),
        ("browser_click", infinite),
        ("browser_click", nan),
        ("browser_scroll", object(json!({}))),
        ("browser_wait_for", object(json!({}))),
        ("browser_open", object(json!({ "tabId": "first", "reuseExistingTab": false }))),
        ("browser_open", object(json!({ "url": "javascript:alert(1)" }))),
        (
            "browser_navigate",
            object(json!({ "url": "example.test", "target": { "kind": "url", "url": "other.test" } })),
        ),
        ("browser_navigate", object(json!({ "url": "example.test", "timeoutMs": 60001 }))),
        ("browser_type", object(json!({ "text": "test", "workspaceId": "other" }))),
        ("browser_resize", object(json!({ "mode": "fill", "width": 400, "height": 300 }))),
        ("browser_resize", object(json!({ "mode": "freeform", "width": 3840, "height": 3840 }))),
        ("browser_resize", object(json!({ "mode": "preset", "preset": "invented" }))),
    ];
    for (name, args) in invalid {
        let label = format!("{name}: {}", aiden_json::to_string(&Value::Object(args.clone())));
        assert!(h.tool(name).execute_with_signal("call", args, None).await.is_err(), "{label}");
    }
    assert_eq!(h.calls().len(), 0);
}

/// ts: device presets preserve exact CSS size and orientation
#[tokio::test]
async fn device_presets_preserve_exact_css_size_and_orientation() {
    let h = harness(HarnessOptions::default());
    h.call("browser_resize", json!({ "mode": "preset", "preset": "iphone-12-pro", "orientation": "landscape" }))
        .await
        .unwrap();
    assert_eq!(
        h.calls()[0],
        json!({ "action": "viewport", "tabId": "first", "viewport": { "mode": "responsive", "width": 844, "height": 390, "deviceName": "iPhone 12 Pro" } })
    );
}

/// ts: URL normalization distinguishes host ports from unsafe protocols
#[test]
fn url_normalization_distinguishes_host_ports_from_unsafe_protocols() {
    assert_eq!(normalize_browser_tool_url("example.com:8443/path").unwrap(), "https://example.com:8443/path");
    assert_eq!(normalize_browser_tool_url("localhost:5173").unwrap(), "http://localhost:5173/");
    assert_eq!(normalize_browser_tool_url("[::1]:5173").unwrap(), "http://[::1]:5173/");
    assert!(normalize_browser_tool_url("file:///etc/passwd").unwrap_err().contains("HTTP"));
}

/// ts: a failed or interrupted browser call invalidates already queued actions but permits a fresh inspection
#[tokio::test]
async fn a_failed_or_interrupted_browser_call_invalidates_already_queued_actions_but_permits_a_fresh_inspection() {
    let h = Arc::new(harness(HarnessOptions::default()));
    let (release, blocked) = tokio::sync::watch::channel(false);
    h.set_handler(move |_, _| {
        let mut blocked = blocked.clone();
        async move {
            while !*blocked.borrow() {
                blocked.changed().await.unwrap();
            }
            Err("User interrupted browser control".to_owned())
        }
    });
    let first = {
        let h = Arc::clone(&h);
        tokio::spawn(async move { h.call("browser_click", json!({ "x": 1, "y": 1 })).await })
    };
    let second = {
        let h = Arc::clone(&h);
        tokio::spawn(async move { h.call("browser_type", json!({ "text": "must not type" })).await })
    };
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
    release.send(true).unwrap();
    rejects(first.await.unwrap(), "interrupted");
    rejects(second.await.unwrap(), "fresh snapshot");
    assert_eq!(h.calls().len(), 1);
    h.clear_handler();
    h.call("browser_snapshot", json!({ "includeImage": false })).await.unwrap();
    assert_eq!(h.calls().last().unwrap()["action"], "snapshot");
}

/// ts: local documents use managed previews, preserve tab reuse and reject ambiguous file authority
#[tokio::test]
async fn local_documents_use_managed_previews_preserve_tab_reuse_and_reject_ambiguous_file_authority() {
    let h = harness(HarnessOptions::default());
    let port = Arc::clone(&h.port);
    h.set_handler(move |command, _| {
        assert_eq!(command["action"], "open_file");
        let state = port.state();
        async move {
            Ok(BrowserToolCommandResult { tab_id: Some("first".to_owned()), ..BrowserToolCommandResult::state(state) })
        }
    });
    for args in [
        json!({ "path": "/tmp/sample.html", "assetPaths": ["/tmp/style.css"] }),
        json!({ "url": "file:///tmp/sample.html" }),
        json!({ "url": "/tmp/sample.html" }),
    ] {
        let result = output(&h.call("browser_open", args).await.unwrap());
        assert_eq!(result["tabId"], "first");
        let last = h.calls().last().unwrap().clone();
        assert_eq!(last["action"], "open_file");
        assert_eq!(last["path"], "/tmp/sample.html");
        assert_eq!(last["tabId"], "first");
    }
    h.call("browser_navigate", json!({ "path": "preview.html", "readiness": "domContentLoaded" })).await.unwrap();
    assert_eq!(h.calls().last().unwrap()["readiness"], "domContentLoaded");
    for args in [
        json!({ "path": "/tmp/sample.html", "url": "https://example.test" }),
        json!({ "url": "https://example.test", "assetPaths": ["secret"] }),
        json!({ "url": "file://other-host/tmp/sample.html" }),
    ] {
        assert!(h.call("browser_open", args).await.is_err());
    }
    assert_eq!(h.calls().len(), 4);
}

/// ts: stopping a recording gives the model the saved file and the step only a playable recap
#[tokio::test]
async fn stopping_a_recording_gives_the_model_the_saved_file_and_the_step_only_a_playable_recap() {
    let browser = harness(HarnessOptions::default());
    let recording = BrowserRecording {
        id: "recording-0f1e2d3c-4b5a-4678-9abc-def012345678".to_owned(),
        path: "/private/aiden/recording.mp4".to_owned(),
        mime_type: "video/mp4".to_owned(),
        duration_ms: 4_200,
        size_bytes: 90_000,
    };
    let port = Arc::clone(&browser.port);
    let rec = recording.clone();
    browser.set_handler(move |command, _| {
        let state = port.state();
        let recording = (command["action"] == "record_stop").then(|| rec.clone());
        async move { Ok(BrowserToolCommandResult { recording, ..BrowserToolCommandResult::state(state) }) }
    });
    let result = browser.call("browser_recording_stop", json!({})).await.unwrap();
    assert_eq!(
        output(&result),
        json!({ "tabId": "first", "id": recording.id, "path": recording.path, "mimeType": "video/mp4", "durationMs": 4_200, "sizeBytes": 90_000 })
    );
    assert_eq!(
        result.details.as_ref().map(|d| serde_json::from_str::<serde_json::Value>(&aiden_json::to_string(d)).unwrap()),
        Some(
            json!({ "recording": { "id": recording.id, "mimeType": "video/mp4", "durationMs": 4_200, "sizeBytes": 90_000 } })
        )
    );

    // A result the transcript can't play carries no recap; the model still gets it.
    let port = Arc::clone(&browser.port);
    let quicktime = BrowserRecording { mime_type: "video/quicktime".to_owned(), ..recording };
    browser.set_handler(move |_, _| {
        let state = port.state();
        let recording = Some(quicktime.clone());
        async move { Ok(BrowserToolCommandResult { recording, ..BrowserToolCommandResult::state(state) }) }
    });
    assert_eq!(browser.call("browser_recording_stop", json!({})).await.unwrap().details, None);
}

/// A port whose `close` drops the tab and shows the next one, as the app does.
fn closing_harness() -> Harness {
    let browser = harness(HarnessOptions::default());
    let port = Arc::clone(&browser.port);
    browser.set_handler(move |command, _| {
        let mut state = port.state();
        let mut opened = None;
        if command["action"] == "create" {
            state.tabs.push(tab("created"));
            opened = Some("created".to_owned());
        } else if command["action"] == "close" {
            state.tabs.retain(|tab| command["tabId"] != tab.id.as_str());
            state.active_tab_id = state.tabs.first().map(|tab| tab.id.clone());
        }
        *port.state.lock().unwrap() = Some(state.clone());
        async move { Ok(BrowserToolCommandResult { tab_id: opened, ..BrowserToolCommandResult::state(state) }) }
    });
    browser
}

/// port: "browser_close closes the selected or targeted tab and clears selection cleanly"
#[tokio::test]
async fn closing_a_named_tab_answers_with_what_is_left() {
    let browser = closing_harness();
    let closed = browser.call("browser_close", json!({ "tabId": "first" })).await.unwrap();
    assert_eq!(
        output(&closed),
        json!({ "closed": true, "tabId": "first", "activeTabId": "second", "remainingTabs": 1 })
    );
}

/// port: "browser_close needs a tabId for a tab the tools did not open"
#[tokio::test]
async fn without_a_tab_id_only_the_tab_the_tools_opened_closes() {
    let browser = closing_harness();
    rejects(browser.call("browser_close", json!({})).await, "Pass tabId");
    assert_eq!(browser.calls().len(), 0);
    browser.call("browser_open", json!({ "reuseExistingTab": false })).await.unwrap();
    browser.call("browser_close", json!({})).await.unwrap();
    assert_eq!(
        browser.calls().iter().map(|call| call["action"].clone()).collect::<Vec<_>>(),
        [json!("create"), json!("close")]
    );
    // Never the person's next tab.
    rejects(browser.call("browser_close", json!({})).await, "No current browser tab");
}

/// rust-only: every page tool is declared as main declares it, for a chat and for a Bot
#[test]
fn the_browser_tools_are_declared_as_main_declares_them() {
    for (variant, profile) in [("workspace", BrowserToolProfile::default()), ("bot", BrowserToolProfile::Bot)] {
        let harness = harness(HarnessOptions { profile: Some(profile), ..HarnessOptions::default() });
        let mut declared: Vec<String> = Vec::new();
        for tool in &harness.tools {
            let name = AgentTool::name(tool.as_ref());
            let by_profile = matches!(name, "browser_navigate" | "browser_open");
            let variant = if by_profile { variant } else { "default" };
            let parameters = AgentTool::parameters(tool.as_ref());
            aiden_testkit::assert_published(name, variant, AgentTool::description(tool.as_ref()), parameters);
            declared.push(name.to_owned());
        }
        declared.sort();
        let published = aiden_testkit::published_tools();
        let main: Vec<&str> =
            published.iter().map(|(name, _)| name.as_str()).filter(|name| name.starts_with("browser_")).collect();
        // A Bot gets neither scripts nor recordings (main/services/browser-tools.ts:70, 469).
        let withheld = ["browser_evaluate", "browser_recording_start", "browser_recording_stop"];
        let main: Vec<&str> =
            main.into_iter().filter(|name| variant == "workspace" || !withheld.contains(name)).collect();
        assert_eq!(declared, main);
    }
}
