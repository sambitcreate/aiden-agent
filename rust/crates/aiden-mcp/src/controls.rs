//! `main/handlers/mcp-controls.ts`: Settings controls for MCP servers that sit beside save/remove —
//! browser sign-in (Authorize), cancelling a waiting sign-in, signing out, testing an unsaved
//! draft, listing the schedules and Bots that depend on a server, reading live status, and finding
//! or opening the Mac app behind a Mac app connector (iMCP). Dependencies are injected so the IPC
//! contract is exercised without the app.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_json::guards::{ExpectedNonEmptyString, as_string};
use aiden_json::{Object, Value};
use futures_util::future::BoxFuture;

use crate::catalog::{ConnectorCatalogEntry, McpPresetAuth};
use crate::credentials::mcp_credential_connection_snapshot;
use crate::dependents::{McpDependent, McpServerDependents};
use crate::mac_apps::{McpMacAppStatus, mcp_mac_app_status, open_mcp_mac_app};
use crate::presets::{McpPresetHost, assert_mcp_preset_server, get_mcp_preset};
use crate::rpc::{AbortSignal, McpError};
use crate::server::{McpServer, McpTransport, parse_mcp_server};
use crate::status_events::{McpLiveStatus, McpToolSummary};

/// Longest API key a draft test accepts; matches what a pasted key can be.
pub const MAX_DRAFT_KEY_CHARS: usize = 8_192;

const INACTIVE: &str = "MCP changes must come from the active application document.";

/// `McpDraftCredentials`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpDraftCredentials {
    /// A key pasted into an API-key preset but not saved yet.
    pub api_key: Option<String>,
    /// The draft connects exactly like the saved server, so its stored credentials apply.
    pub matches_saved: bool,
    /// The draft reaches the saved server's endpoint or command, so its stored env/header values
    /// may be used.
    pub saved_destination: bool,
}

/// `McpStatus` as Settings tests a draft: the status fields plus stored sign-in state.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct McpControlStatus {
    /// Whether the server answered discovery.
    pub connected: bool,
    /// Number of tools listed.
    pub tool_count: usize,
    /// Tool names in listing order.
    pub tools: Vec<String>,
    /// The capabilities captured at initialization (`serverCapabilities`; `None` is `null`).
    pub server_capabilities: Option<Value>,
    /// The discovery error, when `connected` is false.
    pub error: Option<String>,
    /// Stored browser sign-in usable.
    pub authorized: Option<bool>,
    /// Stored sign-in needs a refresh.
    pub needs_sign_in: Option<bool>,
    /// A browser sign-in is stored.
    pub has_session: Option<bool>,
}

impl McpControlStatus {
    /// `notConnected`.
    pub fn not_connected(error: impl Into<String>) -> Self {
        Self { connected: false, error: Some(error.into()), ..Self::default() }
    }
}

/// `McpPendingLaunchApproval`: one saved local server waiting for approval on this device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpPendingLaunchApproval {
    /// Configured id.
    pub server_id: String,
    /// The launch fingerprint the person must see.
    pub fingerprint: String,
    /// Command.
    pub command: String,
    /// Arguments.
    pub args: Vec<String>,
    /// Declared environment, values as stored (markers or plaintext).
    pub env: Vec<McpLaunchEnvEntry>,
}

/// One `{ name, value }` environment entry of a pending launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpLaunchEnvEntry {
    /// Variable name.
    pub name: String,
    /// Stored value.
    pub value: String,
}

/// `McpSignInState`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct McpSignInState {
    /// Stored browser sign-in usable.
    pub authorized: bool,
    /// Stored sign-in needs a refresh.
    pub needs_sign_in: bool,
    /// A browser sign-in is stored.
    pub has_session: bool,
}

/// `authorize`'s answer: tokens stored, and why the follow-up connection failed if it did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpAuthorizeOutcome {
    /// Always true on success.
    pub authorized: bool,
    /// A kept sign-in whose first connection failed.
    pub connection_error: Option<String>,
}

/// A handler rejection: the ported `Error` messages, or a classified MCP error passed through.
#[derive(Debug, Clone)]
pub enum McpControlError {
    /// The handler's own message (validation, state).
    Message(String),
    /// An error from a dependency (OAuth registration, for example).
    Mcp(McpError),
}

