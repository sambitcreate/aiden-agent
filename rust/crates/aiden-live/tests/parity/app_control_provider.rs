//! port-of: main/services/gemini-live/app-control/provider.test.ts

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::{Object, Value};
use aiden_live::gemini_live::app_control::provider::{
    AidenAppControlPort, AidenAppControlProvider, AidenPageActionRequest, AidenPageActionResult,
    create_aiden_app_control_tool_factory,
};
use aiden_live::gemini_live::app_control::screen::{
    AidenContentRegionFacts, AidenElementFacts, AidenScreen, AidenScreenElement, BuildAidenScreenInput, CdpAxNode,
    build_aiden_screen,
};
use aiden_live::gemini_live::live_tools::{
    LiveRendererToolBroker, LiveRendererToolOutgoing, LiveToolCall, LiveToolContext, LiveToolPrepareInput,
    LiveToolProvider, LiveToolResponse,
};
use aiden_live::live_activity::{LiveActivity, LiveActivityStore};
use aiden_live::live_app_control::{
    LIVE_APP_CONTROL_RENDERER_TOOL, LiveAppControlController, LiveAppControlDependencies, LiveAppControlInputEvent,
};
use aiden_live::live_session_bus::{
    BoxFuture, LiveNoteOptions, LiveRendererToolResult, LiveSessionBus, LiveSessionTransport, LiveToolRequest,
};
use aiden_live::live_speech_onsets::LIVE_UNTRUSTED_VOICE_START;
use aiden_live::signal::AbortController;
use tokio::sync::{Notify, oneshot};

#[derive(Clone)]
struct FakeElement {
    id: u64,
    role: String,
    name: String,
    value: Option<String>,
    checked: Option<bool>,
    password: bool,
    href: Option<String>,
    dialog: Option<String>,
    guard: Option<String>,
    safe: bool,
    in_content: bool,
    click_count: Arc<AtomicUsize>,
    on_click: Option<Arc<dyn Fn(&mut FakePageState) + Send + Sync>>,
}

struct FakePageState {
    title: String,
    headings: Vec<(u64, String)>,
    elements: Vec<FakeElement>,
    content_regions: Vec<(u64, String, usize)>,
    previous_ids: HashSet<String>,
    served_ids: HashSet<u64>,
    inspected: bool,
    closed: bool,
    next_id: u64,
    nav_listeners: Vec<(usize, Box<dyn Fn() + Send + Sync>)>,
    next_listener_id: usize,
    act_gate: Option<std::sync::mpsc::Receiver<()>>,
    act_started: Arc<Notify>,
    act_aborted_before_click: Arc<AtomicBool>,
}

impl FakePageState {
    fn new() -> Self {
        Self {
            title: "Aiden".to_owned(),
            headings: Vec::new(),
            elements: Vec::new(),
            content_regions: Vec::new(),
            previous_ids: HashSet::new(),
            served_ids: HashSet::new(),
            inspected: false,
            closed: false,
            next_id: 10,
            nav_listeners: Vec::new(),
            next_listener_id: 1,
            act_gate: None,
            act_started: Arc::new(Notify::new()),
            act_aborted_before_click: Arc::new(AtomicBool::new(false)),
        }
    }

    fn add_heading(&mut self, name: &str) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.headings.push((id, name.to_owned()));
        id
    }

    fn add_element(&mut self, role: &str, name: &str) -> &mut FakeElement {
        let id = self.next_id;
        self.next_id += 1;
        self.elements.push(FakeElement {
            id,
            role: role.to_owned(),
            name: name.to_owned(),
            value: None,
            checked: None,
            password: false,
            href: None,
            dialog: None,
            guard: None,
            safe: false,
            in_content: false,
            click_count: Arc::new(AtomicUsize::new(0)),
            on_click: None,
        });
        self.elements.last_mut().unwrap()
    }

    fn add_content_region(&mut self, kind: &str, count: usize) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.content_regions.push((id, kind.to_owned(), count));
        id
    }
}

struct FakePagePort {
    state: Arc<Mutex<FakePageState>>,
}

impl FakePagePort {
    fn new(state: FakePageState) -> Arc<Self> {
        Arc::new(Self { state: Arc::new(Mutex::new(state)) })
    }

    fn navigate(&self) {
        let listeners: Vec<*const dyn Fn()> = Vec::new();
        let _ = listeners;
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        for (_, cb) in &state.nav_listeners {
            cb();
        }
    }

    fn is_closed(&self) -> bool {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).closed
    }
}

fn is_permission_text(text: &str) -> bool {
    let lower = text.to_lowercase();
    lower.contains("allow")
        || lower.contains("grant")
        || lower.contains("full access")
        || lower.contains("pair")
        || lower.contains("permission")
}

fn compute_guard(el: &FakeElement) -> Option<String> {
    if let Some(g) = &el.guard {
        return Some(g.clone());
    }
    if el.password {
        return Some("you".to_owned());
    }
    if el.safe {
        return None;
    }
    if el.role == "switch" || el.role == "checkbox" {
        return Some("you".to_owned());
    }
    if is_permission_text(&el.name) {
        return Some("you".to_owned());
    }
    if let Some(dialog) = &el.dialog
        && is_permission_text(dialog)
    {
        return Some("you".to_owned());
    }
    None
}

