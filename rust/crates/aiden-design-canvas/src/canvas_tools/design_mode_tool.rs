//! Aiden's `design_mode` tool and consent card registry
//! (`main/services/design-canvas/design-mode-tool.ts`) plus turn eligibility guards
//! (`designCanvasToolsAllowed` / `designModeToolAllowed`).

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_analytics::report::report_analytics_event;
use aiden_core::utf16_prefix;
use aiden_json::{Object, Value, json};
use indexmap::IndexSet;
use tokio::sync::oneshot;
use uuid::Uuid;

/// Tool name for entering/exiting design mode.
pub const DESIGN_MODE_TOOL_NAME: &str = "design_mode";
/// Human-readable tool label (`design-mode-tool.ts`).
pub const DESIGN_MODE_TOOL_LABEL: &str = "Design mode";
/// Full tool description (`design-mode-tool.ts`).
pub const DESIGN_MODE_TOOL_DESCRIPTION: &str = "Ask to open design mode when the person wants whole pages, app screens or several design directions to see and compare side by side. It puts an infinite design canvas beside this chat; the person chooses on a card. Leave design mode when the design work is done.";
/// Description of the `reason` parameter (`design-mode-tool.ts`).
pub const DESIGN_MODE_REASON_DESCRIPTION: &str =
    "One short sentence the person reads on the card, such as why side by side helps.";
/// Pi runtime replay policy (`declarePiRuntimeReplay(..., "never")`).
pub const DESIGN_MODE_TOOL_REPLAY: &str = "never";
/// On-demand catalog summary (`declareOnDemandSummary`).
pub const DESIGN_MODE_TOOL_ON_DEMAND_SUMMARY: &str = "Ask to open the design canvas; use when the person wants whole pages, app screens or several directions to compare side by side.";
/// Maximum characters for the consent card reason.
pub const DESIGN_MODE_REASON_CHARS: usize = 200;

/// Full static tool definition for `design_mode` (`createDesignModeTool`).
#[derive(Debug, Clone, PartialEq)]
pub struct DesignModeToolDefinition {
    /// Tool name (`"design_mode"`).
    pub name: &'static str,
    /// Human-readable label (`"Design mode"`).
    pub label: &'static str,
    /// Full description shown to the model.
    pub description: &'static str,
    /// JSON schema matching TypeBox `Type.Object({ action, reason })`.
    pub parameters: Value,
    /// Replay policy (`"never"`).
    pub replay: &'static str,
    /// On-demand catalog summary.
    pub on_demand_summary: &'static str,
}

/// JSON schema for `design_mode` parameters matching TypeBox `Type.Object` in `design-mode-tool.ts`.
pub fn design_mode_tool_parameters() -> Value {
    json!({
        "type": "object",
        "properties": {
            "action": {
                "anyOf": [
                    { "const": "enter", "type": "string" },
                    { "const": "exit", "type": "string" }
                ]
            },
            "reason": {
                "maxLength": DESIGN_MODE_REASON_CHARS,
                "description": DESIGN_MODE_REASON_DESCRIPTION,
                "type": "string"
            }
        },
        "required": ["action", "reason"]
    })
}

/// Static tool definition for `design_mode` matching `createDesignModeTool` in `design-mode-tool.ts`.
pub fn design_mode_tool_definition() -> DesignModeToolDefinition {
    DesignModeToolDefinition {
        name: DESIGN_MODE_TOOL_NAME,
        label: DESIGN_MODE_TOOL_LABEL,
        description: DESIGN_MODE_TOOL_DESCRIPTION,
        parameters: design_mode_tool_parameters(),
        replay: DESIGN_MODE_TOOL_REPLAY,
        on_demand_summary: DESIGN_MODE_TOOL_ON_DEMAND_SUMMARY,
    }
}
/// Default timeout for unanswered consent cards (2 minutes).
pub const DESIGN_MODE_CONSENT_TIMEOUT_MS: u64 = 2 * 60_000;
/// Maximum number of declined chat ids remembered in memory.
const DECLINED_CHATS_KEPT: usize = 500;
/// Maximum simultaneous pending consent cards.
const MAX_PENDING_CARDS: usize = 16;

