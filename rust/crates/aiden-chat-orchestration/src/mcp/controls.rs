//! `main/handlers/mcp-controls.ts` + `phase2.ts` production dependencies: the
//! [`aiden_mcp::controls::McpControlDependencies`] the desktop and `aiden serve` hand to
//! [`aiden_mcp::controls::McpControls`], backed by [`super::McpManager`]; plus
//! `main/services/mcp-server-save.ts` / `mcp-field-secrets.ts`: a configured server's env and
//! header values live in the secrets store and `config.json` keeps only markers.
//!
//! Browser sign-in (Authorize / Sign out) goes through the manager's installed
//! [`aiden_mcp_oauth::app::McpOAuthServices`]; without one those controls answer "not available".

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_core::{IdSource as _, RandomIds};
use aiden_json::Value;
use aiden_mcp::approvals::publish_with_launch_approval;
use aiden_mcp::catalog::{ConnectorCatalogEntry, McpPresetAuth};
use aiden_mcp::config_lease::{
    mcp_runtime_connection_snapshot, same_mcp_runtime_connection, with_mcp_configuration_publication,
};
use aiden_mcp::controls::{
    Admission, IsCurrent, McpAuthorizeOutcome, McpControlDependencies, McpControlError, McpControlOwner,
    McpControlStatus, McpControls, McpDraftCredentials, McpLaunchEnvEntry, McpPendingLaunchApproval, McpSignInState,
    real_mac_app_status, real_open_mac_app,
};
use aiden_mcp::credentials::{McpConnectionCredentialDependencies, resolve_mcp_connection_credentials};
use aiden_mcp::dependents::McpServerDependents;
use aiden_mcp::handlers::{McpPresetStatePorts, McpPresetStateRecord, build_mcp_preset_states};
use aiden_mcp::launch_review::{McpLaunchReviewDependencies, approve_reviewed_mcp_launch};
use aiden_mcp::mac_apps::{McpMacAppProbe as _, McpMacAppStatus, SystemMacAppProbe};
use aiden_mcp::presets::{McpPresetHost, assert_mcp_preset_server, preset_secret_id};
use aiden_mcp::rpc::McpError;
use aiden_mcp::secrets::{
    MCP_FIELD_SECRET_LIMITS, McpEnvApproval, McpFieldSecretRecord, McpFieldSecretStageOptions,
    has_plaintext_mcp_fields, mcp_env_for_approval, mcp_field_secret_cleanup_baseline, mcp_field_secret_field_values,
    mcp_field_secret_id, mcp_field_secret_markers, mcp_stdio_launch_fingerprint, parse_mcp_field_secret_record,
    plan_mcp_field_secrets_with_reuse, prune_mcp_field_secret_record, resolve_mcp_field_secrets,
    serialize_mcp_field_secret_record, stage_mcp_field_secrets_with,
};
use aiden_mcp::server::{McpServer, McpTransport};
use aiden_mcp::status::McpStatusView;
use aiden_mcp::status_events::{McpLiveStatus, McpToolSummary};
use async_trait::async_trait;
use futures_util::future::BoxFuture;

use super::McpManager;

/// The live application document every Settings call comes from (the desktop has one).
const EVENT: &str = "settings";

/// Whole-record bound (`MAX_RECORD_CHARS`): every value at its limit, plus JSON overhead.
pub const MAX_FIELD_SECRET_RECORD_CHARS: usize =
    MCP_FIELD_SECRET_LIMITS.entries * 2 * (MCP_FIELD_SECRET_LIMITS.value_chars + 64);

const SIGN_IN_UNAVAILABLE: &str = "Browser sign-in for connectors isn’t available in this build yet.";

/// The encrypted secrets store (`secrets` in `main/services/secrets.ts`) as MCP uses it: the
/// per-server field-secret record (`mcp-fields:<id>`) and preset API keys. Desktop and server
/// back it with `aiden_secrets::ProviderKeyStore`; tests with [`MemoryMcpSecretStore`].
pub trait McpSecretStore: Send + Sync {
    /// `getKeyStrict`: the stored value, or an error when the store cannot be read.
    fn get_strict(&self, id: &str) -> Result<Option<String>, String>;
    /// `setInternalKey`.
    fn set_internal(&self, id: &str, value: &str, max_chars: usize) -> Result<(), String>;
    /// `deleteKey`.
    fn delete(&self, id: &str, is_current: &dyn Fn() -> bool) -> Result<(), String>;
    /// `getProviderKey(id, binding)`: a preset key released only for its binding.
    fn provider_key(&self, id: &str, binding: &str) -> Option<String>;
    /// `getOrBindLegacyProviderKey(id, binding)`.
    fn legacy_provider_key(&self, id: &str, binding: &str) -> Option<String> {
        self.provider_key(id, binding)
    }
}

/// An in-process [`McpSecretStore`] (tests and headless fixtures; never the OS keychain).
#[derive(Debug, Default)]
pub struct MemoryMcpSecretStore {
    values: Mutex<BTreeMap<String, String>>,
    provider_keys: Mutex<BTreeMap<String, (String, String)>>,
}

impl MemoryMcpSecretStore {
    /// An empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Every stored id → value.
    pub fn snapshot(&self) -> BTreeMap<String, String> {
        self.values.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Store a preset key bound to `binding`.
    pub fn set_provider_key(&self, id: &str, key: &str, binding: &str) {
        self.provider_keys
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id.to_owned(), (key.to_owned(), binding.to_owned()));
    }
}