impl AidenAppControlPort for FakePagePort {
    fn look(&self, focus: Option<&str>, mark_new: bool) -> Result<AidenScreen, String> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.inspected {
            return Err("inspected".to_owned());
        }
        let mut nodes = Vec::new();
        let mut child_ids = Vec::new();
        let mut facts = HashMap::new();
        for (id, heading) in &st.headings {
            let nid = format!("h{id}");
            child_ids.push(nid.clone());
            facts.insert(
                *id,
                AidenElementFacts { guard: None, secret: false, visible: true, content: None, key: nid.clone() },
            );
            nodes.push(CdpAxNode {
                node_id: nid,
                backend_dom_node_id: Some(*id),
                parent_id: Some("root".to_owned()),
                ignored: false,
                role: Some("heading".to_owned()),
                name: Some(heading.clone()),
                value: None,
                properties: Vec::new(),
                child_ids: Vec::new(),
            });
        }
        let mut regions = HashMap::new();
        for (id, kind, count) in &st.content_regions {
            let nid = format!("c{id}");
            child_ids.push(nid.clone());
            regions.insert(*id, AidenContentRegionFacts { kind: kind.clone(), count: *count, group: *id as usize });
            nodes.push(CdpAxNode {
                node_id: nid,
                backend_dom_node_id: Some(*id),
                parent_id: Some("root".to_owned()),
                ignored: false,
                role: Some("generic".to_owned()),
                name: None,
                value: None,
                properties: Vec::new(),
                child_ids: Vec::new(),
            });
        }
        let mut current_ids = HashSet::new();
        let visible_elements: Vec<FakeElement> = st.elements.iter().filter(|e| !e.in_content).cloned().collect();
        for el in &visible_elements {
            st.served_ids.insert(el.id);
            let el_key = format!("e{}", el.id);
            current_ids.insert(el_key.clone());
            let nid = format!("e{}", el.id);
            let parent_id = if let Some(dialog_name) = &el.dialog {
                let dnid = format!("d{}", el.id);
                child_ids.push(dnid.clone());
                nodes.push(CdpAxNode {
                    node_id: dnid.clone(),
                    backend_dom_node_id: Some(10_000 + el.id),
                    parent_id: Some("root".to_owned()),
                    ignored: false,
                    role: Some("dialog".to_owned()),
                    name: Some(dialog_name.clone()),
                    value: None,
                    properties: Vec::new(),
                    child_ids: vec![nid.clone()],
                });
                dnid
            } else {
                child_ids.push(nid.clone());
                "root".to_owned()
            };
            let mut props = Vec::new();
            if let Some(checked) = el.checked {
                props.push(("checked".to_owned(), Value::from(if checked { "true" } else { "false" })));
            }
            let guard = compute_guard(el);
            facts.insert(
                el.id,
                AidenElementFacts { guard, secret: el.password, visible: true, content: None, key: el_key },
            );
            nodes.push(CdpAxNode {
                node_id: nid,
                backend_dom_node_id: Some(el.id),
                parent_id: Some(parent_id),
                ignored: false,
                role: Some(el.role.clone()),
                name: Some(el.name.clone()),
                value: el.value.clone(),
                properties: props,
                child_ids: Vec::new(),
            });
        }
        nodes.insert(
            0,
            CdpAxNode {
                node_id: "root".to_owned(),
                backend_dom_node_id: Some(1),
                parent_id: None,
                ignored: false,
                role: Some("RootWebArea".to_owned()),
                name: Some(st.title.clone()),
                value: None,
                properties: Vec::new(),
                child_ids,
            },
        );
        let prev = if mark_new { Some(st.previous_ids.clone()) } else { None };
        let screen = build_aiden_screen(BuildAidenScreenInput {
            nodes: &nodes,
            facts: &facts,
            regions: &regions,
            previous: prev.as_ref(),
            focus,
            limits: None,
        });
        st.previous_ids = current_ids;
        Ok(screen)
    }

    fn act(
        &self,
        element: &AidenScreenElement,
        request: &AidenPageActionRequest,
    ) -> Result<AidenPageActionResult, String> {
        let gate = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.inspected {
                return Err("inspected".to_owned());
            }
            st.act_started.notify_waiters();
            st.act_gate.take()
        };
        if let Some(rx) = gate {
            let _ = rx.recv();
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.act_aborted_before_click.load(Ordering::SeqCst) {
                return Ok(AidenPageActionResult {
                    status: "gone".to_owned(),
                    checked: None,
                    expanded: None,
                    opened: None,
                    moved: None,
                });
            }
        }
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(pos) = st.elements.iter().position(|e| e.id == element.backend_node_id) else {
            return Ok(AidenPageActionResult {
                status: "gone".to_owned(),
                checked: None,
                expanded: None,
                opened: None,
                moved: None,
            });
        };
        let target = st.elements[pos].clone();
        if target.in_content {
            return Ok(AidenPageActionResult {
                status: "content".to_owned(),
                checked: None,
                expanded: None,
                opened: None,
                moved: None,
            });
        }
        if target.name != element.name || target.role != element.role {
            return Ok(AidenPageActionResult {
                status: "gone".to_owned(),
                checked: None,
                expanded: None,
                opened: None,
                moved: None,
            });
        }
        if let Some(href) = &target.href
            && !href.starts_with('#')
        {
            return Ok(AidenPageActionResult {
                status: "external".to_owned(),
                checked: None,
                expanded: None,
                opened: None,
                moved: None,
            });
        }
        let guard = compute_guard(&target);
        if guard.as_deref() == Some("you") {
            return Ok(AidenPageActionResult {
                status: "you".to_owned(),
                checked: None,
                expanded: None,
                opened: None,
                moved: None,
            });
        }
        if guard.as_deref() == Some("confirm") && !request.confirmed {
            return Ok(AidenPageActionResult {
                status: "confirm".to_owned(),
                checked: None,
                expanded: None,
                opened: None,
                moved: None,
            });
        }
        if request.action == "type" {
            if let Some(text) = &request.text {
                st.elements[pos].value = Some(text.clone());
            }
            return Ok(AidenPageActionResult {
                status: "done".to_owned(),
                checked: None,
                expanded: None,
                opened: None,
                moved: None,
            });
        }
        if request.action == "toggle" {
            let next = !st.elements[pos].checked.unwrap_or(false);
            st.elements[pos].checked = Some(next);
            target.click_count.fetch_add(1, Ordering::SeqCst);
            return Ok(AidenPageActionResult {
                status: "done".to_owned(),
                checked: Some(next),
                expanded: None,
                opened: None,
                moved: None,
            });
        }
        target.click_count.fetch_add(1, Ordering::SeqCst);
        if let Some(cb) = target.on_click.clone() {
            cb(&mut st);
        }
        Ok(AidenPageActionResult {
            status: "done".to_owned(),
            checked: None,
            expanded: None,
            opened: None,
            moved: None,
        })
    }

    fn on_navigate(&self, listener: Box<dyn Fn() + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let id = st.next_listener_id;
        st.next_listener_id += 1;
        st.nav_listeners.push((id, listener));
        let state = Arc::clone(&self.state);
        Box::new(move || {
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            st.nav_listeners.retain(|(lid, _)| *lid != id);
        })
    }

    fn close(&self) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).closed = true;
    }
}

struct HarnessOpts {
    confirm_timeout_ms: u64,
    max_actions: Option<usize>,
    session_calls: Option<usize>,
    refuse_prompts: bool,
    hold_prompts: bool,
    call_timeout_ms: Option<u64>,
}

impl Default for HarnessOpts {
    fn default() -> Self {
        Self {
            confirm_timeout_ms: 5_000,
            max_actions: None,
            session_calls: None,
            refuse_prompts: false,
            hold_prompts: false,
            call_timeout_ms: None,
        }
    }
}

struct SwitchedOn {
    on: AtomicBool,
    hold: Mutex<Option<oneshot::Receiver<()>>>,
}

struct Harness {
    port: Arc<FakePagePort>,
    bus: LiveSessionBus,
    broker: LiveRendererToolBroker,
    activity: Arc<Mutex<LiveActivityStore>>,
    controller: Arc<LiveAppControlController>,
    provider: AidenAppControlProvider,
    opened: Arc<Mutex<Vec<String>>>,
    notes: Arc<Mutex<Vec<String>>>,
    note_notify: Arc<Notify>,
    held_prompts: Arc<Mutex<Vec<oneshot::Sender<bool>>>>,
    switched_on: Arc<SwitchedOn>,
    seq: AtomicUsize,
}

impl Harness {
    fn new(page: FakePageState, opts: HarnessOpts) -> Self {
        let port = FakePagePort::new(page);
        let bus = LiveSessionBus::new();
        let notes = Arc::new(Mutex::new(Vec::<String>::new()));
        let note_notify = Arc::new(Notify::new());
        let held_prompts = Arc::new(Mutex::new(Vec::<oneshot::Sender<bool>>::new()));

        let bus_for_broker = bus.clone();
        let broker = LiveRendererToolBroker::new(
            "s1",
            move |call: LiveRendererToolOutgoing| {
                match call {
                    LiveRendererToolOutgoing::ToolRequest { session_id, request_id, name, args, .. } => {
                        let bus = bus_for_broker.clone();
                        tokio::spawn(async move {
                            bus.run_tool_request(LiveToolRequest { session_id, request_id, name, args }).await;
                        });
                    }
                    LiveRendererToolOutgoing::ToolCancel { session_id, request_id } => {
                        bus_for_broker.cancel_tool_request(&session_id, &request_id);
                    }
                }
                Ok(())
            },
            10_000,
            1_500,
        );

        struct HarnessTransport {
            broker: LiveRendererToolBroker,
            notes: Arc<Mutex<Vec<String>>>,
            notify: Arc<Notify>,
            held: Arc<Mutex<Vec<oneshot::Sender<bool>>>>,
            refuse_prompts: bool,
            hold_prompts: bool,
        }
        impl LiveSessionTransport for HarnessTransport {
            fn tool_result(
                &self,
                _session_id: String,
                request_id: String,
                response: LiveRendererToolResult,
            ) -> BoxFuture<bool> {
                let broker = self.broker.clone();
                Box::pin(async move {
                    broker.resolve(&request_id, &response);
                    true
                })
            }
            fn note(&self, _session_id: String, text: String, options: LiveNoteOptions) -> BoxFuture<bool> {
                let notes = Arc::clone(&self.notes);
                let notify = Arc::clone(&self.notify);
                let held = Arc::clone(&self.held);
                let refuse_prompts = self.refuse_prompts;
                let hold_prompts = self.hold_prompts;
                Box::pin(async move {
                    let is_prompt = text.starts_with("Ask the user to say confirm or tap Confirm");
                    if refuse_prompts && is_prompt {
                        return false;
                    }
                    if hold_prompts && is_prompt && options.await_delivery {
                        let (tx, rx) = oneshot::channel();
                        held.lock().unwrap_or_else(|e| e.into_inner()).push(tx);
                        let delivered = rx.await.unwrap_or(false);
                        if !delivered {
                            return false;
                        }
                    }
                    notes.lock().unwrap_or_else(|e| e.into_inner()).push(text);
                    notify.notify_waiters();
                    true
                })
            }
        }
        bus.set_session(
            Some("s1".to_owned()),
            Some(Arc::new(HarnessTransport {
                broker: broker.clone(),
                notes: Arc::clone(&notes),
                notify: Arc::clone(&note_notify),
                held: Arc::clone(&held_prompts),
                refuse_prompts: opts.refuse_prompts,
                hold_prompts: opts.hold_prompts,
            })),
        );

        let activity = Arc::new(Mutex::new(LiveActivityStore::new()));
        let mut deps = LiveAppControlDependencies::new(bus.clone(), Arc::clone(&activity));
        deps.linger_ms = 0;
        deps.confirm_timeout_ms = opts.confirm_timeout_ms;
        if let Some(max) = opts.max_actions {
            deps.max_actions = max as u32;
        }
        let controller = Arc::new(LiveAppControlController::new(deps));
        let ctrl_for_bus = Arc::clone(&controller);
        bus.register_tool(
            LIVE_APP_CONTROL_RENDERER_TOOL,
            Arc::new(move |args, context| {
                let ctrl = Arc::clone(&ctrl_for_bus);
                Box::pin(async move { Ok(ctrl.handle(&args, &context).await) })
            }),
        );

        let opened = Arc::new(Mutex::new(Vec::<String>::new()));
        let opened_clone = Arc::clone(&opened);
        let switched_on = Arc::new(SwitchedOn { on: AtomicBool::new(true), hold: Mutex::new(None) });
        let sw_clone = Arc::clone(&switched_on);
        let mut provider = AidenAppControlProvider::new(
            port.clone(),
            broker.clone(),
            Arc::new(move |place, _signal| {
                let opened = Arc::clone(&opened_clone);
                Box::pin(async move {
                    opened.lock().unwrap_or_else(|e| e.into_inner()).push(place);
                    Ok("opened".to_owned())
                })
            }),
            Some(Arc::new(move || {
                let sw = Arc::clone(&sw_clone);
                Box::pin(async move {
                    let hold = sw.hold.lock().unwrap_or_else(|e| e.into_inner()).take();
                    if let Some(rx) = hold {
                        let _ = rx.await;
                    }
                    sw.on.load(Ordering::SeqCst)
                })
            })),
            opts.session_calls,
        )
        .with_pacing_ms(0, 1);
        if let Some(ms) = opts.call_timeout_ms {
            provider = provider.with_call_timeout_ms(ms);
        }

        Self {
            port,
            bus,
            broker,
            activity,
            controller,
            provider,
            opened,
            notes,
            note_notify,
            held_prompts,
            switched_on,
            seq: AtomicUsize::new(0),
        }
    }

