//! Run-app, attach, scaffold, and component-board consent cards (`app-consent.ts`).

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use indexmap::{IndexMap, IndexSet};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::watch;

use crate::app_server_a::app_records::DesignBoardRuntime;

/// Default wait timeout for a consent card (2 minutes).
pub const DESIGN_APP_CONSENT_TIMEOUT_MS: u64 = 2 * 60_000;
const MAX_PENDING: usize = 16;
const DECLINED_KEPT: usize = 500;

/// IPC channel names used by consent cards.
pub const CONSENT_CHANNEL: &str = "designApp:consent";
/// IPC channel name sent when a consent card closes.
pub const CONSENT_CLOSED_CHANNEL: &str = "designApp:consentClosed";

/// Outcome of a consent request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DesignAppConsentResult {
    /// Approved by the user.
    Allow,
    /// Declined ("Not now").
    Decline,
    /// Timed out unanswered.
    Unanswered,
    /// No desktop window, aborted, closed, or pending cap reached.
    Unavailable,
}

/// Who initiated the consent request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesignAppConsentBy {
    /// Initiated directly by the person.
    Person,
    /// Initiated by Aiden.
    Aiden,
}

/// Script entry displayed on a consent card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsentScriptEntry {
    /// Script name.
    pub name: String,
    /// Script command text.
    pub text: String,
}

/// Package entry displayed on a scaffold or board consent card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsentPackageEntry {
    /// Package name.
    pub name: String,
    /// Package version.
    pub version: String,
}

/// Launch consent card payload (without `requestId`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchConsentCard {
    /// Chat id.
    pub chat_id: String,
    /// Workspace id.
    pub workspace_id: String,
    /// App root.
    pub app_root: String,
    /// Optional package name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub package_name: Option<String>,
    /// Human-readable framework label.
    pub framework_label: String,
    /// Reason (`"first"`, `"changed"`, `"install"`, `"choose"`).
    pub reason: String,
    /// Display run command.
    pub run_command: String,
    /// Optional install command.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub install_command: Option<String>,
    /// Scripts that may run.
    pub scripts: Vec<ConsentScriptEntry>,
    /// Launch files present.
    pub launch_files: Vec<String>,
    /// Whether Allow saves the choice in `.aiden/canvas.json`.
    pub saves_choice: bool,
}

/// Attach consent card payload (without `requestId`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachConsentCard {
    /// Chat id.
    pub chat_id: String,
    /// Workspace id.
    pub workspace_id: String,
    /// App root.
    pub app_root: String,
    /// Canonical loopback origin.
    pub url: String,
    /// Config URL as written.
    pub config_url: String,
    /// Holder process name.
    pub process_name: String,
    /// Holder folder relative to workspace.
    pub folder: String,
}

/// Scaffold consent card payload (without `requestId`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScaffoldConsentCard {
    /// Chat id.
    pub chat_id: String,
    /// Workspace id.
    pub workspace_id: String,
    /// Target folder (`"design-app"`..`"design-app-9"`).
    pub folder: String,
    /// Mock kind (`"react-nonweb"` or `"starter"`).
    pub mock_kind: String,
    /// Optional shell label.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shell_label: Option<String>,
    /// Install command (`"npm ci"`).
    pub install_command: String,
    /// Run command (`"npm run dev"`).
    pub run_command: String,
    /// Scripts.
    pub scripts: Vec<ConsentScriptEntry>,
    /// Direct dependencies.
    pub packages: Vec<ConsentPackageEntry>,
    /// Sorted relative files.
    pub files: Vec<String>,
}

/// Board consent card payload (without `requestId`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardConsentCard {
    /// Chat id.
    pub chat_id: String,
    /// Workspace id.
    pub workspace_id: String,
    /// App root.
    pub app_root: String,
    /// Optional package name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub package_name: Option<String>,
    /// Framework label.
    pub framework_label: String,
    /// Reason (`"first"`, `"changed"`, `"install"`).
    pub reason: String,
    /// Runtime kind.
    pub runtime: DesignBoardRuntime,
    /// Run command.
    pub run_command: String,
    /// Optional install command.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub install_command: Option<String>,
    /// Optional packages.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub packages: Option<Vec<ConsentPackageEntry>>,
    /// Launch files.
    pub launch_files: Vec<String>,
}