impl McpSecretStore for MemoryMcpSecretStore {
    fn get_strict(&self, id: &str) -> Result<Option<String>, String> {
        Ok(self.values.lock().unwrap_or_else(PoisonError::into_inner).get(id).cloned())
    }

    fn set_internal(&self, id: &str, value: &str, max_chars: usize) -> Result<(), String> {
        if value.chars().count() > max_chars {
            return Err("The value is too long.".to_owned());
        }
        self.values.lock().unwrap_or_else(PoisonError::into_inner).insert(id.to_owned(), value.to_owned());
        Ok(())
    }

    fn delete(&self, id: &str, is_current: &dyn Fn() -> bool) -> Result<(), String> {
        if !is_current() {
            return Err("The renderer document is no longer active.".to_owned());
        }
        self.values.lock().unwrap_or_else(PoisonError::into_inner).remove(id);
        // `deleteKey` drops the bound provider key and its binding together.
        self.provider_keys.lock().unwrap_or_else(PoisonError::into_inner).remove(id);
        Ok(())
    }

    fn provider_key(&self, id: &str, binding: &str) -> Option<String> {
        self.provider_keys
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(id)
            .filter(|(_, bound)| bound == binding)
            .map(|(key, _)| key.clone())
    }
}

/// `confirmMcpLaunch`: show the exact effective launch and return whether the person approved it.
pub trait McpLaunchConfirm: Send + Sync {
    /// Whether the person approved exactly `effective` (markers resolved).
    fn confirm(&self, effective: &McpServer) -> bool;
}

/// The Settings launch-approval card, which lists the saved command, arguments and environment
/// names and carries the fingerprint of the record it showed. The fingerprint check in
/// [`approve_reviewed_mcp_launch`] is the review; there is no separate modal yet.
#[derive(Debug, Clone, Copy, Default)]
pub struct ApprovalCardShown;

impl McpLaunchConfirm for ApprovalCardShown {
    fn confirm(&self, _effective: &McpServer) -> bool {
        true
    }
}

/// The custom-connector editor, which shows the command, arguments and environment it submits:
/// the effective launch must be exactly that draft (kept values are the saved ones the editor
/// listed by name).
#[derive(Debug, Clone)]
pub struct EditorShownLaunch {
    /// The record the editor submitted.
    pub draft: McpServer,
}

impl McpLaunchConfirm for EditorShownLaunch {
    fn confirm(&self, effective: &McpServer) -> bool {
        let shown = &self.draft;
        shown.command == effective.command
            && shown.args == effective.args
            && shown.env.keys().eq(effective.env.keys())
            && shown.env.iter().all(|(name, value)| {
                aiden_mcp::secrets::is_mcp_field_secret_marker(value) || effective.env.get(name) == Some(value)
            })
    }
}

/// `mcp:save` options (`SaveConfiguredMcpServerOptions`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct McpSaveRequest {
    /// The person saved this exact record from a surface that shows its launch: approve it to run.
    pub approve_launch: bool,
    /// The save comes from the Settings editor, so kept values may follow an address change.
    pub from_editor: bool,
}

/// Writes one staged record into `config.json` (`configStore.saveMcpServer`).
pub type McpPublish = Arc<dyn Fn(&McpServer) -> Result<(), String> + Send + Sync>;

fn random_hex() -> String {
    RandomIds.uuid().replace('-', "")
}

/// `readRecord`: the server's stored field-secret record.
pub fn read_field_secret_record(
    store: &dyn McpSecretStore,
    server_id: &str,
) -> Result<Option<McpFieldSecretRecord>, String> {
    parse_mcp_field_secret_record(store.get_strict(&mcp_field_secret_id(server_id))?.as_deref())
}

fn write_field_secret_record(
    store: &dyn McpSecretStore,
    server_id: &str,
    record: Option<&McpFieldSecretRecord>,
) -> Result<(), String> {
    let id = mcp_field_secret_id(server_id);
    match record {
        Some(record) if record.bindings.values().any(|group| !group.is_empty()) => {
            store.set_internal(&id, &serialize_mcp_field_secret_record(record), MAX_FIELD_SECRET_RECORD_CHARS)
        }
        _ => store.delete(&id, &|| true),
    }
}

/// `resolveStoredMcpFieldSecrets`: a connection-ready copy with stored env/header values filled in.
///
/// Turn connections call this from `ManagerCredentialDeps::resolve_field_secrets`.
pub fn resolve_stored_field_secrets(store: &dyn McpSecretStore, server: &McpServer) -> Result<McpServer, String> {
    if mcp_field_secret_markers(server).is_empty() {
        return Ok(server.clone());
    }
    resolve_mcp_field_secrets(server, read_field_secret_record(store, &server.id)?.as_ref())
}

/// `storedMcpEnvForApproval`: a local server's env names as its launch approval shows them.
pub fn stored_env_for_approval(store: &dyn McpSecretStore, server: &McpServer) -> Vec<McpEnvApproval> {
    mcp_env_for_approval(server, read_field_secret_record(store, &server.id).ok().flatten().as_ref())
}