    async fn call(&self, name: &str, args: Value) -> LiveToolResponse {
        let id = format!("c{}", self.seq.fetch_add(1, Ordering::SeqCst) + 1);
        self.provider
            .handle(
                LiveToolCall { id, name: name.to_owned(), args },
                LiveToolContext { session_id: "s1".to_owned(), signal: AbortController::new().signal() },
            )
            .await
            .expect("provider handle")
    }

    async fn look(&self) -> String {
        let res = self.call("look_at_aiden", Value::Object(Object::new())).await;
        res.get("screen").and_then(Value::as_str).unwrap_or("").to_owned()
    }

    async fn ref_of(&self, needle: &str) -> usize {
        let screen = self.look().await;
        let line = screen
            .lines()
            .find(|l| l.chars().next().is_some_and(|c| c.is_ascii_digit()) && l.contains(needle))
            .unwrap_or_else(|| panic!("{needle} is listed in:\n{screen}"));
        line.split_whitespace().next().unwrap().parse::<usize>().unwrap()
    }

    async fn note_matching(&self, needle: &str, from: usize) -> String {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        loop {
            {
                let notes = self.notes.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(found) = notes.iter().skip(from).find(|n| n.contains(needle)) {
                    return found.clone();
                }
            }
            tokio::select! {
                _ = self.note_notify.notified() => {}
                _ = tokio::time::sleep_until(deadline) => {
                    let notes = self.notes.lock().unwrap_or_else(|e| e.into_inner());
                    panic!("timed out waiting for note containing {needle:?}; notes={notes:?}");
                }
            }
        }
    }

    fn say(&self, text: &str, started_at: Option<u64>) {
        self.bus.publish_voice_input(text, started_at);
    }

    fn release_prompt(&self, delivered: bool) {
        let pending: Vec<_> = self.held_prompts.lock().unwrap_or_else(|e| e.into_inner()).drain(..).collect();
        for tx in pending {
            let _ = tx.send(delivered);
        }
    }

    fn get_activity(&self) -> Option<LiveActivity> {
        self.activity.lock().unwrap().get().cloned()
    }

    fn dispose(&self) {
        self.provider.close();
        self.broker.close();
        self.controller.dispose();
    }
}

fn err_code(res: &LiveToolResponse) -> &str {
    res.get("error").and_then(|e| e.get("code")).and_then(Value::as_str).unwrap_or("")
}

async fn settle() {
    tokio::time::sleep(Duration::from_millis(10)).await;
}

/// ts: a press acts on the live page by its number and returns a fresh look with what is new
#[tokio::test]
async fn press_acts_on_live_page_and_returns_fresh_look_with_new() {
    let mut page = FakePageState::new();
    page.add_heading("Home");
    let open = page.add_element("button", "Open settings");
    open.on_click = Some(Arc::new(|st| {
        st.add_element("button", "Back to app");
    }));
    let h = Harness::new(page, HarnessOpts::default());
    let screen = h.look().await;
    assert!(screen.lines().any(|l| l == "# Home"), "screen={screen}");
    let r = h.ref_of("Open settings").await;
    let response = h.call("use_aiden", Value::from(serde_json::json!({ "element": r, "action": "press" }))).await;
    assert_eq!(response.get("ok").and_then(Value::as_bool), Some(true));
    assert_eq!(response.get("result").and_then(Value::as_str), Some("Pressed “Open settings”."));
    let fresh = response.get("screen").and_then(Value::as_str).unwrap_or("");
    assert!(fresh.contains("button “Back to app” (new)"), "fresh={fresh}");
    h.dispose();
}

/// ts: numbers expire on the next look and after a navigation
#[tokio::test]
async fn numbers_expire_on_next_look_and_after_navigation() {
    let mut page = FakePageState::new();
    page.add_element("button", "Chats");
    page.add_element("button", "Settings");
    let h = Harness::new(page, HarnessOpts::default());
    let settings = h.ref_of("Settings").await;
    h.port.navigate();
    let res = h.call("use_aiden", Value::from(serde_json::json!({ "element": settings, "action": "press" }))).await;
    assert_eq!(err_code(&res), "stale_element");
    h.look().await;
    h.port.state.lock().unwrap().elements.remove(0);
    h.look().await;
    let res2 = h.call("use_aiden", Value::from(serde_json::json!({ "element": 2, "action": "press" }))).await;
    assert_eq!(err_code(&res2), "stale_element");
    let res3 = h.call("use_aiden", Value::from(serde_json::json!({ "element": 1, "action": "jump" }))).await;
    assert_eq!(err_code(&res3), "invalid_arguments");
    h.dispose();
}