impl McpControlError {
    /// The message a person sees.
    pub fn message(&self) -> &str {
        match self {
            Self::Message(message) => message,
            Self::Mcp(error) => error.message(),
        }
    }
}

impl std::fmt::Display for McpControlError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.message())
    }
}

impl std::error::Error for McpControlError {}

impl From<String> for McpControlError {
    fn from(message: String) -> Self {
        Self::Message(message)
    }
}

impl From<&str> for McpControlError {
    fn from(message: &str) -> Self {
        Self::Message(message.to_owned())
    }
}

impl From<McpError> for McpControlError {
    fn from(error: McpError) -> Self {
        Self::Mcp(error)
    }
}

impl From<ExpectedNonEmptyString> for McpControlError {
    fn from(error: ExpectedNonEmptyString) -> Self {
        Self::Message(error.to_string())
    }
}

/// Whether the requesting document is still the live one.
pub type IsCurrent = Arc<dyn Fn() -> bool + Send + Sync>;

/// One owner invalidation listener.
type OwnerListener = Arc<dyn Fn() + Send + Sync>;

/// The operation `admitSaved` runs under admission for the saved record.
pub type Admission<'a> = Box<dyn FnOnce() -> BoxFuture<'a, Result<McpControlStatus, String>> + Send + 'a>;

/// The live application document a request must come from (`owner(event)`).
#[derive(Clone, Default)]
pub struct McpControlOwner {
    destroyed: Arc<AtomicBool>,
    next: Arc<AtomicU64>,
    listeners: Arc<Mutex<Vec<(u64, OwnerListener)>>>,
}

impl std::fmt::Debug for McpControlOwner {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("McpControlOwner").field("destroyed", &self.is_destroyed()).finish()
    }
}

impl McpControlOwner {
    /// A live owner.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the document went away.
    pub fn is_destroyed(&self) -> bool {
        self.destroyed.load(Ordering::SeqCst)
    }

    /// Mark it gone and call every observer once.
    pub fn destroy(&self) {
        self.destroyed.store(true, Ordering::SeqCst);
        let listeners = self.listeners.lock().unwrap_or_else(PoisonError::into_inner).clone();
        for (_, listener) in listeners {
            listener();
        }
    }

    /// Observe invalidation; the returned subscription stops observing when dropped.
    pub fn on_invalidated(&self, listener: impl Fn() + Send + Sync + 'static) -> McpOwnerSubscription {
        let id = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        if self.is_destroyed() {
            listener();
            return McpOwnerSubscription { owner: self.clone(), id };
        }
        self.listeners.lock().unwrap_or_else(PoisonError::into_inner).push((id, Arc::new(listener)));
        McpOwnerSubscription { owner: self.clone(), id }
    }

    /// How many observers are installed (tests assert a sign-in stops watching).
    pub fn watcher_count(&self) -> usize {
        self.listeners.lock().unwrap_or_else(PoisonError::into_inner).len()
    }

    fn stop(&self, id: u64) {
        self.listeners.lock().unwrap_or_else(PoisonError::into_inner).retain(|(listener, _)| *listener != id);
    }

    /// The `isCurrent` probe.
    pub fn is_current(&self) -> IsCurrent {
        let owner = self.clone();
        Arc::new(move || !owner.is_destroyed())
    }
}

/// Stops observing an owner's invalidation when dropped.
pub struct McpOwnerSubscription {
    owner: McpControlOwner,
    id: u64,
}

impl Drop for McpOwnerSubscription {
    fn drop(&mut self) {
        self.owner.stop(self.id);
    }
}

/// `McpControlDependencies`: every side effect the controls need, injected.
pub trait McpControlDependencies: Send + Sync {
    /// The live application document for one IPC event.
    fn owner(&self, event: &str) -> Result<McpControlOwner, String>;

    /// One configured server.
    fn configured<'a>(&'a self, server_id: &'a str) -> BoxFuture<'a, Option<McpServer>>;