/// Turn eligibility inputs shared by `design_canvas_tools_allowed` and `design_mode_tool_allowed`.
#[derive(Debug, Clone, Default)]
pub struct DesignTurnContext {
    /// Feature flag enabled.
    pub flag_enabled: bool,
    /// A window on this desktop is the turn's owner (not a phone or paired Mac).
    pub local_renderer: bool,
    /// Optional bot id if this is a bot chat.
    pub bot_id: Option<String>,
    /// Assistant turn flag.
    pub assistant: bool,
    /// Telegram bridge turn flag.
    pub telegram: bool,
    /// Workspace has a folder on disk.
    pub has_workspace_folder: bool,
}

fn design_turn_eligible(turn: &DesignTurnContext) -> bool {
    turn.flag_enabled
        && turn.local_renderer
        && turn.bot_id.as_deref().is_none_or(str::is_empty)
        && !turn.assistant
        && !turn.telegram
        && turn.has_workspace_folder
}

/// Which turns get the canvas tools (`designCanvasToolsAllowed`).
pub fn design_canvas_tools_allowed(turn: &DesignTurnContext, design_mode: Option<bool>) -> bool {
    design_turn_eligible(turn) && design_mode == Some(true)
}

/// Which turns get `design_mode` (`designModeToolAllowed`).
pub fn design_mode_tool_allowed(turn: &DesignTurnContext, regular_chat: bool, inline_visuals: Option<&str>) -> bool {
    design_turn_eligible(turn) && regular_chat && inline_visuals.unwrap_or("automatic") == "automatic"
}

/// Outcome of a consent card request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsentResult {
    /// The person chose Enter design mode.
    Entered,
    /// The person chose Not now (or already declined in this chat).
    Declined,
    /// No eligible window, aborted, closed, replaced, timed out, or enter failed.
    Unavailable,
}

impl ConsentResult {
    /// Wire status string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Entered => "entered",
            Self::Declined => "declined",
            Self::Unavailable => "unavailable",
        }
    }
}

/// Kind of window/owner running a chat generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GenerationOwnerKind {
    /// Local desktop window.
    #[default]
    Local,
    /// Remote phone or paired Mac.
    Remote,
}

/// Unsubscribe handle returned by [`ChatGenerationOwner::on_invalidated`].
pub type UnsubscribeFn = Box<dyn FnOnce() + Send>;

/// Minimal window/generation-owner seam matching `ChatGenerationOwner`.
pub trait ChatGenerationOwner: Send + Sync {
    /// Numeric window / WebContents id (`0` for headless).
    fn id(&self) -> u64;
    /// Document identity (changes on reload).
    fn document_id(&self) -> &str;
    /// Local vs remote owner kind.
    fn kind(&self) -> GenerationOwnerKind {
        GenerationOwnerKind::Local
    }
    /// Whether the window has been destroyed.
    fn is_destroyed(&self) -> bool;
    /// Deliver an IPC event to this owner window.
    fn send(&self, channel: &str, payload: Value) -> Result<(), String>;
    /// Subscribe to owner invalidation (window close / reload / crash).
    fn on_invalidated(&self, listener: Box<dyn FnOnce() + Send>) -> UnsubscribeFn;
}

/// Abort signal handle for cancelling an in-flight consent card.
#[derive(Clone, Default)]
pub struct ConsentAbortSignal {
    inner: Arc<Mutex<AbortState>>,
}

#[derive(Default)]
struct AbortState {
    aborted: bool,
    listeners: Vec<Box<dyn FnOnce() + Send>>,
}