/// Any consent card without `requestId`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum ConsentCard {
    /// App launch consent.
    Launch(LaunchConsentCard),
    /// Running-server attach consent.
    Attach(AttachConsentCard),
    /// Design app scaffold consent.
    Scaffold(ScaffoldConsentCard),
    /// Component board consent.
    Board(BoardConsentCard),
}

/// The scaffold card's key: one per workspace.
pub fn scaffold_consent_key(workspace_id: &str) -> String {
    format!("{workspace_id}\0\0scaffold")
}

/// An attach card's key: separate from the root's launch key.
pub fn attach_consent_key(workspace_id: &str, app_root: &str) -> String {
    format!("{workspace_id}\0{app_root}\0attach")
}

/// A board server consent key: separate from launch, attach, and scaffold keys.
pub fn board_consent_key(workspace_id: &str, app_root: &str) -> String {
    format!("{workspace_id}\0{app_root}\0board")
}

/// Unsubscribe callback returned by [`DesignAppConsentOwner::on_invalidated`].
pub type UnsubscribeFn = Box<dyn FnOnce() + Send>;

/// Desktop window / chat-generation owner receiving consent cards.
pub trait DesignAppConsentOwner: Send + Sync {
    /// Optional owner kind (`Some("remote")` for remote owners).
    fn kind(&self) -> Option<&str>;
    /// Numeric window id (`0` for headless/remote).
    fn id(&self) -> u64;
    /// Active renderer document id.
    fn document_id(&self) -> &str;
    /// Whether the window has been destroyed.
    fn is_destroyed(&self) -> bool;
    /// Send an IPC payload to the window; returning `Err` simulates a send failure.
    fn send(&self, channel: &str, payload: Value) -> Result<(), String>;
    /// Register an invalidation listener; returns a closure that unregisters it.
    fn on_invalidated(&self, listener: Box<dyn Fn() + Send + Sync>) -> UnsubscribeFn;
}

/// Minimal identity slice used when verifying a consent answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsentAnswerOwner {
    /// Window id.
    pub id: u64,
    /// Document id.
    pub document_id: String,
    /// Whether the window is destroyed.
    pub destroyed: bool,
}

impl ConsentAnswerOwner {
    /// Snapshot identity from a [`DesignAppConsentOwner`].
    pub fn from_owner(owner: &dyn DesignAppConsentOwner) -> Self {
        Self { id: owner.id(), document_id: owner.document_id().to_owned(), destroyed: owner.is_destroyed() }
    }
}

/// Whether `owner` is a live desktop window.
pub fn is_desktop_owner(owner: Option<&dyn DesignAppConsentOwner>) -> bool {
    let Some(owner) = owner else {
        return false;
    };
    owner.kind() != Some("remote") && owner.id() != 0 && !owner.is_destroyed()
}

/// Simple abort controller / signal pair matching JS `AbortController`.
#[derive(Clone)]
pub struct AbortController {
    tx: watch::Sender<bool>,
}

/// Read-only side of an [`AbortController`].
#[derive(Clone)]
pub struct AbortSignal {
    rx: watch::Receiver<bool>,
}

impl AbortController {
    /// Creates an unaborted controller.
    pub fn new() -> Self {
        let (tx, _) = watch::channel(false);
        Self { tx }
    }

    /// Creates an already-aborted signal.
    pub fn aborted_signal() -> AbortSignal {
        let (tx, rx) = watch::channel(true);
        drop(tx);
        AbortSignal { rx }
    }

    /// Returns a signal tied to this controller.
    pub fn signal(&self) -> AbortSignal {
        AbortSignal { rx: self.tx.subscribe() }
    }

    /// Triggers abort on all linked signals.
    pub fn abort(&self) {
        let _ignored = self.tx.send(true);
    }
}

impl Default for AbortController {
    fn default() -> Self {
        Self::new()
    }
}

impl AbortSignal {
    /// Whether the signal has already been aborted.
    pub fn is_aborted(&self) -> bool {
        *self.rx.borrow()
    }

    async fn wait_aborted(mut self) {
        if *self.rx.borrow() {
            return;
        }
        while self.rx.changed().await.is_ok() {
            if *self.rx.borrow() {
                return;
            }
        }
    }
}

