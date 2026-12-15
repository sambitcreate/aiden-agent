//! Ported from renderer/lib/live-app-control.test.ts (implementation: `renderer/lib/live-app-control.ts`)

use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::{Object, Value};
use tokio::sync::{Notify, oneshot};

use crate::live_activity::{LiveActivity, LiveActivityStore};
use crate::live_session_bus::{LiveNoteOptions, LiveRendererToolContext, LiveSessionBus};
use crate::live_voice_phrases::{LiveVoicePhraseKind, match_live_voice_phrase};
use crate::signal::AbortSignal;

/// The renderer tool name main asks for app-control steps.
pub const LIVE_APP_CONTROL_RENDERER_TOOL: &str = "aiden_app_control";
/// The app control activity source name.
pub const LIVE_APP_CONTROL_ACTIVITY_SOURCE: &str = "app-control";
/// Actions Live may take for one request.
pub const LIVE_APP_CONTROL_MAX_ACTIONS: u32 = 30;
/// How long a guarded action waits for the user's OK.
pub const LIVE_APP_CONTROL_CONFIRM_TIMEOUT_MS: u64 = 20_000;
/// Marks the ribbon's Confirm and Cancel while Live waits for an OK.
pub const LIVE_CONFIRM_ANSWER_ATTRIBUTE: &str = "data-live-confirm-answer";
/// Element attribute marking controls Live must not use alone.
pub const LIVE_GUARD_ATTRIBUTE: &str = "data-live-guard";

/// State of Live acting in the window.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LiveAppControlState {
    /// Live is acting: the outline is drawn and the ribbon offers Take over.
    pub acting: bool,
    /// Present-tense label.
    pub label: String,
}

/// Dependencies of the controller.
pub struct LiveAppControlDependencies {
    /// Session bus.
    pub bus: LiveSessionBus,
    /// Ribbon activity store.
    pub activity: Arc<Mutex<LiveActivityStore>>,
    /// Confirm timeout in milliseconds.
    pub confirm_timeout_ms: u64,
    /// Linger after main stops watching.
    pub linger_ms: u64,
    /// Max actions per request.
    pub max_actions: u32,
}

impl LiveAppControlDependencies {
    /// Builds dependencies with the production defaults.
    pub fn new(bus: LiveSessionBus, activity: Arc<Mutex<LiveActivityStore>>) -> Self {
        Self {
            bus,
            activity,
            confirm_timeout_ms: LIVE_APP_CONTROL_CONFIRM_TIMEOUT_MS,
            linger_ms: 400,
            max_actions: LIVE_APP_CONTROL_MAX_ACTIONS,
        }
    }
}

/// One user input event read by the take-over check.
#[derive(Clone, Debug, Default)]
pub struct LiveAppControlInputEvent {
    /// DOM event type.
    pub event_type: String,
    /// Trusted (real user) event.
    pub is_trusted: bool,
    /// Key for keydown.
    pub key: Option<String>,
    /// Landed on the ribbon's Confirm or Cancel.
    pub answers_confirmation: bool,
}

struct WatchSlot {
    id: u64,
    result: Arc<Mutex<Option<Value>>>,
    notify: Arc<Notify>,
}

struct Confirmation {
    id: String,
    sender: Option<oneshot::Sender<(bool, String)>>,
    voice_listener: Option<u64>,
}

struct State {
    status: LiveAppControlState,
    actions: u32,
    taken_over: bool,
    request_active: bool,
    watch: Option<WatchSlot>,
    watch_seq: u64,
    linger_token: u64,
    confirmation: Option<Confirmation>,
    confirm_seq: u64,
    voice_listener: Option<u64>,
    next_listener: u64,
    listeners: Vec<(u64, Arc<dyn Fn() + Send + Sync>)>,
}

#[derive(Clone)]
struct Shared {
    state: Arc<Mutex<State>>,
    bus: LiveSessionBus,
    activity: Arc<Mutex<LiveActivityStore>>,
}