/// `pruneStoredMcpFieldSecrets`: drop stored values the committed record no longer resolves.
fn prune_field_secrets(store: &dyn McpSecretStore, server_id: &str, current: Option<&McpServer>) -> Result<(), String> {
    let Some(record) = read_field_secret_record(store, server_id)? else { return Ok(()) };
    let pruned = prune_mcp_field_secret_record(&record, current);
    if let Some(pruned) = &pruned
        && serialize_mcp_field_secret_record(pruned) == serialize_mcp_field_secret_record(&record)
    {
        return Ok(());
    }
    write_field_secret_record(store, server_id, pruned.as_ref())
}

struct Staged {
    staged: McpServer,
    launch_unchanged: bool,
}

impl McpManager {
    fn configured(&self, server_id: &str) -> Option<McpServer> {
        self.configured_servers().into_iter().find(|server| server.id == server_id)
    }

    /// `stageForSave`: plan against the stored values, stage additively, and whether the save
    /// keeps a launch that is already approved.
    async fn stage_for_save(
        &self,
        store: &dyn McpSecretStore,
        target: &McpServer,
        current: Option<&McpServer>,
        request: McpSaveRequest,
    ) -> Result<Staged, String> {
        let record = read_field_secret_record(store, &target.id)?;
        let values = current.map(|current| mcp_field_secret_field_values(current, record.as_ref())).unwrap_or_default();
        let plan = plan_mcp_field_secrets_with_reuse(target, random_hex, current.map(|current| (current, &values)))?;
        let stage = stage_mcp_field_secrets_with(
            record.as_ref(),
            &plan,
            McpFieldSecretStageOptions { from_editor: request.approve_launch || request.from_editor, current },
            random_hex,
        )?;
        if let Some(record) = &stage.record {
            write_field_secret_record(store, &target.id, Some(record))?;
        }
        let baseline = mcp_field_secret_cleanup_baseline(current, &plan);
        let launch_unchanged = match (current, &baseline) {
            (Some(current), Some(baseline)) if current.transport == McpTransport::Stdio => {
                mcp_stdio_launch_fingerprint(baseline) == mcp_stdio_launch_fingerprint(&stage.server)
                    && self.approvals.is_approved(current).await
            }
            _ => false,
        };
        Ok(Staged { staged: stage.server, launch_unchanged })
    }

    /// `saveConfiguredMcpServer`: env and header values move into the secrets store (config.json
    /// keeps names and markers), and a local server is approved to run only for the exact launch
    /// `confirm` approved (`reviewEditorLaunch`).
    pub fn save_configured_server(
        &self,
        store: &dyn McpSecretStore,
        server: &McpServer,
        request: McpSaveRequest,
        confirm: &dyn McpLaunchConfirm,
        publish: &McpPublish,
    ) -> Result<McpServer, String> {
        // `saveConfiguredMcpServer`: a server with no configured record before this save is an
        // added connector, counted once after the save lands (never for an edit, a failed save or
        // a declined launch).
        let added = self.configured(&server.id).is_none();
        let saved = self.run_on_runtime(|| self.save_with_field_secrets(store, server, request, confirm, publish))?;
        if added {
            let preset = aiden_mcp::presets::get_mcp_preset_for_server_id(&server.id);
            aiden_analytics::feature_reports::report_connector_added(
                preset.as_ref().map(|p| p.id.as_str()),
                server.transport.as_str(),
                &|id| aiden_mcp::presets::get_mcp_preset(id).is_some(),
            );
        }
        Ok(saved)
    }

    async fn save_with_field_secrets(
        &self,
        store: &dyn McpSecretStore,
        server: &McpServer,
        request: McpSaveRequest,
        confirm: &dyn McpLaunchConfirm,
        publish: &McpPublish,
    ) -> Result<McpServer, String> {
        let server_id = server.id.as_str();
        // `mutateMcpWithCredentialCleanup`: an earlier cleanup still pending finishes before anything
        // is staged, so the new record never overwrites (and loses) it and its pruning never sees
        // this save's staged values; if it cannot finish, nothing is published.
        self.reconcile_pending_credential_cleanup(store)?;
        // `reviewEditorLaunch`: a publishing-free pass learns the exact effective launch first.
        let reviewed = if request.approve_launch {
            let current = self.configured(server_id);
            let Staged { staged, launch_unchanged } =
                self.stage_for_save(store, server, current.as_ref(), request).await?;
            if staged.transport == McpTransport::Stdio && !launch_unchanged {
                let effective = resolve_stored_field_secrets(store, &staged)?;
                if !confirm.confirm(&effective) {
                    // Drop the values staged for the launch that was not approved.
                    drop(prune_field_secrets(store, server_id, current.as_ref()));
                    return Err("Launch review cancelled.".to_owned());
                }
                Some(mcp_stdio_launch_fingerprint(&effective))
            } else {
                None
            }
        } else {
            None
        };
        let current = self.configured(server_id);
        let Staged { staged, launch_unchanged } = self.stage_for_save(store, server, current.as_ref(), request).await?;
        if request.approve_launch && staged.transport == McpTransport::Stdio && !launch_unchanged {
            let effective = resolve_stored_field_secrets(store, &staged)?;
            if reviewed.as_deref() != Some(mcp_stdio_launch_fingerprint(&effective).as_str()) {
                return Err("This connector’s launch changed during review. Review it again.".to_owned());
            }
        }
        // `pendingMcpCredentialCleanupForSave` → `mcpCredentialCleanupAfterConfig`: a changed
        // credential identity (URL, client, OAuth turned off) leaves the old sign-in and key behind.
        // The journal is written before the config publication, so a crash between the two steps
        // is reconciled at the next launch; without a journal the cleanup runs immediately after.
        let pending = aiden_mcp_oauth::cleanup::pending_mcp_credential_cleanup_for_save(current.as_ref(), &staged);
        let journal = self.cleanup_journal();
        if let (Some(journal), Some(pending)) = (journal.as_ref(), pending.as_ref()) {
            journal.write(pending)?;
        }
        let saved = publish_with_launch_approval(
            &self.approvals,
            &staged,
            request.approve_launch || launch_unchanged,
            || async {
                with_mcp_configuration_publication(&self.leases, server_id, || async { publish(&staged) }).await??;
                Ok(staged.clone())
            },
        )
        .await?;
        // Committed: values the published record no longer resolves can go.
        drop(prune_field_secrets(store, server_id, Some(&saved)));
        if journal.is_some() {
            self.reconcile_pending_credential_cleanup(store)?;
        } else if let Some(pending) = pending.as_ref() {
            let cleanup = aiden_mcp_oauth::cleanup::mcp_credential_cleanup_after_config(pending, Some(&saved));
            self.clear_stale_credentials(store, server_id, cleanup.clear_oauth, cleanup.clear_preset_key)?;
        }
        Ok(saved)
    }