    /// Run the browser sign-in; `signal` aborts when the requesting document goes away.
    fn authorize<'a>(
        &'a self,
        server: &'a McpServer,
        is_current: IsCurrent,
        signal: &'a AbortSignal,
    ) -> BoxFuture<'a, Result<McpAuthorizeOutcome, McpError>>;

    /// Record a failed or cancelled Authorize in diagnostics (classified, no secrets).
    fn report_authorize_failure(&self, _server: &McpServer, _error: &McpError) {}

    /// Record that Authorize stored tokens and the server answered.
    fn report_authorize_success(&self, _server: &McpServer) {}

    /// Stop a waiting sign-in; whether one was waiting.
    fn cancel_authorization(&self, server_id: &str) -> bool;

    /// Clear the stored sign-in.
    fn sign_out<'a>(&'a self, server: &'a McpServer, is_current: IsCurrent) -> BoxFuture<'a, Result<(), String>>;

    /// Connect a draft without persisting anything.
    fn test_draft<'a>(
        &'a self,
        server: &'a McpServer,
        credentials: &'a McpDraftCredentials,
        is_current: IsCurrent,
    ) -> BoxFuture<'a, McpControlStatus>;

    /// Run `operation` under configured-MCP admission for the saved record a draft matched.
    fn admit_saved<'a>(
        &'a self,
        saved: &'a McpServer,
        operation: Admission<'a>,
        is_current: IsCurrent,
    ) -> BoxFuture<'a, Result<McpControlStatus, String>>;

    /// Stored browser sign-in state of a saved server.
    fn sign_in_state<'a>(&'a self, server: &'a McpServer) -> BoxFuture<'a, McpSignInState>;

    /// What removing this server breaks.
    fn dependents<'a>(&'a self, server_id: &'a str) -> BoxFuture<'a, McpServerDependents>;

    /// Live status of every server in this process.
    fn live_status(&self) -> Vec<McpLiveStatus>;

    /// The server's full tool list from its last discovery, if any.
    fn tool_list(&self, server_id: &str) -> Option<Vec<McpToolSummary>>;

    /// Every saved local server not approved on this device.
    fn pending_launch_approvals<'a>(&'a self) -> BoxFuture<'a, Vec<McpPendingLaunchApproval>>;

    /// Approve `server` to run if it still has the launch fingerprint the user saw.
    fn approve_launch<'a>(
        &'a self,
        server: &'a McpServer,
        fingerprint: &'a str,
        is_current: IsCurrent,
    ) -> BoxFuture<'a, Result<bool, String>>;

    /// Whether a saved local server may run.
    fn launch_approved<'a>(&'a self, server: &'a McpServer) -> BoxFuture<'a, bool>;

    /// Where a Mac app connector's app is installed and whether it is open. Read-only.
    fn mac_app_status<'a>(&'a self, preset: &'a ConnectorCatalogEntry) -> BoxFuture<'a, McpMacAppStatus>;

    /// Open the installed app: only because the person chose Open in Settings.
    fn open_mac_app<'a>(
        &'a self,
        preset: &'a ConnectorCatalogEntry,
        is_current: IsCurrent,
    ) -> BoxFuture<'a, Result<(), String>>;
}

fn uses_browser_sign_in(server: &McpServer, host: &McpPresetHost) -> Result<bool, String> {
    let preset = assert_mcp_preset_server(server, host)?;
    Ok(match preset {
        Some(preset) => preset.auth == McpPresetAuth::OAuth,
        None => server.transport != McpTransport::Stdio && server.oauth,
    })
}

fn same_destination(saved: &McpServer, draft: &McpServer) -> bool {
    if saved.transport != draft.transport {
        return false;
    }
    if draft.transport == McpTransport::Stdio {
        saved.command == draft.command && saved.args == draft.args
    } else {
        saved.url == draft.url
    }
}

fn matches_saved(saved: &McpServer, draft: &McpServer) -> bool {
    aiden_json::to_string(&mcp_credential_connection_snapshot(saved))
        == aiden_json::to_string(&mcp_credential_connection_snapshot(draft))
}