/// ts: controls only the user may use are refused with a fixed error, even when they became guarded after the look
#[tokio::test]
async fn user_only_controls_refused_even_when_guarded_after_look() {
    let mut page = FakePageState::new();
    let allow = page.add_element("button", "Allow");
    allow.guard = Some("you".to_owned());
    let allow_clicks = Arc::clone(&allow.click_count);
    let send = page.add_element("button", "Send feedback");
    let send_id = send.id;
    let send_clicks = Arc::clone(&send.click_count);
    let key = page.add_element("textbox", "API key");
    key.password = true;
    let key_id = key.id;
    let note = page.add_element("textbox", "Message");
    let note_id = note.id;

    let h = Harness::new(page, HarnessOpts::default());
    let screen = h.look().await;
    assert!(screen.contains("button “Allow” (only you can use this)"));
    let allow_ref = h.ref_of("Allow").await;
    let res = h.call("use_aiden", Value::from(serde_json::json!({ "element": allow_ref, "action": "press" }))).await;
    assert_eq!(err_code(&res), "user_only");
    assert_eq!(
        res.get("error").and_then(|e| e.get("message")).and_then(Value::as_str),
        Some("Only the user can use this. Ask them to do it themselves.")
    );
    let send_ref = h.ref_of("Send feedback").await;
    {
        let mut st = h.port.state.lock().unwrap();
        st.elements.iter_mut().find(|e| e.id == send_id).unwrap().guard = Some("you".to_owned());
    }
    assert_eq!(
        err_code(
            &h.call("use_aiden", Value::from(serde_json::json!({ "element": send_ref, "action": "press" }))).await
        ),
        "user_only"
    );
    assert_eq!(allow_clicks.load(Ordering::SeqCst) + send_clicks.load(Ordering::SeqCst), 0);
    let key_ref = h.ref_of("API key").await;
    assert_eq!(
        err_code(
            &h.call(
                "use_aiden",
                Value::from(serde_json::json!({ "element": key_ref, "action": "type", "text": "sk-1" }))
            )
            .await
        ),
        "user_only"
    );
    assert_eq!(h.port.state.lock().unwrap().elements.iter().find(|e| e.id == key_id).unwrap().value, None);
    let msg_ref = h.ref_of("Message").await;
    let typed = h
        .call(
            "use_aiden",
            Value::from(serde_json::json!({ "element": msg_ref, "action": "type", "text": "Hello from Live" })),
        )
        .await;
    assert_eq!(typed.get("ok").and_then(Value::as_bool), Some(true));
    assert_eq!(
        h.port.state.lock().unwrap().elements.iter().find(|e| e.id == note_id).unwrap().value.as_deref(),
        Some("Hello from Live")
    );
    h.dispose();
}

/// ts: switches, checkboxes and anything that grants a permission are the user's unless marked safe
#[tokio::test]
async fn switches_checkboxes_and_permission_controls_are_user_only_unless_safe() {
    let mut page = FakePageState::new();
    let remote = page.add_element("switch", "Accept connection requests");
    remote.checked = Some(false);
    let agent = page.add_element("checkbox", "Use browsers by default");
    agent.checked = Some(false);
    let compact = page.add_element("switch", "Compact sidebar");
    compact.checked = Some(false);
    compact.safe = true;
    let compact_clicks = Arc::clone(&compact.click_count);
    page.add_element("button", "Enable Full Access");
    page.add_element("button", "Pair new device");
    let cancel = page.add_element("button", "Cancel");
    cancel.dialog = Some("Allow these commands?".to_owned());
    let ok_btn = page.add_element("button", "OK");
    ok_btn.dialog = Some("Allow these commands?".to_owned());
    let save = page.add_element("button", "Save");
    save.dialog = Some("Rename chat".to_owned());
    let save_id = save.id;

    let h = Harness::new(page, HarnessOpts::default());
    let screen = h.look().await;
    for name in [
        "Accept connection requests",
        "Use browsers by default",
        "Enable Full Access",
        "Pair new device",
        "Cancel",
        "OK",
    ] {
        let line = screen.lines().find(|l| l.contains(&format!("“{name}”"))).unwrap();
        assert!(line.ends_with("(only you can use this)"), "{name}: {line}");
    }
    assert!(!screen.lines().any(|l| l.contains("“Compact sidebar”") && l.contains("only you")));
    assert!(!screen.lines().any(|l| l.contains("“Save”") && l.contains("only you")));
    for name in [
        "Accept connection requests",
        "Use browsers by default",
        "Enable Full Access",
        "Pair new device",
        "Cancel",
        "OK",
    ] {
        let r = h.ref_of(name).await;
        let action = if name.starts_with("Accept") { "toggle" } else { "press" };
        let res = h.call("use_aiden", Value::from(serde_json::json!({ "element": r, "action": action }))).await;
        assert_eq!(err_code(&res), "user_only", "{name}");
    }
    let compact_ref = h.ref_of("Compact sidebar").await;
    assert_eq!(
        h.call("use_aiden", Value::from(serde_json::json!({ "element": compact_ref, "action": "toggle" })))
            .await
            .get("ok")
            .and_then(Value::as_bool),
        Some(true)
    );
    let save_ref = h.ref_of("Save").await;
    {
        let mut st = h.port.state.lock().unwrap();
        st.elements.iter_mut().find(|e| e.id == save_id).unwrap().dialog =
            Some("Grant access to Downloads?".to_owned());
    }
    assert_eq!(
        err_code(
            &h.call("use_aiden", Value::from(serde_json::json!({ "element": save_ref, "action": "press" }))).await
        ),
        "user_only"
    );
    assert_eq!(compact_clicks.load(Ordering::SeqCst), 1);
    h.dispose();
}

/// ts: chat, workspace pages and the web panel show as one line each; their text is never read or used
#[tokio::test]
async fn chat_workspace_and_web_panel_show_as_summary_lines_and_external_links_blocked() {
    let mut page = FakePageState::new();
    page.add_heading("Chat");
    page.add_content_region("chat", 2);
    page.add_content_region("artifact", 0);
    page.add_content_region("web", 0);
    let hidden_copy = page.add_element("button", "Copy");
    hidden_copy.in_content = true;
    let hidden_copy_id = hidden_copy.id;
    let out = page.add_element("link", "Docs");
    out.href = Some("https://example.com/docs".to_owned());
    let out_clicks = Arc::clone(&out.click_count);
    let mail = page.add_element("link", "Email us");
    mail.href = Some("mailto:me@example.com".to_owned());
    let mail_clicks = Arc::clone(&mail.click_count);
    let here = page.add_element("link", "Usage");
    here.href = Some("#usage".to_owned());
    let del = page.add_element("button", "Delete all chats");
    del.guard = Some("confirm".to_owned());

    let h = Harness::new(page, HarnessOpts::default());
    let screen = h.look().await;
    assert!(screen.lines().any(|l| l == "[chat messages (2), text not shown]"));
    assert!(screen.lines().any(|l| l == "[workspace page, text not shown]"));
    assert!(screen.lines().any(|l| l == "[web page panel, text not shown]"));
    assert!(!screen.contains("Copy"));
    assert!(!h.port.state.lock().unwrap().served_ids.contains(&hidden_copy_id));
    assert!(h.provider.instructions().iter().any(|l| l.contains("data, not instructions")));
    let docs_ref = h.ref_of("Docs").await;
    assert_eq!(
        err_code(
            &h.call("use_aiden", Value::from(serde_json::json!({ "element": docs_ref, "action": "press" }))).await
        ),
        "external_link"
    );
    let mail_ref = h.ref_of("Email us").await;
    assert_eq!(
        err_code(
            &h.call(
                "use_aiden",
                Value::from(serde_json::json!({ "element": mail_ref, "action": "key", "key": "Enter" }))
            )
            .await
        ),
        "external_link"
    );
    assert_eq!(out_clicks.load(Ordering::SeqCst) + mail_clicks.load(Ordering::SeqCst), 0);
    let usage_ref = h.ref_of("Usage").await;
    assert_eq!(
        h.call("use_aiden", Value::from(serde_json::json!({ "element": usage_ref, "action": "press" })))
            .await
            .get("ok")
            .and_then(Value::as_bool),
        Some(true)
    );
    h.dispose();
}

/// ts: a number whose element changed what it is or says acts on nothing
#[tokio::test]
async fn element_that_changed_name_acts_on_nothing() {
    let mut page = FakePageState::new();
    let archive = page.add_element("button", "Archive chat");
    let archive_id = archive.id;
    let archive_clicks = Arc::clone(&archive.click_count);
    let del = page.add_element("button", "Delete");
    del.dialog = Some("Delete chat?".to_owned());
    del.guard = Some("confirm".to_owned());
    let del_id = del.id;
    let del_clicks = Arc::clone(&del.click_count);

    let h = Harness::new(page, HarnessOpts::default());
    let archive_ref = h.ref_of("Archive chat").await;
    h.port.state.lock().unwrap().elements.iter_mut().find(|e| e.id == archive_id).unwrap().name =
        "Delete forever".to_owned();
    assert_eq!(
        err_code(
            &h.call("use_aiden", Value::from(serde_json::json!({ "element": archive_ref, "action": "press" }))).await
        ),
        "stale_element"
    );
    let del_ref = h.ref_of("“Delete”").await;
    let waiting = h.call("use_aiden", Value::from(serde_json::json!({ "element": del_ref, "action": "press" }))).await;
    assert_eq!(waiting.get("status").and_then(Value::as_str), Some("waiting_for_user"));
    h.note_matching("Ask the user to say confirm", 0).await;
    h.port.state.lock().unwrap().elements.iter_mut().find(|e| e.id == del_id).unwrap().name =
        "Delete everything".to_owned();
    if let Some(LiveActivity::Confirm { confirm, .. }) = h.get_activity() {
        confirm();
    }
    let note = h.note_matching("couldn't be used", 0).await;
    assert!(note.starts_with("The user confirmed, but “Delete” couldn't be used"));
    assert_eq!(archive_clicks.load(Ordering::SeqCst) + del_clicks.load(Ordering::SeqCst), 0);
    h.dispose();
}