    /// `reconcileNow`: finish the pending cleanup journal against the config as it is now. A
    /// journal whose identity no longer matches any config state is a failure, so it stays on disk
    /// and the next launch retries instead of keeping credentials the config does not authorize.
    pub fn reconcile_pending_credential_cleanup(&self, store: &dyn McpSecretStore) -> Result<(), String> {
        let Some(journal) = self.cleanup_journal() else { return Ok(()) };
        if journal.known_empty() {
            return Ok(());
        }
        let Some(pending) = journal.read()? else { return Ok(()) };
        // `portableConfigSafeForCredentialReconciliation(true)`: an unreadable or unsafe config
        // lists no servers, which must not read as "removed" and delete credentials in use.
        if !self.config_safe_for_credential_reconciliation() {
            return Err("Portable config is not safe for MCP credential reconciliation.".to_owned());
        }
        let current = self.configured(&pending.server_id);
        let cleanup = aiden_mcp_oauth::cleanup::mcp_credential_cleanup_after_config(&pending, current.as_ref());
        if !cleanup.resolved {
            return Err("Pending MCP credential cleanup no longer matches its server.".to_owned());
        }
        // Supersede anything holding a generation from before the disk reload, then delete.
        self.disconnect(&pending.server_id);
        self.clear_stale_credentials(store, &pending.server_id, cleanup.clear_oauth, cleanup.clear_preset_key)?;
        // Env/header values the configured record no longer references (all of them once the
        // server is gone) leave the secrets store. Launch approvals are left alone: this config can
        // lag a save that already reached disk.
        prune_field_secrets(store, &pending.server_id, current.as_ref())?;
        journal.clear()
    }

    /// `cleanupRetiredMcpServerCredentials`: the saved SSE servers `retired` names were dropped as
    /// the config was read, so their sign-ins and env/header values go as after a removal. An id a
    /// loaded server uses again is left alone.
    pub fn clear_retired_servers(&self, store: &dyn McpSecretStore, retired: &[String]) -> Result<(), String> {
        for id in retired {
            if self.configured(id).is_some() {
                continue;
            }
            self.disconnect(id);
            self.clear_stale_credentials(store, id, true, false)?;
            prune_field_secrets(store, id, None)?;
        }
        Ok(())
    }

    /// The reconciliation step of `mcp-credential-cleanup.ts`: clear the stored OAuth sign-in (and
    /// the provider grant), and the preset API key, as the resolution says.
    fn clear_stale_credentials(
        &self,
        store: &dyn McpSecretStore,
        server_id: &str,
        clear_oauth: bool,
        clear_preset_key: bool,
    ) -> Result<(), String> {
        if clear_oauth {
            if let Some(oauth) = self.oauth() {
                oauth.forget(server_id)?;
            }
            store.delete(&aiden_mcp_oauth::provider_auth::mcp_provider_grant_key(server_id), &|| true)?;
        }
        if clear_preset_key {
            store.delete(&preset_secret_id(server_id), &|| true)?;
        }
        Ok(())
    }

    /// `sealPlaintextMcpServerFields`: move env/header values still written in config.json into
    /// the secrets store. Sealing never approves a pending command.
    pub fn seal_plaintext_fields(
        &self,
        store: &dyn McpSecretStore,
        server_ids: Option<&[String]>,
        publish: &McpPublish,
        throw_on_error: bool,
    ) -> Result<(), String> {
        self.run_on_runtime(|| self.seal_plaintext(store, server_ids, publish, throw_on_error))
    }

    async fn seal_plaintext(
        &self,
        store: &dyn McpSecretStore,
        server_ids: Option<&[String]>,
        publish: &McpPublish,
        throw_on_error: bool,
    ) -> Result<(), String> {
        let servers: Vec<McpServer> = self
            .configured_servers()
            .into_iter()
            .filter(|server| server_ids.is_none_or(|ids| ids.contains(&server.id)))
            .filter(has_plaintext_mcp_fields)
            .collect();
        for server in servers {
            let result = self
                .save_with_field_secrets(store, &server, McpSaveRequest::default(), &ApprovalCardShown, publish)
                .await;
            if let Err(error) = result
                && throw_on_error
            {
                return Err(error);
            }
        }
        Ok(())
    }
}