impl Shared {
    fn finish_confirmation(&self, id: &str, confirmed: bool, reason: &str) -> bool {
        let removed = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let matches = state.confirmation.as_ref().is_some_and(|confirmation| confirmation.id == id);
            if matches {
                let mut confirmation = state.confirmation.take().unwrap_or_else(|| unreachable!());
                if let Some(listener_id) = confirmation.voice_listener.take() {
                    self.bus.remove_listener(listener_id);
                }
                Some(confirmation.sender.take())
            } else {
                None
            }
        };
        let Some(sender) = removed else { return false };
        LiveActivityStore::set_shared(&self.activity, LIVE_APP_CONTROL_ACTIVITY_SOURCE, None);
        if let Some(sender) = sender {
            drop(sender.send((confirmed, reason.to_owned())));
        }
        true
    }

    fn finish_current_confirmation(&self, confirmed: bool, reason: &str) {
        let id = {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.confirmation.as_ref().map(|confirmation| confirmation.id.clone())
        };
        if let Some(id) = id {
            self.finish_confirmation(&id, confirmed, reason);
        }
    }

    fn take_over(&self) {
        let watch = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.taken_over = true;
            state.watch.take()
        };
        if let Some(watch) = watch {
            finish_watch(&watch, Value::from(serde_json::json!({ "ok": true, "takenOver": true })));
        }
        self.set_acting(None);
    }

    fn set_acting(&self, label: Option<String>) {
        let (changed, confirmation_present) = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.linger_token += 1;
            let next = match label {
                None => LiveAppControlState::default(),
                Some(label) => LiveAppControlState { acting: true, label },
            };
            if next == state.status {
                (false, state.confirmation.is_some())
            } else {
                state.status = next;
                let listeners: Vec<Arc<dyn Fn() + Send + Sync>> =
                    state.listeners.iter().map(|(_, l)| Arc::clone(l)).collect();
                drop(state);
                for listener in listeners {
                    listener();
                }
                (true, self.state.lock().unwrap_or_else(|e| e.into_inner()).confirmation.is_some())
            }
        };
        if !changed {
            return;
        }
        let status = self.state.lock().unwrap_or_else(|e| e.into_inner()).status.clone();
        if !confirmation_present {
            let shared = self.clone();
            LiveActivityStore::set_shared(
                &self.activity,
                LIVE_APP_CONTROL_ACTIVITY_SOURCE,
                if status.acting {
                    Some(LiveActivity::Acting { label: status.label, take_over: Arc::new(move || shared.take_over()) })
                } else {
                    None
                },
            );
        }
    }
}

/// The window side of Aiden Live moving through Aiden.
pub struct LiveAppControlController {
    deps: LiveAppControlDependencies,
    state: Arc<Mutex<State>>,
    shared: Shared,
}

fn failure(code: &str, message: &str) -> Value {
    Value::from(serde_json::json!({ "ok": false, "error": { "code": code, "message": message } }))
}

fn js_slice(text: &str, max: usize) -> String {
    let mut out = String::new();
    let mut used = 0;
    for ch in text.chars() {
        let len = ch.len_utf16();
        if used + len > max {
            break;
        }
        out.push(ch);
        used += len;
    }
    out
}

const TAKE_OVER_EVENTS: &[&str] = &["keydown", "pointerdown", "mousedown", "wheel", "touchstart"];
const FOCUS_ONLY_KEYS: &[&str] = &["Tab", "Shift", "Control", "Alt", "Meta"];

impl LiveAppControlController {
    /// Creates a controller and listens for new voice inputs.
    pub fn new(deps: LiveAppControlDependencies) -> Self {
        let state = Arc::new(Mutex::new(State {
            status: LiveAppControlState::default(),
            actions: 0,
            taken_over: false,
            request_active: false,
            watch: None,
            watch_seq: 0,
            linger_token: 0,
            confirmation: None,
            confirm_seq: 0,
            voice_listener: None,
            next_listener: 0,
            listeners: Vec::new(),
        }));
        let shared = Shared { state: Arc::clone(&state), bus: deps.bus.clone(), activity: Arc::clone(&deps.activity) };
        let weak = Arc::downgrade(&state);
        let id = deps.bus.on_voice_input(move |_input| {
            if let Some(state) = weak.upgrade() {
                let mut inner = state.lock().unwrap_or_else(|e| e.into_inner());
                inner.actions = 0;
                inner.taken_over = false;
                inner.request_active = false;
            }
        });
        state.lock().unwrap_or_else(|e| e.into_inner()).voice_listener = Some(id);
        Self { deps, state, shared }
    }