struct PendingEntry {
    key: String,
    owner: Arc<dyn DesignAppConsentOwner>,
    result_tx: watch::Sender<Option<DesignAppConsentResult>>,
    result_rx: watch::Receiver<Option<DesignAppConsentResult>>,
    unsubscribe: Option<UnsubscribeFn>,
    abort_handle: Option<tokio::task::AbortHandle>,
}

struct ConsentState {
    pending: IndexMap<String, PendingEntry>,
    declined: IndexSet<String>,
}

/// Request parameters for [`DesignAppConsent::request`].
pub struct ConsentRequestInput {
    /// Deduplication and decline key.
    pub key: String,
    /// Initiator (`Person` or `Aiden`).
    pub by: DesignAppConsentBy,
    /// Card payload.
    pub request: ConsentCard,
    /// Target desktop owner.
    pub owner: Option<Arc<dyn DesignAppConsentOwner>>,
    /// Optional abort signal.
    pub signal: Option<AbortSignal>,
}

/// Manages pending consent cards and in-memory declines.
#[derive(Clone)]
pub struct DesignAppConsent {
    timeout_ms: u64,
    state: Arc<Mutex<ConsentState>>,
}

impl Default for DesignAppConsent {
    fn default() -> Self {
        Self::new(DESIGN_APP_CONSENT_TIMEOUT_MS)
    }
}

impl DesignAppConsent {
    /// Create a consent manager with `timeout_ms`.
    pub fn new(timeout_ms: u64) -> Self {
        Self {
            timeout_ms,
            state: Arc::new(Mutex::new(ConsentState { pending: IndexMap::new(), declined: IndexSet::new() })),
        }
    }

    fn finish_id(state_arc: &Arc<Mutex<ConsentState>>, request_id: &str, value: DesignAppConsentResult) {
        let removed = {
            let mut guard = state_arc.lock().unwrap_or_else(|e| e.into_inner());
            guard.pending.shift_remove(request_id)
        };
        let Some(mut entry) = removed else {
            return;
        };
        if let Some(handle) = entry.abort_handle.take() {
            handle.abort();
        }
        if let Some(unsub) = entry.unsubscribe.take() {
            unsub();
        }
        if !entry.owner.is_destroyed() {
            drop(entry.owner.send(CONSENT_CLOSED_CHANNEL, serde_json::json!({ "requestId": request_id })));
        }
        let _ignored = entry.result_tx.send(Some(value));
    }

    fn wait_rx(
        mut rx: watch::Receiver<Option<DesignAppConsentResult>>,
    ) -> Pin<Box<dyn Future<Output = DesignAppConsentResult> + Send>> {
        Box::pin(async move {
            loop {
                if let Some(val) = *rx.borrow() {
                    return val;
                }
                if rx.changed().await.is_err() {
                    return DesignAppConsentResult::Unavailable;
                }
            }
        })
    }

    /// Start (or join) a consent request synchronously and return a future that resolves to its result.
    pub fn request(&self, input: ConsentRequestInput) -> Pin<Box<dyn Future<Output = DesignAppConsentResult> + Send>> {
        let ConsentRequestInput { key, by, request, owner, signal } = input;
        {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            for entry in guard.pending.values() {
                if entry.key == key {
                    return Self::wait_rx(entry.result_rx.clone());
                }
            }
            if !is_desktop_owner(owner.as_deref()) || signal.as_ref().is_some_and(AbortSignal::is_aborted) {
                return Box::pin(std::future::ready(DesignAppConsentResult::Unavailable));
            }
            if by == DesignAppConsentBy::Aiden && guard.declined.contains(&key) {
                return Box::pin(std::future::ready(DesignAppConsentResult::Decline));
            }
            if guard.pending.len() >= MAX_PENDING {
                return Box::pin(std::future::ready(DesignAppConsentResult::Unavailable));
            }
        }

        let Some(owner) = owner else {
            return Box::pin(std::future::ready(DesignAppConsentResult::Unavailable));
        };

        let request_id = uuid::Uuid::new_v4().to_string();
        let (result_tx, result_rx) = watch::channel(None);

        let payload = match serde_json::to_value(&request) {
            Ok(Value::Object(mut map)) => {
                map.insert("requestId".to_owned(), Value::String(request_id.clone()));
                Value::Object(map)
            }
            _ => return Box::pin(std::future::ready(DesignAppConsentResult::Unavailable)),
        };

        // Register pending entry before subscribing and sending so synchronous invalidation/send failures clean up cleanly.
        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            // Re-check race on pending key or cap.
            for entry in guard.pending.values() {
                if entry.key == key {
                    return Self::wait_rx(entry.result_rx.clone());
                }
            }
            if guard.pending.len() >= MAX_PENDING {
                return Box::pin(std::future::ready(DesignAppConsentResult::Unavailable));
            }
            guard.pending.insert(
                request_id.clone(),
                PendingEntry {
                    key,
                    owner: Arc::clone(&owner),
                    result_tx,
                    result_rx: result_rx.clone(),
                    unsubscribe: None,
                    abort_handle: None,
                },
            );
        }