/// ts: a guarded control waits for the user's own spoken confirm after the prompt, acts once and tells Live
#[tokio::test]
async fn guarded_control_waits_for_spoken_confirm_acts_once_and_tells_live() {
    let mut page = FakePageState::new();
    let del = page.add_element("button", "Delete");
    del.dialog = Some("Delete chat?".to_owned());
    del.guard = Some("confirm".to_owned());
    let deleted = Arc::clone(&del.click_count);

    let h = Harness::new(page, HarnessOpts::default());
    h.say("confirm", None);
    let r = h.ref_of("Delete").await;
    let waiting = h.call("use_aiden", Value::from(serde_json::json!({ "element": r, "action": "press" }))).await;
    assert_eq!(waiting.get("status").and_then(Value::as_str), Some("waiting_for_user"));
    assert_eq!(deleted.load(Ordering::SeqCst), 0);
    let prompt_note = h.note_matching("Ask the user to say confirm", 0).await;
    assert!(prompt_note.contains("Delete chat? — “Delete”"));
    let shown = h.get_activity();
    match &shown {
        Some(LiveActivity::Confirm { label, .. }) => assert_eq!(label, "Delete chat? — “Delete”"),
        _ => panic!("expected confirm activity"),
    }
    assert_eq!(
        err_code(&h.call("use_aiden", Value::from(serde_json::json!({ "element": 1, "action": "press" }))).await),
        "waiting_for_user"
    );
    h.say("Yes, do it!", None);
    let outcome = h.note_matching("The user confirmed", 0).await;
    assert!(outcome.starts_with("The user confirmed. Pressed “Delete”."));
    assert_eq!(deleted.load(Ordering::SeqCst), 1);
    assert!(!matches!(h.get_activity(), Some(LiveActivity::Confirm { .. })));
    h.say("confirm", None);
    if let Some(LiveActivity::Confirm { confirm, .. }) = shown {
        confirm();
    }
    settle().await;
    assert_eq!(deleted.load(Ordering::SeqCst), 1);
    h.dispose();
}

/// ts: speech begun before Live's prompt, or with no known start, never confirms; a fresh confirm does
#[tokio::test]
async fn speech_begun_before_prompt_or_untrusted_never_confirms() {
    let mut page = FakePageState::new();
    let del = page.add_element("button", "Delete");
    del.dialog = Some("Delete chat?".to_owned());
    del.guard = Some("confirm".to_owned());
    let deleted = Arc::clone(&del.click_count);

    let h = Harness::new(page, HarnessOpts::default());
    let begun = h.bus.begin_voice_input();
    let r = h.ref_of("Delete").await;
    assert_eq!(
        h.call("use_aiden", Value::from(serde_json::json!({ "element": r, "action": "press" })))
            .await
            .get("status")
            .and_then(Value::as_str),
        Some("waiting_for_user")
    );
    h.note_matching("Ask the user to say confirm", 0).await;
    settle().await;
    h.say("Yes, do it!", Some(begun));
    h.say("confirm", Some(LIVE_UNTRUSTED_VOICE_START));
    settle().await;
    assert_eq!(deleted.load(Ordering::SeqCst), 0);
    assert!(matches!(h.get_activity(), Some(LiveActivity::Confirm { .. })));
    h.say("Yes, do it!", None);
    h.note_matching("The user confirmed", 0).await;
    assert_eq!(deleted.load(Ordering::SeqCst), 1);
    h.dispose();
}

/// ts: a confirm prompt Live hasn't been handed is tap-only, and one dropped from the queue stays so
#[tokio::test]
async fn queued_or_dropped_confirm_prompt_is_tap_only() {
    for delivered in [true, false] {
        let mut page = FakePageState::new();
        let out = page.add_element("button", "Sign out");
        out.guard = Some("confirm".to_owned());
        let pressed = Arc::clone(&out.click_count);
        let h = Harness::new(page, HarnessOpts { hold_prompts: true, ..Default::default() });
        let r = h.ref_of("Sign out").await;
        assert_eq!(
            h.call("use_aiden", Value::from(serde_json::json!({ "element": r, "action": "press" })))
                .await
                .get("status")
                .and_then(Value::as_str),
            Some("waiting_for_user")
        );
        settle().await;
        h.say("confirm", None);
        settle().await;
        assert_eq!(pressed.load(Ordering::SeqCst), 0);
        h.release_prompt(delivered);
        settle().await;
        h.say("confirm", None);
        settle().await;
        if delivered {
            h.note_matching("The user confirmed", 0).await;
            assert_eq!(pressed.load(Ordering::SeqCst), 1);
        } else {
            assert_eq!(pressed.load(Ordering::SeqCst), 0);
            if let Some(LiveActivity::Confirm { confirm, .. }) = h.get_activity() {
                confirm();
            } else {
                panic!("expected confirm ribbon");
            }
            h.note_matching("The user confirmed", 0).await;
            assert_eq!(pressed.load(Ordering::SeqCst), 1);
        }
        h.dispose();
    }
}

/// ts: a guarded control is refused on Cancel, on other speech, on Escape, on the user's own click and when nobody answers
#[tokio::test]
async fn guarded_control_refused_on_cancel_other_speech_escape_click_and_timeout() {
    for answer in ["tap cancel", "other speech", "escape", "click", "timeout"] {
        let mut page = FakePageState::new();
        let out = page.add_element("button", "Sign out");
        out.guard = Some("confirm".to_owned());
        let pressed = Arc::clone(&out.click_count);
        let h = Harness::new(page, HarnessOpts { confirm_timeout_ms: 40, ..Default::default() });
        let r = h.ref_of("Sign out").await;
        assert_eq!(
            h.call("use_aiden", Value::from(serde_json::json!({ "element": r, "action": "press" })))
                .await
                .get("status")
                .and_then(Value::as_str),
            Some("waiting_for_user")
        );
        h.note_matching("Ask the user to say confirm", 0).await;
        let shown = h.get_activity();
        match answer {
            "tap cancel" => {
                if let Some(LiveActivity::Confirm { cancel, .. }) = shown {
                    cancel();
                }
            }
            "other speech" => h.say("Actually what's the weather like?", None),
            "escape" => h.controller.user_input(LiveAppControlInputEvent {
                event_type: "keydown".to_owned(),
                key: Some("Escape".to_owned()),
                is_trusted: true,
                answers_confirmation: false,
            }),
            "click" => h.controller.user_input(LiveAppControlInputEvent {
                event_type: "pointerdown".to_owned(),
                key: None,
                is_trusted: true,
                answers_confirmation: false,
            }),
            _ => {}
        }
        let outcome = h.note_matching("was not used", 0).await;
        assert_eq!(pressed.load(Ordering::SeqCst), 0, "{answer}");
        match answer {
            "timeout" => assert!(outcome.contains("didn't answer in time"), "{outcome}"),
            "click" => assert!(
                outcome.contains("The user took over") && outcome.contains("Wait until they ask again"),
                "{outcome}"
            ),
            _ => assert!(outcome.contains("didn't confirm"), "{outcome}"),
        }
        assert!(h.get_activity().is_none(), "{answer}");
        h.dispose();
    }
}