/// `mcp:launchApprovals` entry with each env name and whether a stored value resolves for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpLaunchApprovalView {
    /// The pending approval (`env` values as stored: markers).
    pub approval: McpPendingLaunchApproval,
    /// Each env name and whether its stored value is unavailable.
    pub env: Vec<McpEnvApproval>,
}

/// The production [`McpControlDependencies`] over [`McpManager`].
pub struct ManagerControlDeps {
    manager: Arc<McpManager>,
    store: Arc<dyn McpSecretStore>,
    publish: McpPublish,
    confirm: Arc<dyn McpLaunchConfirm>,
    owner: McpControlOwner,
}

/// `draftCredentialResolver`: a Settings draft runs because the person asked; stored values only
/// go where the saved server already connects.
struct DraftCredentialDeps<'a> {
    store: &'a dyn McpSecretStore,
    credentials: &'a McpDraftCredentials,
    is_current: IsCurrent,
}

#[async_trait]
impl McpConnectionCredentialDependencies for DraftCredentialDeps<'_> {
    async fn is_launch_approved(&self, _server: &McpServer) -> bool {
        true
    }

    fn enforces_launch_approval(&self) -> bool {
        false
    }

    async fn is_mac_app_open(&self, preset: &ConnectorCatalogEntry) -> bool {
        match &preset.mac_app {
            Some(app) => SystemMacAppProbe::new().is_running(&app.process_name).await,
            None => false,
        }
    }

    async fn resolve_field_secrets(&self, server: &McpServer) -> Result<McpServer, String> {
        if !self.credentials.saved_destination {
            return Err("Enter the header and environment values again to test a changed connection.".to_owned());
        }
        resolve_stored_field_secrets(self.store, server)
    }

    async fn preset_key(&self, server: &McpServer, binding: &str) -> Option<String> {
        if let Some(key) = &self.credentials.api_key {
            return Some(key.clone());
        }
        if !self.credentials.matches_saved {
            return None;
        }
        self.store.provider_key(&preset_secret_id(&server.id), binding)
    }

    fn is_current(&self) -> bool {
        (self.is_current)()
    }

    fn missing_key(&self, preset_name: &str) -> String {
        format!("{preset_name} needs an API key — paste one to test the connection.")
    }
}

fn not_connected(error: impl Into<String>) -> McpControlStatus {
    McpControlStatus::not_connected(error)
}

fn control_status(view: McpStatusView) -> McpControlStatus {
    McpControlStatus {
        connected: view.connected,
        tool_count: view.tool_count,
        tools: view.tools,
        server_capabilities: view.server_capabilities,
        error: view.error,
        ..McpControlStatus::default()
    }
}

impl ManagerControlDeps {
    async fn connect_draft(
        &self,
        server: &McpServer,
        credentials: &McpDraftCredentials,
        is_current: IsCurrent,
    ) -> McpControlStatus {
        let deps = DraftCredentialDeps { store: self.store.as_ref(), credentials, is_current: is_current.clone() };
        let resolved = match resolve_mcp_connection_credentials(server, &deps).await {
            Ok(resolved) => resolved,
            Err(error) => return not_connected(error),
        };
        if resolved.transport != McpTransport::Stdio {
            return not_connected("Streamable HTTP MCP transport is not available for this server yet.");
        }
        // `mcpManager.status(server, isCurrent, statusGeneration, draftCredentialResolver)`: a
        // one-shot probe a disconnect of this server supersedes.
        match self.manager.probe_resolved_status(&resolved, is_current).await {
            Ok(view) => control_status(view),
            Err(error) => not_connected(error.message()),
        }
    }
}

struct ReviewDeps<'a> {
    deps: &'a ManagerControlDeps,
    is_current: IsCurrent,
}

#[async_trait]
impl McpLaunchReviewDependencies for ReviewDeps<'_> {
    async fn seal(&self, server_id: &str) -> Result<(), String> {
        self.deps
            .manager
            .seal_plaintext(self.deps.store.as_ref(), Some(&[server_id.to_owned()]), &self.deps.publish, true)
            .await
    }

    async fn configured(&self, server_id: &str) -> Option<McpServer> {
        self.deps.manager.configured(server_id)
    }

    async fn resolve(&self, server: &McpServer) -> Result<McpServer, String> {
        resolve_stored_field_secrets(self.deps.store.as_ref(), server)
    }

    async fn confirm(&self, effective: &McpServer) -> bool {
        self.deps.confirm.confirm(effective)
    }

    async fn approve(&self, server: &McpServer, shown_fingerprint: &str) -> Result<bool, String> {
        self.deps.manager.approvals.approve_shown(server, shown_fingerprint).await
    }

    fn is_current(&self) -> bool {
        (self.is_current)()
    }
}

impl McpControlDependencies for ManagerControlDeps {
    fn owner(&self, _event: &str) -> Result<McpControlOwner, String> {
        Ok(self.owner.clone())
    }

    fn configured<'a>(&'a self, server_id: &'a str) -> BoxFuture<'a, Option<McpServer>> {
        Box::pin(async move { self.manager.configured(server_id) })
    }