/// Only a catalog connector served by a Mac app is looked up or opened.
fn mac_app_preset(value: Option<&Value>) -> Result<ConnectorCatalogEntry, McpControlError> {
    let preset_id = as_string(value, "presetId")?;
    let preset = get_mcp_preset(preset_id)
        .ok_or_else(|| McpControlError::Message("This connector isn’t served by a Mac app.".to_owned()))?;
    if preset.transport() != "stdio" {
        return Err(McpControlError::Message("This connector isn’t served by a Mac app.".to_owned()));
    }
    Ok(preset)
}

/// `registerMcpControlHandlers`: one method per `mcp:*` channel.
pub struct McpControls {
    deps: Arc<dyn McpControlDependencies>,
    host: McpPresetHost,
}

impl std::fmt::Debug for McpControls {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("McpControls").finish_non_exhaustive()
    }
}

impl McpControls {
    /// Controls over `deps`, validating Mac app presets against `host`.
    pub fn new(deps: Arc<dyn McpControlDependencies>, host: McpPresetHost) -> Self {
        Self { deps, host }
    }

    fn live(&self, event: &str) -> Result<IsCurrent, McpControlError> {
        let owner = self.deps.owner(event)?;
        let is_current = owner.is_current();
        if !is_current() {
            return Err(McpControlError::Message(INACTIVE.to_owned()));
        }
        Ok(is_current)
    }

    /// `mcp:authorize`.
    pub async fn authorize(&self, event: &str, value: &Value) -> Result<McpAuthorizeOutcome, McpControlError> {
        let owner = self.deps.owner(event)?;
        let is_current = owner.is_current();
        if !is_current() {
            return Err(McpControlError::Message(
                "MCP authorization must come from the active application document.".to_owned(),
            ));
        }
        let server = parse_mcp_server(value)?;
        let preset = assert_mcp_preset_server(&server, &self.host)?;
        if let Some(preset) = &preset
            && preset.auth != McpPresetAuth::OAuth
        {
            return Err(McpControlError::Message(format!("{} does not use browser sign-in.", preset.name)));
        }
        if !uses_browser_sign_in(&server, &self.host)? {
            return Err(McpControlError::Message("This MCP server does not use browser sign-in.".to_owned()));
        }
        let owner_abort = AbortSignal::new();
        let watching = {
            let owner_abort = owner_abort.clone();
            owner.on_invalidated(move || {
                owner_abort.abort(McpError::cancelled("The renderer document is no longer active."));
            })
        };
        let result = match self.deps.authorize(&server, is_current, &owner_abort).await {
            Ok(result) => result,
            Err(error) => {
                self.deps.report_authorize_failure(&server, &error);
                drop(watching);
                return Err(McpControlError::Mcp(error));
            }
        };
        if result.connection_error.is_none() {
            self.deps.report_authorize_success(&server);
        }
        drop(watching);
        Ok(result)
    }

    /// `mcp:cancelAuthorize`.
    pub fn cancel_authorize(&self, event: &str, id: Option<&Value>) -> Result<bool, McpControlError> {
        self.live(event)?;
        Ok(self.deps.cancel_authorization(as_string(id, "id")?))
    }

    /// `mcp:signOut`.
    pub async fn sign_out(&self, event: &str, id: Option<&Value>) -> Result<(), McpControlError> {
        let is_current = self.live(event)?;
        let server_id = as_string(id, "id")?;
        let configured = self.deps.configured(server_id).await;
        let Some(configured) = configured else {
            return Err(McpControlError::Message("This MCP server is no longer configured.".to_owned()));
        };
        if !uses_browser_sign_in(&configured, &self.host)? {
            return Err(McpControlError::Message("This MCP server does not use browser sign-in.".to_owned()));
        }
        // A sign-in still waiting in the browser would otherwise store tokens again.
        self.deps.cancel_authorization(server_id);
        self.deps.sign_out(&configured, is_current.clone()).await?;
        if !is_current() {
            return Err(McpControlError::Message(INACTIVE.to_owned()));
        }
        Ok(())
    }