    /// Current acting state.
    pub fn get(&self) -> LiveAppControlState {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).status.clone()
    }

    /// Subscribes to state changes.
    pub fn subscribe(&self, listener: impl Fn() + Send + Sync + 'static) -> u64 {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.next_listener += 1;
        let id = state.next_listener;
        state.listeners.push((id, Arc::new(listener)));
        id
    }

    /// The renderer tool main calls for every app-control step.
    pub async fn handle(&self, args: &Object, context: &LiveRendererToolContext) -> Value {
        let op = args.get("op").and_then(Value::as_str).unwrap_or("");
        let label = args.get("label").and_then(Value::as_str);
        match op {
            "admit" => self.admit(label.map(|label| js_slice(label, 120)).unwrap_or_default()),
            "watch" => self.watch_until_take_over(context.signal.clone()).await,
            "confirm" => {
                self.confirm(label.map(|label| js_slice(label, 200)).unwrap_or_default(), context.signal.clone()).await
            }
            "note" => {
                let ok = match args.get("text").and_then(Value::as_str) {
                    Some(text) => self.deps.bus.note(&js_slice(text, 2_000), None).await,
                    None => false,
                };
                Value::from(serde_json::json!({ "ok": ok }))
            }
            _ => failure("invalid", "Unknown app control step."),
        }
    }

    /// Real keyboard or mouse input in the window.
    pub fn user_input(&self, event: LiveAppControlInputEvent) {
        if !event.is_trusted || !TAKE_OVER_EVENTS.contains(&event.event_type.as_str()) {
            return;
        }
        let confirmation_present = {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.confirmation.is_some()
        };
        if confirmation_present {
            if event.answers_confirmation {
                return;
            }
            if event.event_type == "keydown"
                && let Some(key) = event.key.as_deref()
                && FOCUS_ONLY_KEYS.contains(&key)
            {
                return;
            }
            let escape = event.event_type == "keydown" && event.key.as_deref() == Some("Escape");
            self.shared.finish_current_confirmation(false, if escape { "cancelled" } else { "taken_over" });
            self.shared.take_over();
            return;
        }
        let should_take_over = {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.request_active || state.status.acting || state.watch.is_some()
        };
        if should_take_over {
            self.shared.take_over();
        }
    }

    /// Stops Live acting and hands the window back until the user speaks again.
    pub fn take_over(&self) {
        self.shared.take_over();
    }

    /// The Live session ended: drop everything.
    pub fn reset(&self) {
        let watch = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.actions = 0;
            state.taken_over = false;
            state.request_active = false;
            state.watch.take()
        };
        self.shared.finish_current_confirmation(false, "cancelled");
        if let Some(watch) = watch {
            finish_watch(&watch, Value::from(serde_json::json!({ "ok": true, "ended": true })));
        }
        self.shared.set_acting(None);
    }

    /// Drops listeners.
    pub fn dispose(&self) {
        self.reset();
        let id = self.state.lock().unwrap_or_else(|e| e.into_inner()).voice_listener.take();
        if let Some(id) = id {
            self.deps.bus.remove_listener(id);
        }
    }

    fn admit(&self, label: String) -> Value {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.taken_over {
            return failure("taken_over", "The user took over.");
        }
        let max = self.deps.max_actions;
        if state.actions >= max {
            return failure("limit", "That is the action limit for this request.");
        }
        state.actions += 1;
        state.request_active = true;
        let remaining = max - state.actions;
        drop(state);
        self.shared.set_acting(Some(if label.is_empty() { "Moving through Aiden".to_owned() } else { label }));
        Value::from(serde_json::json!({ "ok": true, "remaining": remaining }))
    }

    async fn watch_until_take_over(&self, signal: AbortSignal) -> Value {
        let (previous, slot) = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.taken_over {
                return Value::from(serde_json::json!({ "ok": true, "takenOver": true }));
            }
            let previous = state.watch.take();
            state.watch_seq += 1;
            let slot =
                WatchSlot { id: state.watch_seq, result: Arc::new(Mutex::new(None)), notify: Arc::new(Notify::new()) };
            state.watch =
                Some(WatchSlot { id: slot.id, result: Arc::clone(&slot.result), notify: Arc::clone(&slot.notify) });
            (previous, slot)
        };
        if let Some(previous) = previous {
            finish_watch(&previous, Value::from(serde_json::json!({ "ok": true, "ended": true })));
        }
        let acting = self.state.lock().unwrap_or_else(|e| e.into_inner()).status.acting;
        if !acting {
            self.shared.set_acting(Some("Moving through Aiden".to_owned()));
        }
        loop {
            if let Some(value) = slot.result.lock().unwrap_or_else(|e| e.into_inner()).take() {
                return value;
            }
            let notified = slot.notify.notified();
            if let Some(value) = slot.result.lock().unwrap_or_else(|e| e.into_inner()).take() {
                return value;
            }
            tokio::select! {
                _ = notified => {}
                _ = signal.cancelled() => {
                    let still_current = {
                        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                        if state.watch.as_ref().is_some_and(|current| current.id == slot.id) {
                            state.watch = None;
                            true
                        } else {
                            false
                        }
                    };
                    if still_current {
                        let _ = slot.result.lock().unwrap_or_else(|e| e.into_inner()).take();
                        self.linger_then_clear();
                        return Value::from(serde_json::json!({ "ok": true, "ended": true }));
                    }
                    if let Some(value) = slot.result.lock().unwrap_or_else(|e| e.into_inner()).take() {
                        return value;
                    }
                }
            }
        }
    }

    async fn confirm(&self, label: String, signal: AbortSignal) -> Value {
        self.shared.finish_current_confirmation(false, "cancelled");
        self.shared.set_acting(None);
        let shown_label = if label.is_empty() { "Use this control".to_owned() } else { label };
        let id = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.confirm_seq += 1;
            format!("confirm-{}", state.confirm_seq)
        };
        let (tx, rx) = oneshot::channel::<(bool, String)>();
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.confirmation = Some(Confirmation { id: id.clone(), sender: Some(tx), voice_listener: None });
        }
        {
            let id_confirm = id.clone();
            let id_cancel = id.clone();
            LiveActivityStore::set_shared(
                &self.shared.activity,
                LIVE_APP_CONTROL_ACTIVITY_SOURCE,
                Some(LiveActivity::Confirm {
                    id: id.clone(),
                    label: shown_label.clone(),
                    confirm: Arc::new({
                        let shared = self.shared.clone();
                        move || {
                            shared.finish_confirmation(&id_confirm, true, "confirmed");
                        }
                    }),
                    cancel: Arc::new({
                        let shared = self.shared.clone();
                        move || {
                            shared.finish_confirmation(&id_cancel, false, "cancelled");
                        }
                    }),
                }),
            );
        }
        if signal.is_aborted() {
            self.shared.finish_confirmation(&id, false, "cancelled");
        } else {
            let shared = self.shared.clone();
            let id_abort = id.clone();
            signal.on_abort(move || {
                shared.finish_confirmation(&id_abort, false, "cancelled");
            });
            let timeout_ms = self.deps.confirm_timeout_ms;
            let timeout_shared = self.shared.clone();
            let id_timeout = id.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(timeout_ms)).await;
                timeout_shared.finish_confirmation(&id_timeout, false, "timeout");
            });
        }
        let prompt = format!(
            "Ask the user to say confirm or tap Confirm to allow: {shown_label}. Nothing happens until they do."
        );
        {
            let bus = self.deps.bus.clone();
            let shared = self.shared.clone();
            let id_prompt = id.clone();
            tokio::spawn(async move {
                let delivered = bus.note(&prompt, Some(LiveNoteOptions { await_delivery: true })).await;
                if !delivered {
                    return;
                }
                let still_current = {
                    let state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
                    state.confirmation.as_ref().is_some_and(|confirmation| confirmation.id == id_prompt)
                };
                if !still_current {
                    return;
                }
                let fence = bus.voice_input_fence();
                let listener_shared = shared.clone();
                let listener_bus = bus.clone();
                let id_listener = id_prompt.clone();
                let listener_id = bus.on_voice_input(move |input| {
                    let phrase = match_live_voice_phrase(&input.text);
                    if input.started_at <= fence {
                        if phrase.is_some_and(|phrase| phrase.kind == LiveVoicePhraseKind::Deny) {
                            listener_shared.finish_confirmation(&id_listener, false, "cancelled");
                        }
                        return;
                    }
                    match phrase.map(|phrase| phrase.kind) {
                        Some(LiveVoicePhraseKind::Confirm) => {
                            listener_shared.finish_confirmation(&id_listener, true, "confirmed");
                        }
                        Some(LiveVoicePhraseKind::Deny) => {
                            listener_shared.finish_confirmation(&id_listener, false, "cancelled");
                        }
                        _ => {
                            listener_shared.finish_confirmation(&id_listener, false, "other_speech");
                        }
                    }
                });
                let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(confirmation) = state.confirmation.as_mut()
                    && confirmation.id == id_prompt
                {
                    if let Some(old) = confirmation.voice_listener.replace(listener_id) {
                        listener_bus.remove_listener(old);
                    }
                } else {
                    listener_bus.remove_listener(listener_id);
                }
            });
        }
        let (confirmed, reason) = rx.await.unwrap_or((false, "cancelled".to_owned()));
        Value::from(serde_json::json!({ "ok": true, "confirmed": confirmed, "reason": reason }))
    }

    fn linger_then_clear(&self) {
        let token = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.linger_token += 1;
            state.linger_token
        };
        let linger_ms = self.deps.linger_ms;
        let shared = self.shared.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(linger_ms)).await;
            let still_lingering = {
                let state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
                state.linger_token == token && state.watch.is_none()
            };
            if still_lingering {
                shared.set_acting(None);
            }
        });
    }
}

fn finish_watch(watch: &WatchSlot, value: Value) {
    let mut result = watch.result.lock().unwrap_or_else(|e| e.into_inner());
    if result.is_none() {
        *result = Some(value);
    }
    drop(result);
    watch.notify.notify_waiters();
}