    fn authorize<'a>(
        &'a self,
        server: &'a McpServer,
        is_current: IsCurrent,
        signal: &'a aiden_mcp::rpc::AbortSignal,
    ) -> BoxFuture<'a, Result<McpAuthorizeOutcome, McpError>> {
        Box::pin(async move {
            let Some(oauth) = self.manager.oauth() else {
                return Err(McpError::io(SIGN_IN_UNAVAILABLE));
            };
            // `withConfiguredMcp`: the sign-in is for the saved configuration the person sees.
            let expected = mcp_runtime_connection_snapshot(server);
            self.manager
                .admission
                .shared(&server.id, async {
                    let actual =
                        self.manager.configured(&server.id).map(|server| mcp_runtime_connection_snapshot(&server));
                    if !same_mcp_runtime_connection(actual.as_ref(), Some(&expected)) {
                        return Err("This MCP server configuration changed. Try again.".to_owned());
                    }
                    Ok(())
                })
                .await
                .map_err(McpError::io)?;
            self.manager.disconnect(&server.id);
            // Sign-in reaches the server with its stored header values and client secret.
            let resolved = resolve_stored_field_secrets(self.store.as_ref(), server).map_err(McpError::io)?;
            // The owner's cancellation (a closed Settings document) stops the waiting sign-in.
            let owner = aiden_mcp_oauth::signal::AbortSignal::new();
            let watcher = {
                let signal = signal.clone();
                let owner = owner.clone();
                tokio::spawn(async move {
                    let reason = signal.cancelled().await;
                    owner.abort(aiden_mcp_oauth::signal::AbortReason::Message(reason.message().to_owned()));
                })
            };
            let outcome =
                tokio::task::spawn_blocking(move || oauth.authorize(&resolved, is_current, Some(owner))).await;
            watcher.abort();
            match outcome {
                Ok(Ok(result)) => {
                    Ok(McpAuthorizeOutcome { authorized: result.authorized, connection_error: result.connection_error })
                }
                Ok(Err(failure)) => Err(McpError::io(failure.message)),
                Err(error) => Err(McpError::io(error.to_string())),
            }
        })
    }

    fn cancel_authorization(&self, server_id: &str) -> bool {
        self.manager.oauth().is_some_and(|oauth| oauth.cancel_authorization(server_id))
    }

    fn sign_out<'a>(&'a self, server: &'a McpServer, is_current: IsCurrent) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let Some(oauth) = self.manager.oauth() else {
                return Err(SIGN_IN_UNAVAILABLE.to_owned());
            };
            // Calls in flight fail as superseded instead of using the cleared session.
            self.manager.disconnect(&server.id);
            let id = server.id.clone();
            tokio::task::spawn_blocking(move || oauth.sign_out(&id, &*is_current))
                .await
                .map_err(|error| error.to_string())?
        })
    }

    fn test_draft<'a>(
        &'a self,
        server: &'a McpServer,
        credentials: &'a McpDraftCredentials,
        is_current: IsCurrent,
    ) -> BoxFuture<'a, McpControlStatus> {
        Box::pin(self.connect_draft(server, credentials, is_current))
    }

    fn admit_saved<'a>(
        &'a self,
        saved: &'a McpServer,
        operation: Admission<'a>,
        is_current: IsCurrent,
    ) -> BoxFuture<'a, Result<McpControlStatus, String>> {
        Box::pin(async move {
            let expected = mcp_runtime_connection_snapshot(saved);
            self.manager
                .admission
                .shared(&saved.id, async {
                    if !is_current() {
                        return Err("The renderer document is no longer active.".to_owned());
                    }
                    let actual =
                        self.manager.configured(&saved.id).map(|server| mcp_runtime_connection_snapshot(&server));
                    if !same_mcp_runtime_connection(actual.as_ref(), Some(&expected)) {
                        return Err("This MCP server configuration changed. Try again.".to_owned());
                    }
                    Ok(())
                })
                .await?;
            let result = operation().await?;
            if !is_current() {
                return Err("The renderer document is no longer active.".to_owned());
            }
            Ok(result)
        })
    }

    fn sign_in_state<'a>(&'a self, server: &'a McpServer) -> BoxFuture<'a, McpSignInState> {
        Box::pin(async move {
            let Some(oauth) = self.manager.oauth() else { return McpSignInState::default() };
            // Stored state plus this process's live finding that stored tokens stopped working.
            let stored = oauth.sign_in_state(server);
            McpSignInState {
                authorized: stored.authorized,
                needs_sign_in: stored.needs_sign_in || self.manager.status_registry().needs_sign_in(&server.id),
                has_session: stored.has_session,
            }
        })
    }

    fn dependents<'a>(&'a self, _server_id: &'a str) -> BoxFuture<'a, McpServerDependents> {
        // Scheduled tasks and Bots are not part of this build: nothing can depend on a server.
        Box::pin(async { McpServerDependents::default() })
    }

    fn live_status(&self) -> Vec<McpLiveStatus> {
        self.manager.live_statuses()
    }

    fn tool_list(&self, server_id: &str) -> Option<Vec<McpToolSummary>> {
        self.manager.tool_list(server_id)
    }

    fn pending_launch_approvals<'a>(&'a self) -> BoxFuture<'a, Vec<McpPendingLaunchApproval>> {
        Box::pin(async move {
            drop(self.manager.seal_plaintext(self.store.as_ref(), None, &self.publish, false).await);
            let mut pending = Vec::new();
            for server in self.manager.configured_servers() {
                if server.transport != McpTransport::Stdio || self.manager.approvals.is_approved(&server).await {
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
        })
    }

    fn approve_launch<'a>(
        &'a self,
        server: &'a McpServer,
        fingerprint: &'a str,
        is_current: IsCurrent,
    ) -> BoxFuture<'a, Result<bool, String>> {
        Box::pin(async move {
            let review = ReviewDeps { deps: self, is_current };
            let approved = approve_reviewed_mcp_launch(&server.id, fingerprint, &review).await?;
            if approved {
                self.manager.recent_failures.clear(&server.id);
            }
            Ok(approved)
        })
    }

    fn launch_approved<'a>(&'a self, server: &'a McpServer) -> BoxFuture<'a, bool> {
        Box::pin(self.manager.approvals.is_approved(server))
    }

    fn mac_app_status<'a>(&'a self, preset: &'a ConnectorCatalogEntry) -> BoxFuture<'a, McpMacAppStatus> {
        Box::pin(real_mac_app_status(preset))
    }

    fn open_mac_app<'a>(
        &'a self,
        preset: &'a ConnectorCatalogEntry,
        is_current: IsCurrent,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(real_open_mac_app(preset, is_current))
    }
}