    /// `mcp:testDraft`.
    pub async fn test_draft(
        &self,
        event: &str,
        value: &Value,
        key: Option<&Value>,
    ) -> Result<McpControlStatus, McpControlError> {
        let is_current = self.live(event)?;
        // The same validation as save, without persisting anything.
        let draft = parse_mcp_server(value)?;
        let preset = assert_mcp_preset_server(&draft, &self.host)?;
        if let Some(key) = key
            && key.as_str().is_none()
        {
            return Err(McpControlError::Message("Invalid API key.".to_owned()));
        }
        let api_key = key.and_then(Value::as_str).map(str::trim).unwrap_or_default().to_owned();
        if !api_key.is_empty() && preset.as_ref().is_none_or(|preset| preset.auth.kind() != "apiKey") {
            return Err(McpControlError::Message("This MCP server does not take an API key.".to_owned()));
        }
        if api_key.encode_utf16().count() > MAX_DRAFT_KEY_CHARS {
            return Err(McpControlError::Message("This API key is too long.".to_owned()));
        }
        let saved = self.deps.configured(&draft.id).await;
        let matches = saved.as_ref().is_some_and(|saved| matches_saved(saved, &draft));
        // Stored sign-in tokens belong to the saved endpoint. A new or changed endpoint must
        // never borrow them, register a client, or overwrite them.
        if uses_browser_sign_in(&draft, &self.host)? && !matches {
            return Ok(McpControlStatus::not_connected("Authorize this server to test the connection."));
        }
        let saved_destination = saved.as_ref().is_some_and(|saved| same_destination(saved, &draft));
        // Testing the saved command of a local server runs it: that needs the same approval as
        // any launch. A command the person typed themselves may run.
        if draft.transport == McpTransport::Stdio
            && saved_destination
            && let Some(saved) = &saved
            && !self.deps.launch_approved(saved).await
        {
            return Ok(McpControlStatus::not_connected("Approve this server to run before testing it."));
        }
        let credentials = McpDraftCredentials {
            api_key: (!api_key.is_empty()).then_some(api_key),
            matches_saved: matches,
            saved_destination,
        };
        if !matches {
            let status = self.deps.test_draft(&draft, &credentials, is_current.clone()).await;
            if !is_current() {
                return Err(McpControlError::Message(INACTIVE.to_owned()));
            }
            return Ok(status);
        }
        // Saved credentials are read only under admission for the exact saved record that was
        // compared, so a concurrent edit cannot lend them out.
        let Some(saved) = saved else {
            return Err(McpControlError::Message("This MCP server is no longer configured.".to_owned()));
        };
        let uses_sign_in = uses_browser_sign_in(&draft, &self.host)?;
        let deps = self.deps.clone();
        let draft_for_operation = draft.clone();
        let credentials_for_operation = credentials.clone();
        let current_for_operation = is_current.clone();
        let saved_for_operation = saved.clone();
        let operation: Admission<'_> = Box::new(move || {
            Box::pin(async move {
                let result = deps
                    .test_draft(&draft_for_operation, &credentials_for_operation, current_for_operation.clone())
                    .await;
                if !uses_sign_in {
                    return Ok(result);
                }
                let state = deps.sign_in_state(&saved_for_operation).await;
                Ok(McpControlStatus {
                    authorized: Some(state.authorized),
                    needs_sign_in: state.needs_sign_in.then_some(true),
                    has_session: state.has_session.then_some(true),
                    ..result
                })
            })
        });
        let status = self.deps.admit_saved(&saved, operation, is_current.clone()).await?;
        if !is_current() {
            return Err(McpControlError::Message(INACTIVE.to_owned()));
        }
        Ok(status)
    }

    /// `mcp:dependents`.
    pub async fn dependents(&self, event: &str, id: Option<&Value>) -> Result<McpServerDependents, McpControlError> {
        self.live(event)?;
        Ok(self.deps.dependents(as_string(id, "id")?).await)
    }

    /// `mcp:liveStatus`.
    pub fn live_status(&self, event: &str) -> Result<Vec<McpLiveStatus>, McpControlError> {
        self.live(event)?;
        Ok(self.deps.live_status())
    }

    /// `mcp:launchApprovals`.
    pub async fn launch_approvals(&self, event: &str) -> Result<Vec<McpPendingLaunchApproval>, McpControlError> {
        self.live(event)?;
        Ok(self.deps.pending_launch_approvals().await)
    }

    /// `mcp:approveLaunch`.
    pub async fn approve_launch(
        &self,
        event: &str,
        id: Option<&Value>,
        fingerprint: Option<&Value>,
    ) -> Result<(), McpControlError> {
        let is_current = self.live(event)?;
        let server_id = as_string(id, "id")?;
        let fingerprint = fingerprint.and_then(Value::as_str).unwrap_or_default();
        if fingerprint.len() != 64 || !fingerprint.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
            return Err(McpControlError::Message("Invalid launch fingerprint.".to_owned()));
        }
        let configured = self.deps.configured(server_id).await;
        let Some(configured) = configured else {
            return Err(McpControlError::Message("This MCP server is no longer configured.".to_owned()));
        };
        if configured.transport != McpTransport::Stdio {
            return Err(McpControlError::Message("Only local MCP servers need approval to run.".to_owned()));
        }
        if !is_current() {
            return Err(McpControlError::Message(INACTIVE.to_owned()));
        }
        let approved = self.deps.approve_launch(&configured, fingerprint, is_current.clone()).await?;
        // The command changed after it was shown: show it again instead of approving it.
        if !approved {
            return Err(McpControlError::Message(
                "This server’s command changed. Review it again before approving.".to_owned(),
            ));
        }
        Ok(())
    }

    /// `mcp:toolList`: never connects; `None` until a discovery listed the server's tools.
    pub fn tool_list(&self, event: &str, id: Option<&Value>) -> Result<Option<Vec<McpToolSummary>>, McpControlError> {
        self.live(event)?;
        Ok(self.deps.tool_list(as_string(id, "id")?))
    }

    /// `mcp:macAppStatus`.
    pub async fn mac_app_status(
        &self,
        event: &str,
        preset_id: Option<&Value>,
    ) -> Result<McpMacAppStatus, McpControlError> {
        self.live(event)?;
        let preset = mac_app_preset(preset_id)?;
        Ok(self.deps.mac_app_status(&preset).await)
    }

    /// `mcp:openMacApp`.
    pub async fn open_mac_app(&self, event: &str, preset_id: Option<&Value>) -> Result<(), McpControlError> {
        let is_current = self.live(event)?;
        let preset = mac_app_preset(preset_id)?;
        self.deps.open_mac_app(&preset, is_current.clone()).await?;
        if !is_current() {
            return Err(McpControlError::Message(INACTIVE.to_owned()));
        }
        Ok(())
    }
}