impl ConsentAbortSignal {
    /// Create a new un-aborted signal.
    pub fn new() -> Self {
        Self::default()
    }

    /// True if already aborted.
    pub fn is_aborted(&self) -> bool {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).aborted
    }

    /// Abort the signal and notify all listeners.
    pub fn abort(&self) {
        let listeners = {
            let mut state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if state.aborted {
                return;
            }
            state.aborted = true;
            std::mem::take(&mut state.listeners)
        };
        for listener in listeners {
            listener();
        }
    }

    fn subscribe(&self, listener: Box<dyn FnOnce() + Send>) {
        let mut state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if state.aborted {
            drop(state);
            listener();
        } else {
            state.listeners.push(listener);
        }
    }
}

struct PendingEntry {
    chat_id: String,
    owner: Arc<dyn ChatGenerationOwner>,
    tx: Option<oneshot::Sender<ConsentResult>>,
    unsubscribe: Option<UnsubscribeFn>,
}

struct ConsentState {
    pending: HashMap<String, PendingEntry>,
    declined: IndexSet<String>,
}

/// Pending consent cards. Only the window that received a card may answer it.
#[derive(Clone)]
pub struct DesignModeConsent {
    timeout_ms: u64,
    state: Arc<Mutex<ConsentState>>,
}

impl Default for DesignModeConsent {
    fn default() -> Self {
        Self::new(DESIGN_MODE_CONSENT_TIMEOUT_MS)
    }
}

impl DesignModeConsent {
    /// Create a new consent coordinator with the given timeout in milliseconds.
    pub fn new(timeout_ms: u64) -> Self {
        Self {
            timeout_ms,
            state: Arc::new(Mutex::new(ConsentState { pending: HashMap::new(), declined: IndexSet::new() })),
        }
    }