struct PresetPorts<'a> {
    store: &'a dyn McpSecretStore,
    host: McpPresetHost,
    manager: &'a McpManager,
}

impl McpPresetStatePorts for PresetPorts<'_> {
    fn validate(&self, server: &McpServer) -> Result<(), String> {
        assert_mcp_preset_server(server, &self.host).map(|_| ())
    }

    fn is_ready<'a>(
        &'a self,
        preset: &'a ConnectorCatalogEntry,
        server_id: &'a str,
        existing: Option<&'a McpServer>,
    ) -> BoxFuture<'a, Result<bool, String>> {
        Box::pin(async move {
            Ok(match (&preset.auth, existing) {
                (_, None) => false,
                (McpPresetAuth::ApiKey { .. }, Some(existing)) => self
                    .store
                    .legacy_provider_key(
                        &preset_secret_id(server_id),
                        &aiden_mcp::credentials::mcp_preset_key_binding(existing),
                    )
                    .is_some(),
                (McpPresetAuth::None, Some(_)) => true,
                (McpPresetAuth::OAuth, Some(existing)) => {
                    self.manager.oauth().is_some_and(|oauth| oauth.sign_in_state(existing).authorized)
                        && !self.manager.status_registry().needs_sign_in(server_id)
                }
            })
        })
    }
}

/// Settings → Connectors' `mcp:*` controls over one [`McpManager`] and secrets store. Every call is
/// synchronous for the UI host and runs on the manager's MCP runtime.
pub struct McpSettingsControls {
    manager: Arc<McpManager>,
    store: Arc<dyn McpSecretStore>,
    publish: McpPublish,
    controls: McpControls,
    host: McpPresetHost,
}

impl std::fmt::Debug for McpSettingsControls {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("McpSettingsControls").finish_non_exhaustive()
    }
}

fn message(error: McpControlError) -> String {
    error.message().to_owned()
}

impl McpSettingsControls {
    /// Controls over `manager`, reading and writing secrets through `store` and publishing saved
    /// records through `publish`. `confirm` is the launch review a card approval runs.
    pub fn new(
        manager: Arc<McpManager>,
        store: Arc<dyn McpSecretStore>,
        publish: McpPublish,
        confirm: Arc<dyn McpLaunchConfirm>,
    ) -> Self {
        let host = McpPresetHost::current();
        let deps = Arc::new(ManagerControlDeps {
            manager: Arc::clone(&manager),
            store: Arc::clone(&store),
            publish: Arc::clone(&publish),
            confirm,
            owner: McpControlOwner::new(),
        });
        Self { manager, store, publish, controls: McpControls::new(deps, host.clone()), host }
    }

    /// Values typed into `config.json` by hand move into the secrets store. Those that can't yet are
    /// tried again when the connectors are next listed.
    pub fn seal_plaintext_fields(&self) {
        if let Err(error) = self.manager.seal_plaintext_fields(self.store.as_ref(), None, &self.publish, false) {
            eprintln!("aiden: could not move connector values into the key store: {error}");
        }
    }

    /// `mcp:testDraft`: never runs a saved command that is not approved on this device.
    pub fn test_draft(&self, draft: &McpServer, api_key: Option<&str>) -> Result<McpStatusView, String> {
        let value = draft.to_value();
        let key = api_key.map(Value::from);
        let status =
            self.manager.run_on_runtime(|| self.controls.test_draft(EVENT, &value, key.as_ref())).map_err(message)?;
        Ok(McpStatusView {
            connected: status.connected,
            tool_count: status.tool_count,
            tools: status.tools,
            server_capabilities: status.server_capabilities,
            error: status.error,
            authorized: status.authorized,
            needs_sign_in: status.needs_sign_in,
            has_session: status.has_session,
        })
    }

    /// `mcp:save` (`saveConfiguredMcpServer`).
    pub fn save(&self, server: &McpServer, request: McpSaveRequest) -> Result<McpServer, String> {
        assert_mcp_preset_server(server, &self.host)?;
        let confirm = EditorShownLaunch { draft: server.clone() };
        let saved =
            self.manager.save_configured_server(self.store.as_ref(), server, request, &confirm, &self.publish)?;
        if request.approve_launch {
            self.manager.recent_failures.clear(&saved.id);
        }
        Ok(saved)
    }