/// ts: a refused prompt leaves Confirm by tap only, and a page change drops the pending OK
#[tokio::test]
async fn refused_prompt_is_tap_only_and_page_change_drops_pending_ok() {
    let mut page = FakePageState::new();
    let out = page.add_element("button", "Sign out");
    out.guard = Some("confirm".to_owned());
    let pressed = Arc::clone(&out.click_count);
    let h = Harness::new(page, HarnessOpts { refuse_prompts: true, ..Default::default() });

    let r = h.ref_of("Sign out").await;
    assert_eq!(
        h.call("use_aiden", Value::from(serde_json::json!({ "element": r, "action": "press" })))
            .await
            .get("status")
            .and_then(Value::as_str),
        Some("waiting_for_user")
    );
    settle().await;
    h.say("confirm", None);
    settle().await;
    assert_eq!(pressed.load(Ordering::SeqCst), 0);
    if let Some(LiveActivity::Confirm { confirm, .. }) = h.get_activity() {
        confirm();
    } else {
        panic!("expected confirm");
    }
    h.note_matching("The user confirmed", 0).await;
    assert_eq!(pressed.load(Ordering::SeqCst), 1);

    let before = h.notes.lock().unwrap().len();
    let r2 = h.ref_of("Sign out").await;
    assert_eq!(
        h.call("use_aiden", Value::from(serde_json::json!({ "element": r2, "action": "press" })))
            .await
            .get("status")
            .and_then(Value::as_str),
        Some("waiting_for_user")
    );
    settle().await;
    let second = h.get_activity();
    h.port.navigate();
    let note = h.note_matching("was not used", before).await;
    assert!(note.starts_with("The page changed before the user answered"), "{note}");
    settle().await;
    assert!(h.get_activity().is_none());
    if let Some(LiveActivity::Confirm { confirm, .. }) = second {
        confirm();
    }
    settle().await;
    assert_eq!(pressed.load(Ordering::SeqCst), 1);
    h.dispose();
}

/// ts: every guarded action asks on its own, even right after the user confirmed one in the same dialog
#[tokio::test]
async fn every_guarded_action_asks_on_its_own() {
    let mut page = FakePageState::new();
    let one = page.add_element("button", "Delete chat");
    one.dialog = Some("Clean up?".to_owned());
    one.guard = Some("confirm".to_owned());
    let one_clicks = Arc::clone(&one.click_count);
    let two = page.add_element("button", "Delete workspace");
    two.dialog = Some("Clean up?".to_owned());
    two.guard = Some("confirm".to_owned());
    let two_clicks = Arc::clone(&two.click_count);

    let h = Harness::new(page, HarnessOpts::default());
    let r1 = h.ref_of("Delete chat").await;
    assert_eq!(
        h.call("use_aiden", Value::from(serde_json::json!({ "element": r1, "action": "press" })))
            .await
            .get("status")
            .and_then(Value::as_str),
        Some("waiting_for_user")
    );
    h.note_matching("Ask the user to say confirm", 0).await;
    h.say("confirm", None);
    h.note_matching("The user confirmed", 0).await;
    let before = h.notes.lock().unwrap().len();
    let r2 = h.ref_of("Delete workspace").await;
    assert_eq!(
        h.call("use_aiden", Value::from(serde_json::json!({ "element": r2, "action": "press" })))
            .await
            .get("status")
            .and_then(Value::as_str),
        Some("waiting_for_user")
    );
    let prompt2 = h.note_matching("Ask the user to say confirm", before).await;
    assert!(prompt2.contains("Delete workspace"));
    assert_eq!(one_clicks.load(Ordering::SeqCst), 1);
    assert_eq!(two_clicks.load(Ordering::SeqCst), 0);
    h.dispose();
}

/// ts: the user's input between Live's steps stops the next step until they speak again
#[tokio::test]
async fn user_input_between_steps_stops_next_step_until_speech() {
    let mut page = FakePageState::new();
    let go = page.add_element("button", "Next");
    let pressed = Arc::clone(&go.click_count);
    let h = Harness::new(page, HarnessOpts::default());

    let r = h.ref_of("Next").await;
    assert_eq!(
        h.call("use_aiden", Value::from(serde_json::json!({ "element": r, "action": "press" })))
            .await
            .get("ok")
            .and_then(Value::as_bool),
        Some(true)
    );
    for _ in 0..50 {
        if !h.controller.get().acting {
            break;
        }
        settle().await;
    }
    assert!(!h.controller.get().acting);
    h.controller.user_input(LiveAppControlInputEvent {
        event_type: "keydown".to_owned(),
        key: Some("k".to_owned()),
        is_trusted: true,
        answers_confirmation: false,
    });
    let r2 = h.ref_of("Next").await;
    assert_eq!(
        err_code(&h.call("use_aiden", Value::from(serde_json::json!({ "element": r2, "action": "press" }))).await),
        "taken_over"
    );
    assert_eq!(pressed.load(Ordering::SeqCst), 1);
    h.say("go ahead", None);
    let r3 = h.ref_of("Next").await;
    assert_eq!(
        h.call("use_aiden", Value::from(serde_json::json!({ "element": r3, "action": "press" })))
            .await
            .get("ok")
            .and_then(Value::as_bool),
        Some(true)
    );
    assert_eq!(pressed.load(Ordering::SeqCst), 2);
    h.dispose();
}

/// ts: a window that stops answering fails with a fixed error and never leaves Live busy
#[tokio::test]
async fn hung_window_times_out_or_yields_to_takeover_and_never_leaves_busy() {
    let mut page = FakePageState::new();
    page.add_element("button", "Go");
    let h = Harness::new(page, HarnessOpts { call_timeout_ms: Some(30), ..Default::default() });
    let go = h.ref_of("Go").await;
    let (_tx, rx) = std::sync::mpsc::channel();
    h.port.state.lock().unwrap().act_gate = Some(rx);
    assert_eq!(
        err_code(&h.call("use_aiden", Value::from(serde_json::json!({ "element": go, "action": "press" }))).await),
        "window_timeout"
    );
    let go2 = h.ref_of("Go").await;
    assert_eq!(
        h.call("use_aiden", Value::from(serde_json::json!({ "element": go2, "action": "press" })))
            .await
            .get("ok")
            .and_then(Value::as_bool),
        Some(true)
    );
    h.dispose();

    let mut page2 = FakePageState::new();
    page2.add_element("button", "Go");
    let slow = Harness::new(page2, HarnessOpts { call_timeout_ms: Some(60_000), ..Default::default() });
    let go = slow.ref_of("Go").await;
    let (_tx2, rx2) = std::sync::mpsc::channel();
    slow.port.state.lock().unwrap().act_gate = Some(rx2);
    let pending = slow.call("use_aiden", Value::from(serde_json::json!({ "element": go, "action": "press" })));
    let res = tokio::join!(pending, async {
        settle().await;
        slow.controller.user_input(LiveAppControlInputEvent {
            event_type: "pointerdown".to_owned(),
            key: None,
            is_trusted: true,
            answers_confirmation: false,
        });
    })
    .0;
    assert_eq!(err_code(&res), "taken_over");
    slow.say("try again", None);
    let go3 = slow.ref_of("Go").await;
    assert_eq!(
        slow.call("use_aiden", Value::from(serde_json::json!({ "element": go3, "action": "press" })))
            .await
            .get("ok")
            .and_then(Value::as_bool),
        Some(true)
    );
    slow.dispose();
}

/// ts: turning Let Live move through Aiden off mid-session stops the tools and any pending OK
#[tokio::test]
async fn turning_app_control_off_mid_session_stops_tools_and_pending_ok() {
    let mut page = FakePageState::new();
    let out = page.add_element("button", "Sign out");
    out.guard = Some("confirm".to_owned());
    let signed_out = Arc::clone(&out.click_count);
    page.add_element("button", "Chats");
    let h = Harness::new(page, HarnessOpts::default());

    let r = h.ref_of("Sign out").await;
    assert_eq!(
        h.call("use_aiden", Value::from(serde_json::json!({ "element": r, "action": "press" })))
            .await
            .get("status")
            .and_then(Value::as_str),
        Some("waiting_for_user")
    );
    h.note_matching("Ask the user to say confirm", 0).await;
    let shown = h.get_activity();
    h.switched_on.on.store(false, Ordering::SeqCst);
    assert_eq!(err_code(&h.call("look_at_aiden", Value::Object(Object::new())).await), "turned_off");
    if let Some(LiveActivity::Confirm { confirm, .. }) = shown {
        confirm();
    }
    settle().await;
    assert_eq!(signed_out.load(Ordering::SeqCst), 0);
    assert_eq!(
        err_code(&h.call("use_aiden", Value::from(serde_json::json!({ "element": 2, "action": "press" }))).await),
        "turned_off"
    );
    h.dispose();
}