    fn finish_request(&self, request_id: &str, result: ConsentResult) {
        let removed = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.pending.remove(request_id)
        };
        let Some(mut entry) = removed else {
            return;
        };
        if let Some(unsub) = entry.unsubscribe.take() {
            unsub();
        }
        if !entry.owner.is_destroyed() {
            drop(entry.owner.send("designCanvas:consentClosed", json!({ "requestId": request_id })));
        }
        if let Some(tx) = entry.tx.take() {
            let _res = tx.send(result);
        }
    }

    /// Show a consent card on `owner` and wait for the user's answer, cancellation, or timeout.
    pub fn request(
        &self,
        chat_id: &str,
        reason: &str,
        owner: Option<Arc<dyn ChatGenerationOwner>>,
        signal: Option<&ConsentAbortSignal>,
    ) -> Pin<Box<dyn Future<Output = ConsentResult> + Send + 'static>> {
        let Some(owner) = owner else {
            return Box::pin(async { ConsentResult::Unavailable });
        };
        if owner.kind() == GenerationOwnerKind::Remote
            || owner.id() == 0
            || owner.is_destroyed()
            || signal.is_some_and(ConsentAbortSignal::is_aborted)
        {
            return Box::pin(async { ConsentResult::Unavailable });
        }

        // Check declined & replace any older card for the same chat synchronously (before returning Future).
        let to_close: Vec<String> = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard.declined.contains(chat_id) {
                return Box::pin(async { ConsentResult::Declined });
            }
            guard
                .pending
                .iter()
                .filter(|(_, entry)| entry.chat_id == chat_id)
                .map(|(req_id, _)| req_id.clone())
                .collect()
        };
        for old_id in to_close {
            self.finish_request(&old_id, ConsentResult::Unavailable);
        }

        {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard.pending.len() >= MAX_PENDING_CARDS {
                return Box::pin(async { ConsentResult::Unavailable });
            }
        }

        let request_id = Uuid::new_v4().to_string();
        let (tx, rx) = oneshot::channel::<ConsentResult>();
        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.pending.insert(
                request_id.clone(),
                PendingEntry {
                    chat_id: chat_id.to_owned(),
                    owner: Arc::clone(&owner),
                    tx: Some(tx),
                    unsubscribe: None,
                },
            );
        }

        // Wire invalidation listener.
        let this_inval = self.clone();
        let req_inval = request_id.clone();
        let unsub = owner.on_invalidated(Box::new(move || {
            this_inval.finish_request(&req_inval, ConsentResult::Unavailable);
        }));
        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = guard.pending.get_mut(&request_id) {
                entry.unsubscribe = Some(unsub);
            } else {
                drop(guard);
                unsub();
            }
        }

        // Wire abort signal listener.
        if let Some(sig) = signal {
            let this_abort = self.clone();
            let req_abort = request_id.clone();
            sig.subscribe(Box::new(move || {
                this_abort.finish_request(&req_abort, ConsentResult::Unavailable);
            }));
        }

        // Send card payload to owner window synchronously.
        let send_res = owner.send(
            "designCanvas:consent",
            json!({
                "requestId": request_id,
                "chatId": chat_id,
                "reason": reason,
            }),
        );
        if send_res.is_err() {
            self.finish_request(&request_id, ConsentResult::Unavailable);
            return Box::pin(async { ConsentResult::Unavailable });
        }

        let this_timeout = self.clone();
        let req_timeout = request_id;
        let timeout_ms = self.timeout_ms;
        Box::pin(async move {
            match tokio::time::timeout(Duration::from_millis(timeout_ms), rx).await {
                Ok(Ok(res)) => res,
                Ok(Err(_)) => ConsentResult::Unavailable,
                Err(_) => {
                    this_timeout.finish_request(&req_timeout, ConsentResult::Unavailable);
                    ConsentResult::Unavailable
                }
            }
        })
    }

    /// Record the user's answer from the consent card.
    ///
    /// Runs `enter` before notifying the waiting tool of [`ConsentResult::Entered`].
    /// Returns `Ok(false)` if the card is unknown, already closed, answered with an invalid choice,
    /// or answered by a different window/document.
    pub async fn answer<F, Fut>(
        &self,
        request_id: &str,
        answer: &str,
        owner: &dyn ChatGenerationOwner,
        enter: F,
    ) -> Result<bool, String>
    where
        F: FnOnce(String) -> Fut,
        Fut: Future<Output = Result<(), String>>,
    {
        if answer != "enter" && answer != "decline" {
            return Ok(false);
        }
        let chat_id = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(request) = guard.pending.get(request_id) else {
                return Ok(false);
            };
            if request.owner.id() != owner.id()
                || request.owner.document_id() != owner.document_id()
                || request.owner.is_destroyed()
                || owner.is_destroyed()
            {
                return Ok(false);
            }
            request.chat_id.clone()
        };

        if answer == "decline" {
            {
                let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                guard.declined.shift_remove(&chat_id);
                guard.declined.insert(chat_id);
                if guard.declined.len() > DECLINED_CHATS_KEPT {
                    guard.declined.shift_remove_index(0);
                }
            }
            self.finish_request(request_id, ConsentResult::Declined);
            let props = Object::new();
            report_analytics_event("design_mode_declined", Some(&props));
            return Ok(true);
        }

        if let Err(err) = enter(chat_id.clone()).await {
            self.finish_request(request_id, ConsentResult::Unavailable);
            return Err(err);
        }
        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.declined.shift_remove(&chat_id);
        }
        self.finish_request(request_id, ConsentResult::Entered);
        let mut props = Object::new();
        props.insert("source".to_owned(), Value::from("aiden"));
        report_analytics_event("design_mode_entered", Some(&props));
        Ok(true)
    }

    /// The person opened design mode themselves, so Aiden may ask again in this chat later.
    pub fn forget_decline(&self, chat_id: &str) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.declined.shift_remove(chat_id);
    }
}