    /// A caller that removed the server without the journal (tests, or a repair path): the
    /// removed server's stored env/header values, sign-in, grant, preset key and launch approval
    /// go immediately (`pendingMcpCredentialCleanupForRemove`'s resolution).
    pub fn forget_removed(&self, server_id: &str) -> Result<(), String> {
        prune_field_secrets(self.store.as_ref(), server_id, None)?;
        // A removed server resolves to "gone": its sign-in, grant and preset key go too.
        self.manager.clear_stale_credentials(self.store.as_ref(), server_id, true, true)?;
        self.manager.run_on_runtime(|| self.manager.approvals.forget(server_id))
    }

    /// `mcp:remove`: journal the removal before the config publication, publish the removal, then
    /// reconcile (the sign-in, provider grant, preset key and now-unreferenced field values leave
    /// secure storage; the journal is cleared last). A crash after the publication leaves the
    /// journal for [`McpManager::reconcile_pending_credential_cleanup`] at the next launch.
    pub fn remove(&self, server_id: &str, remove: &dyn Fn() -> Result<(), String>) -> Result<(), String> {
        // An earlier pending cleanup finishes first so this record never overwrites it.
        self.manager.reconcile_pending_credential_cleanup(self.store.as_ref())?;
        let current = self.manager.configured(server_id);
        let pending = aiden_mcp_oauth::cleanup::pending_mcp_credential_cleanup_for_remove(current.as_ref(), server_id);
        let journal = self.manager.cleanup_journal();
        if let (Some(journal), Some(pending)) = (journal.as_ref(), pending.as_ref()) {
            journal.write(pending)?;
        }
        self.manager.disconnect(server_id);
        remove()?;
        if journal.is_some() {
            self.manager.reconcile_pending_credential_cleanup(self.store.as_ref())?;
        } else {
            self.forget_removed(server_id)?;
        }
        self.manager.run_on_runtime(|| self.manager.approvals.forget(server_id))
    }

    /// `mcp:launchApprovals`.
    pub fn launch_approvals(&self) -> Result<Vec<McpLaunchApprovalView>, String> {
        let pending = self.manager.run_on_runtime(|| self.controls.launch_approvals(EVENT)).map_err(message)?;
        let servers = self.manager.configured_servers();
        Ok(pending
            .into_iter()
            .map(|approval| {
                let env = servers
                    .iter()
                    .find(|server| server.id == approval.server_id)
                    .map(|server| stored_env_for_approval(self.store.as_ref(), server))
                    .unwrap_or_default();
                McpLaunchApprovalView { approval, env }
            })
            .collect())
    }

    /// `mcp:approveLaunch`: approves only the launch with the fingerprint the person was shown.
    pub fn approve_launch(&self, server_id: &str, fingerprint: &str) -> Result<(), String> {
        let id = Value::from(server_id);
        let fingerprint = Value::from(fingerprint);
        self.manager
            .run_on_runtime(|| self.controls.approve_launch(EVENT, Some(&id), Some(&fingerprint)))
            .map_err(message)
    }

    /// `mcp:dependents`.
    pub fn dependents(&self, server_id: &str) -> Result<McpServerDependents, String> {
        let id = Value::from(server_id);
        self.manager.run_on_runtime(|| self.controls.dependents(EVENT, Some(&id))).map_err(message)
    }

    /// `mcp:macAppStatus`.
    pub fn mac_app_status(&self, preset_id: &str) -> Result<McpMacAppStatus, String> {
        let id = Value::from(preset_id);
        self.manager.run_on_runtime(|| self.controls.mac_app_status(EVENT, Some(&id))).map_err(message)
    }

    /// `mcp:openMacApp`: only because the person chose Open.
    pub fn open_mac_app(&self, preset_id: &str) -> Result<(), String> {
        let id = Value::from(preset_id);
        self.manager.run_on_runtime(|| self.controls.open_mac_app(EVENT, Some(&id))).map_err(message)
    }

    /// `mcp:authorize`.
    pub fn authorize(&self, server: &McpServer) -> Result<McpAuthorizeOutcome, String> {
        let value = server.to_value();
        self.manager.run_on_runtime(|| self.controls.authorize(EVENT, &value)).map_err(message)
    }

    /// `mcp:cancelAuthorize`.
    pub fn cancel_authorize(&self, server_id: &str) -> Result<bool, String> {
        self.controls.cancel_authorize(EVENT, Some(&Value::from(server_id))).map_err(message)
    }

    /// `mcp:signOut`.
    pub fn sign_out(&self, server_id: &str) -> Result<(), String> {
        let id = Value::from(server_id);
        self.manager.run_on_runtime(|| self.controls.sign_out(EVENT, Some(&id))).map_err(message)
    }

    /// `mcp:presets` (`buildMcpPresetStates`).
    pub fn presets(&self) -> Vec<McpPresetStateRecord> {
        let servers = self.manager.configured_servers();
        let presets = aiden_mcp::catalog::connector_catalog();
        let ports = PresetPorts { store: self.store.as_ref(), host: self.host.clone(), manager: self.manager.as_ref() };
        self.manager.run_on_runtime(|| build_mcp_preset_states(&presets, &servers, &ports))
    }
}