        // Subscribe to owner invalidation.
        let state_for_inv = Arc::clone(&self.state);
        let id_for_inv = request_id.clone();
        let unsub = owner.on_invalidated(Box::new(move || {
            Self::finish_id(&state_for_inv, &id_for_inv, DesignAppConsentResult::Unavailable);
        }));

        // Spawn timeout + abort watcher if inside a tokio runtime.
        let timeout_ms = self.timeout_ms;
        let state_for_bg = Arc::clone(&self.state);
        let id_for_bg = request_id.clone();
        let bg_handle = tokio::runtime::Handle::try_current().ok().map(|rt| {
            let join = rt.spawn(async move {
                match signal {
                    Some(sig) => {
                        tokio::select! {
                            () = tokio::time::sleep(Duration::from_millis(timeout_ms)) => {
                                Self::finish_id(&state_for_bg, &id_for_bg, DesignAppConsentResult::Unanswered);
                            }
                            () = sig.wait_aborted() => {
                                Self::finish_id(&state_for_bg, &id_for_bg, DesignAppConsentResult::Unavailable);
                            }
                        }
                    }
                    None => {
                        tokio::time::sleep(Duration::from_millis(timeout_ms)).await;
                        Self::finish_id(&state_for_bg, &id_for_bg, DesignAppConsentResult::Unanswered);
                    }
                }
            });
            join.abort_handle()
        });

        let still_pending = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = guard.pending.get_mut(&request_id) {
                entry.unsubscribe = Some(unsub);
                entry.abort_handle = bg_handle;
                true
            } else {
                false
            }
        };

        if !still_pending {
            return Self::wait_rx(result_rx);
        }

        if owner.send(CONSENT_CHANNEL, payload).is_err() {
            Self::finish_id(&self.state, &request_id, DesignAppConsentResult::Unavailable);
        }

        Self::wait_rx(result_rx)
    }

    /// Record the person's answer (`"allow"` or `"decline"`); returns `false` if invalid or not this owner's card.
    pub fn answer(&self, request_id: &str, answer: &str, owner: &ConsentAnswerOwner) -> bool {
        let parsed = match answer {
            "allow" => DesignAppConsentResult::Allow,
            "decline" => DesignAppConsentResult::Decline,
            _ => return false,
        };
        let valid = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = guard.pending.get(request_id) else {
                return false;
            };
            if entry.owner.id() != owner.id
                || entry.owner.document_id() != owner.document_id
                || entry.owner.is_destroyed()
                || owner.destroyed
            {
                return false;
            }
            let key = entry.key.clone();
            guard.declined.shift_remove(&key);
            if parsed == DesignAppConsentResult::Decline {
                guard.declined.insert(key);
                if guard.declined.len() > DECLINED_KEPT {
                    guard.declined.shift_remove_index(0);
                }
            }
            true
        };
        if valid {
            Self::finish_id(&self.state, request_id, parsed);
        }
        valid
    }

    /// Forget a previous decline for `key`.
    pub fn forget_decline(&self, key: &str) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.declined.shift_remove(key);
    }

    /// Whether `key` is currently marked declined.
    pub fn is_declined(&self, key: &str) -> bool {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.declined.contains(key)
    }

    /// Closes every pending card and forgets every decline whose key starts with `prefix`.
    pub fn close_all(&self, prefix: &str) {
        let ids: Vec<String> = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.declined.retain(|k| !k.starts_with(prefix));
            guard.pending.iter().filter(|(_, e)| e.key.starts_with(prefix)).map(|(id, _)| id.clone()).collect()
        };
        for id in ids {
            Self::finish_id(&self.state, &id, DesignAppConsentResult::Unavailable);
        }
    }
}