/// The dependencies that run the real Mac app probe.
pub async fn real_mac_app_status(preset: &ConnectorCatalogEntry) -> McpMacAppStatus {
    mcp_mac_app_status(preset, &crate::mac_apps::SystemMacAppProbe::new()).await
}

/// [`real_mac_app_status`]'s Open counterpart.
pub async fn real_open_mac_app(preset: &ConnectorCatalogEntry, is_current: IsCurrent) -> Result<(), String> {
    open_mcp_mac_app(preset, &crate::mac_apps::SystemMacAppProbe::new(), || is_current()).await
}

/// A JSON object for one pending approval (the `mcp:launchApprovals` wire shape).
pub fn pending_launch_approval_to_value(approval: &McpPendingLaunchApproval) -> Value {
    let mut object = Object::new();
    object.insert("serverId", Value::from(approval.server_id.clone()));
    object.insert("fingerprint", Value::from(approval.fingerprint.clone()));
    object.insert("command", Value::from(approval.command.clone()));
    object.insert("args", Value::Array(approval.args.iter().map(|arg| Value::from(arg.clone())).collect()));
    object.insert(
        "env",
        Value::Array(
            approval
                .env
                .iter()
                .map(|entry| {
                    let mut entry_value = Object::new();
                    entry_value.insert("name", Value::from(entry.name.clone()));
                    entry_value.insert("value", Value::from(entry.value.clone()));
                    Value::Object(entry_value)
                })
                .collect(),
        ),
    );
    Value::Object(object)
}

/// A `McpDependent` as `{ id, name }`.
pub fn dependent_to_value(dependent: &McpDependent) -> Value {
    let mut object = Object::new();
    object.insert("id", Value::from(dependent.id.clone()));
    object.insert("name", Value::from(dependent.name.clone()));
    Value::Object(object)
}