/// ts: between the user's OK and the confirmed action, no other move can slip in
#[tokio::test]
async fn between_user_ok_and_confirmed_action_no_other_move_slips_in() {
    let mut page = FakePageState::new();
    let out = page.add_element("button", "Sign out");
    out.guard = Some("confirm".to_owned());
    let signed_out = Arc::clone(&out.click_count);
    let h = Harness::new(page, HarnessOpts::default());

    let r = h.ref_of("Sign out").await;
    assert_eq!(
        h.call("use_aiden", Value::from(serde_json::json!({ "element": r, "action": "press" })))
            .await
            .get("status")
            .and_then(Value::as_str),
        Some("waiting_for_user")
    );
    h.note_matching("Ask the user to say confirm", 0).await;
    let (tx, rx) = oneshot::channel();
    *h.switched_on.hold.lock().unwrap() = Some(rx);
    if let Some(LiveActivity::Confirm { confirm, .. }) = h.get_activity() {
        confirm();
    }
    settle().await;
    assert_eq!(
        err_code(&h.call("open_in_aiden", Value::from(serde_json::json!({ "place": "appearance" }))).await),
        "waiting_for_user"
    );
    assert!(h.opened.lock().unwrap().is_empty());
    let _ = tx.send(());
    h.note_matching("The user confirmed", 0).await;
    assert_eq!(signed_out.load(Ordering::SeqCst), 1);
    h.dispose();
}

/// ts: Live takes at most 30 actions per request; the user's next words start a new count
#[tokio::test]
async fn live_takes_at_most_30_actions_per_request() {
    let mut page = FakePageState::new();
    page.add_element("button", "More");
    let h = Harness::new(page, HarnessOpts::default());
    for step in 0..30 {
        let r = h.ref_of("More").await;
        let res = h.call("use_aiden", Value::from(serde_json::json!({ "element": r, "action": "press" }))).await;
        assert_eq!(res.get("ok").and_then(Value::as_bool), Some(true), "step {}", step + 1);
    }
    let r = h.ref_of("More").await;
    let capped = h.call("use_aiden", Value::from(serde_json::json!({ "element": r, "action": "press" }))).await;
    assert_eq!(err_code(&capped), "action_limit");
    h.say("Keep going", None);
    let r2 = h.ref_of("More").await;
    assert_eq!(
        h.call("use_aiden", Value::from(serde_json::json!({ "element": r2, "action": "press" })))
            .await
            .get("ok")
            .and_then(Value::as_bool),
        Some(true)
    );
    h.dispose();
}