/// Dependencies for [`DesignModeTool`].
pub trait DesignModeToolDeps: Send + Sync {
    /// Design mode is on in this chat right now.
    fn is_on<'a>(&'a self) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>>;
    /// Show the consent card and await the outcome.
    fn request_enter<'a>(
        &'a self,
        reason: String,
        signal: Option<&'a ConsentAbortSignal>,
    ) -> Pin<Box<dyn Future<Output = ConsentResult> + Send + 'a>>;
    /// Turn design mode off.
    fn exit<'a>(&'a self) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>>;
    /// The canvas tool names available once design mode is on.
    fn canvas_tool_names(&self) -> &[String];
}

/// Execution wrapper for the `design_mode` agent tool.
pub struct DesignModeTool<D: DesignModeToolDeps> {
    deps: D,
}

impl<D: DesignModeToolDeps> DesignModeTool<D> {
    /// Create a new `design_mode` tool backed by `deps`.
    pub fn new(deps: D) -> Self {
        Self { deps }
    }

    /// Tool name.
    pub fn name(&self) -> &'static str {
        DESIGN_MODE_TOOL_NAME
    }

    /// Tool label.
    pub fn label(&self) -> &'static str {
        DESIGN_MODE_TOOL_LABEL
    }

    /// Full tool description.
    pub fn description(&self) -> &'static str {
        DESIGN_MODE_TOOL_DESCRIPTION
    }

    /// Parameter JSON schema.
    pub fn parameters(&self) -> Value {
        design_mode_tool_parameters()
    }

    /// Pi runtime replay policy (`"never"`).
    pub fn replay(&self) -> &'static str {
        DESIGN_MODE_TOOL_REPLAY
    }

    /// On-demand catalog summary.
    pub fn on_demand_summary(&self) -> &'static str {
        DESIGN_MODE_TOOL_ON_DEMAND_SUMMARY
    }

    /// Complete static tool definition.
    pub fn definition(&self) -> DesignModeToolDefinition {
        design_mode_tool_definition()
    }

    /// Execute the `design_mode` tool with JSON arguments and return the JSON payload.
    pub async fn execute(&self, args: &Value, signal: Option<&ConsentAbortSignal>) -> Value {
        let action = args.get("action").and_then(Value::as_str);
        if action != Some("enter") && action != Some("exit") {
            return json!({ "status": "error", "message": "action must be \"enter\" or \"exit\"." });
        }
        let on = self.deps.is_on().await;
        if action == Some("exit") {
            if !on {
                return json!({ "status": "already" });
            }
            self.deps.exit().await;
            return json!({ "status": "exited" });
        }
        if on {
            return json!({ "status": "already" });
        }
        let reason_raw = args.get("reason").and_then(Value::as_str).unwrap_or("");
        let trimmed = reason_raw.trim();
        let text = utf16_prefix(trimmed, DESIGN_MODE_REASON_CHARS).to_owned();
        if text.is_empty() {
            return json!({ "status": "error", "message": "reason must say in a sentence why the canvas helps." });
        }
        let answer = self.deps.request_enter(text, signal).await;
        if answer == ConsentResult::Entered {
            let names = self.deps.canvas_tool_names();
            let next = if !names.is_empty() {
                format!(
                    "The canvas is open beside the chat. {} work from your next step; load the aiden-design skill first.",
                    names.join(", ")
                )
            } else {
                "The canvas is open beside the chat, but its tools are not available in this chat. Carry on in the chat.".to_owned()
            };
            return json!({ "status": "entered", "next": next });
        }
        let next = if answer == ConsentResult::Declined {
            "The person chose Not now for this chat. Carry on in the chat without the canvas and do not ask again; they can open design mode themselves with the Design button."
        } else {
            "The card closed without an answer, or no window could show it. Carry on in the chat without the canvas; the person can open design mode themselves with the Design button."
        };
        json!({ "status": answer.as_str(), "next": next })
    }
}