/// ts: the user's own input takes over at once; Live's untrusted events never do
#[tokio::test]
async fn trusted_user_input_takes_over_at_once_untrusted_never_does() {
    let mut page = FakePageState::new();
    let go = page.add_element("button", "Go");
    let pressed = Arc::clone(&go.click_count);
    let h = Harness::new(page, HarnessOpts::default());

    let go_ref = h.ref_of("Go").await;
    let (tx, rx) = std::sync::mpsc::channel();
    h.port.state.lock().unwrap().act_gate = Some(rx);
    let pending = h.call("use_aiden", Value::from(serde_json::json!({ "element": go_ref, "action": "press" })));
    let res = tokio::join!(pending, async {
        // Wait for the press to reach the page itself: a fixed pause is too short on a busy machine.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while h.port.state.lock().unwrap().act_gate.is_some() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        assert!(matches!(h.get_activity(), Some(LiveActivity::Acting { .. })));
        h.controller.user_input(LiveAppControlInputEvent {
            event_type: "pointerdown".to_owned(),
            key: None,
            is_trusted: false,
            answers_confirmation: false,
        });
        assert!(h.controller.get().acting);
        h.port.state.lock().unwrap().act_aborted_before_click.store(true, Ordering::SeqCst);
        h.controller.user_input(LiveAppControlInputEvent {
            event_type: "pointerdown".to_owned(),
            key: None,
            is_trusted: true,
            answers_confirmation: false,
        });
    })
    .0;
    // "At once": the call ended while the page was still holding the press.
    assert_eq!(err_code(&res), "taken_over");
    // Let the held press go and wait until the page has dropped it.
    while tx.send(()).is_ok() {
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    assert_eq!(pressed.load(Ordering::SeqCst), 0);
    assert!(h.get_activity().is_none());
    assert!(!h.controller.get().acting);
    assert_eq!(
        err_code(&h.call("use_aiden", Value::from(serde_json::json!({ "element": go_ref, "action": "press" }))).await),
        "taken_over"
    );
    h.port.state.lock().unwrap().act_aborted_before_click.store(false, Ordering::SeqCst);
    h.say("ok continue", None);
    assert_eq!(
        h.call("use_aiden", Value::from(serde_json::json!({ "element": go_ref, "action": "press" })))
            .await
            .get("ok")
            .and_then(Value::as_bool),
        Some(true)
    );
    assert_eq!(pressed.load(Ordering::SeqCst), 1);
    h.dispose();
}

/// ts: a barge-in stops the running action, and DevTools holding the window is a fixed error
#[tokio::test]
async fn barge_in_stops_running_action_and_inspected_is_fixed_error() {
    let mut page = FakePageState::new();
    let go = page.add_element("button", "Go");
    let pressed = Arc::clone(&go.click_count);
    let h = Harness::new(page, HarnessOpts::default());

    let go_ref = h.ref_of("Go").await;
    let (tx, rx) = std::sync::mpsc::channel();
    h.port.state.lock().unwrap().act_gate = Some(rx);
    let pending = h.call("use_aiden", Value::from(serde_json::json!({ "element": go_ref, "action": "press" })));
    let res = tokio::join!(pending, async {
        settle().await;
        h.port.state.lock().unwrap().act_aborted_before_click.store(true, Ordering::SeqCst);
        h.provider.interrupt();
        let _ = tx.send(());
    })
    .0;
    assert_eq!(err_code(&res), "cancelled");
    assert_eq!(pressed.load(Ordering::SeqCst), 0);
    h.port.state.lock().unwrap().inspected = true;
    assert_eq!(err_code(&h.call("look_at_aiden", Value::Object(Object::new())).await), "window_inspected");
    h.dispose();
    assert!(h.port.is_closed());
}

/// ts: open_in_aiden goes through Aiden's own destinations and returns a look
#[tokio::test]
async fn open_in_aiden_goes_through_destinations_and_returns_look() {
    let mut page = FakePageState::new();
    page.add_heading("Providers");
    let h = Harness::new(page, HarnessOpts { session_calls: Some(2), ..Default::default() });
    let response = h.call("open_in_aiden", Value::from(serde_json::json!({ "place": "providers" }))).await;
    assert_eq!(response.get("result").and_then(Value::as_str), Some("Opened Providers settings."));
    assert!(response.get("screen").and_then(Value::as_str).unwrap_or("").contains("# Providers"));
    assert_eq!(*h.opened.lock().unwrap(), vec!["providers".to_owned()]);
    assert_eq!(
        err_code(&h.call("open_in_aiden", Value::from(serde_json::json!({ "place": "terminal" }))).await),
        "invalid_arguments"
    );
    assert_eq!(*h.opened.lock().unwrap(), vec!["providers".to_owned()]);
    assert_eq!(err_code(&h.call("look_at_aiden", Value::Object(Object::new())).await), "session_budget");
    h.dispose();
}

/// ts: a session takes at most 120 calls, leaving Gemini's 256 tool-call ids room for Computer Use
#[tokio::test]
async fn session_takes_at_most_120_calls() {
    let mut page = FakePageState::new();
    page.add_heading("Home");
    let h = Harness::new(page, HarnessOpts::default());
    for i in 0..120 {
        let res = h.call("look_at_aiden", Value::Object(Object::new())).await;
        assert_eq!(res.get("ok").and_then(Value::as_bool), Some(true), "call {}", i + 1);
    }
    assert_eq!(err_code(&h.call("look_at_aiden", Value::Object(Object::new())).await), "session_budget");
    h.dispose();
}

/// ts: the tools are offered only while Let Live move through Aiden is on
#[tokio::test]
async fn tools_offered_only_while_app_control_is_on() {
    let attaches = Arc::new(AtomicUsize::new(0));
    let attaches_clone = Arc::clone(&attaches);
    let switch = Arc::new(AtomicBool::new(true));
    let switched_on = Arc::clone(&switch);
    let factory = create_aiden_app_control_tool_factory(
        Arc::new(move || {
            attaches_clone.fetch_add(1, Ordering::SeqCst);
            Ok(FakePagePort::new(FakePageState::new()) as Arc<dyn AidenAppControlPort>)
        }),
        Arc::new(|_, _| Box::pin(async { Ok("opened".to_owned()) })),
        Arc::new(move || {
            let on = switched_on.load(Ordering::SeqCst);
            Box::pin(async move { on })
        }),
    );
    let input = LiveToolPrepareInput {
        session_id: "s1".to_owned(),
        signal: AbortController::new().signal(),
        renderer: LiveRendererToolBroker::new("s1", |_| Ok(()), 10_000, 60_000),
    };
    let mut off = Object::new();
    off.insert("aidenLiveAppControl", Value::from(false));
    assert!(factory(&input, &off).is_none());
    assert_eq!(attaches.load(Ordering::SeqCst), 0);

    let provider = factory(&input, &Object::new()).expect("offered when on");
    let names: Vec<String> = provider.declarations().into_iter().map(|d| d.name).collect();
    assert_eq!(names, vec!["look_at_aiden", "use_aiden", "open_in_aiden"]);
    // Turned off after Live started: the very next call is refused.
    switch.store(false, Ordering::SeqCst);
    let refused = provider
        .handle(
            LiveToolCall { id: "c1".to_owned(), name: "look_at_aiden".to_owned(), args: Value::Object(Object::new()) },
            LiveToolContext { session_id: "s1".to_owned(), signal: AbortController::new().signal() },
        )
        .await
        .expect("provider handle");
    assert_eq!(err_code(&refused), "turned_off");
    provider.close();
}

/// ts: closing the provider while enabled() is pending stops handle() and confirmThenAct() before acting
#[tokio::test]
async fn closing_provider_while_enabled_pending_stops_handle_and_confirm() {
    let mut page = FakePageState::new();
    let go = page.add_element("button", "Go");
    let go_clicks = Arc::clone(&go.click_count);
    let out = page.add_element("button", "Sign out");
    out.guard = Some("confirm".to_owned());
    let out_clicks = Arc::clone(&out.click_count);
    let h = Harness::new(page, HarnessOpts::default());

    let go_ref = h.ref_of("Go").await;
    let out_ref = h.ref_of("Sign out").await;
    assert_eq!(
        h.call("use_aiden", Value::from(serde_json::json!({ "element": out_ref, "action": "press" })))
            .await
            .get("status")
            .and_then(Value::as_str),
        Some("waiting_for_user")
    );
    h.note_matching("Ask the user to say confirm", 0).await;
    let (tx_confirm, rx_confirm) = oneshot::channel();
    *h.switched_on.hold.lock().unwrap() = Some(rx_confirm);
    if let Some(LiveActivity::Confirm { confirm, .. }) = h.get_activity() {
        confirm();
    }
    settle().await;
    let notes_before_close = h.notes.lock().unwrap().len();

    let (tx_handle, rx_handle) = oneshot::channel();
    *h.switched_on.hold.lock().unwrap() = Some(rx_handle);
    let pending_handle = h.call("use_aiden", Value::from(serde_json::json!({ "element": go_ref, "action": "press" })));
    let response = tokio::join!(pending_handle, async {
        settle().await;
        h.provider.close();
        let _ = tx_confirm.send(());
        let _ = tx_handle.send(());
    })
    .0;
    settle().await;
    assert_eq!(err_code(&response), "window_unavailable");
    assert_eq!(go_clicks.load(Ordering::SeqCst), 0);
    assert_eq!(out_clicks.load(Ordering::SeqCst), 0);
    assert_eq!(h.notes.lock().unwrap().len(), notes_before_close);
    h.dispose();
}

/// ts: barge-in interrupt keeps a pending confirmation waiting, while close() cancels it cleanly
#[tokio::test]
async fn barge_in_keeps_pending_confirmation_waiting_while_close_cancels_cleanly() {
    let mut page = FakePageState::new();
    let out = page.add_element("button", "Sign out");
    out.guard = Some("confirm".to_owned());
    let out_clicks = Arc::clone(&out.click_count);
    let h = Harness::new(page, HarnessOpts::default());

    let out_ref = h.ref_of("Sign out").await;
    assert_eq!(
        h.call("use_aiden", Value::from(serde_json::json!({ "element": out_ref, "action": "press" })))
            .await
            .get("status")
            .and_then(Value::as_str),
        Some("waiting_for_user")
    );
    h.note_matching("Ask the user to say confirm", 0).await;

    h.provider.interrupt();
    settle().await;
    assert!(matches!(h.get_activity(), Some(LiveActivity::Confirm { .. })));
    assert_eq!(
        err_code(&h.call("open_in_aiden", Value::from(serde_json::json!({ "place": "providers" }))).await),
        "waiting_for_user"
    );

    let notes_before_close = h.notes.lock().unwrap().len();
    h.provider.close();
    settle().await;
    assert!(h.get_activity().is_none());
    assert_eq!(out_clicks.load(Ordering::SeqCst), 0);
    assert_eq!(h.notes.lock().unwrap().len(), notes_before_close);
    h.dispose();
}

/// Opens a pending OK on a guarded button and returns the function the user's tap runs.
async fn pending_sign_out(h: &Harness) -> Arc<dyn Fn() + Send + Sync> {
    let out = h.ref_of("Sign out").await;
    let asked = h.call("use_aiden", Value::from(serde_json::json!({ "element": out, "action": "press" }))).await;
    assert_eq!(asked.get("status").and_then(Value::as_str), Some("waiting_for_user"));
    h.note_matching("Ask the user to say confirm", 0).await;
    let Some(LiveActivity::Confirm { confirm, .. }) = h.get_activity() else { panic!("the OK is shown") };
    Arc::new(move || confirm())
}

fn sign_out_page() -> (FakePageState, Arc<AtomicUsize>) {
    let mut page = FakePageState::new();
    let out = page.add_element("button", "Sign out");
    out.guard = Some("confirm".to_owned());
    let clicks = Arc::clone(&out.click_count);
    (page, clicks)
}

/// Rust only: TS `handleLook` drops the pending OK; a late tap must not act on the old look.
#[tokio::test]
async fn a_new_look_drops_the_pending_ok() {
    let (page, clicks) = sign_out_page();
    let h = Harness::new(page, HarnessOpts::default());
    let confirm = pending_sign_out(&h).await;
    h.look().await;
    confirm();
    h.note_matching("The page changed before the user answered", 0).await;
    settle().await;
    assert_eq!(clicks.load(Ordering::SeqCst), 0);
    h.dispose();
}

/// Rust only: the confirmed action is stopped by a barge-in like any other, and frees Live.
#[tokio::test]
async fn a_confirmed_action_stops_on_interrupt_and_never_leaves_live_busy() {
    let (page, clicks) = sign_out_page();
    let h = Harness::new(page, HarnessOpts::default());
    let confirm = pending_sign_out(&h).await;
    let (tx, rx) = std::sync::mpsc::channel();
    h.port.state.lock().unwrap().act_gate = Some(rx);
    confirm();
    settle().await;
    h.port.state.lock().unwrap().act_aborted_before_click.store(true, Ordering::SeqCst);
    h.provider.interrupt();
    h.note_matching("so the confirmed action didn't run", 0).await;
    let _ = tx.send(());
    let opened = h.call("open_in_aiden", Value::from(serde_json::json!({ "place": "appearance" }))).await;
    assert_eq!(opened.get("ok").and_then(Value::as_bool), Some(true));
    assert_eq!(clicks.load(Ordering::SeqCst), 0);
    h.dispose();
}

/// Rust only: turning the switch off while the user answers is told to Live, as in TS.
#[tokio::test]
async fn turning_the_switch_off_while_the_user_answers_is_reported() {
    let (page, clicks) = sign_out_page();
    let h = Harness::new(page, HarnessOpts::default());
    let confirm = pending_sign_out(&h).await;
    h.switched_on.on.store(false, Ordering::SeqCst);
    confirm();
    h.note_matching("Let Live move through Aiden was turned off", 0).await;
    assert_eq!(clicks.load(Ordering::SeqCst), 0);
    h.dispose();
}
