//! Desktop portable credential snapshot listener (`main/index.ts`
//! `reloadAndReconcilePortableConfig` + `setPortableCredentialSnapshotListener`).
//!
//! Installs a [`LastSafeSnapshotReload`] listener on [`PortableCredentialSnapshot`] so every
//! app-authored portable config mutation (`skills:save`, `skills:remove`, `mcp:save`, `mcp:remove`)
//! runs through [`PortableCredentialSnapshot::mutate_and_sync`] and reconciles external provider
//! and MCP credential transitions against the authoritative portable config. An edit made outside
//! Aiden is read when the window comes to the front ([`read_outside_edits`]).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use aiden_chat_orchestration::mcp::McpManager;
use aiden_chat_orchestration::mcp::controls::MAX_FIELD_SECRET_RECORD_CHARS;
use aiden_config::credential_snapshot::{CredentialSnapshotError, PortableCredentialSnapshot};
use aiden_config::{LastSafeSnapshotReload, PortableConfigStores, PortableConfigWatcher};
use aiden_json::Value;
use aiden_mcp::secrets::{
    mcp_field_secret_id, mcp_field_secret_references_changed, parse_mcp_field_secret_record,
    prune_mcp_field_secret_record, serialize_mcp_field_secret_record,
};
use aiden_mcp::server::McpServer;
use aiden_secrets::provider_key_policy::{provider_transition_needs_credential_access, same_provider_connection};
use aiden_secrets::provider_keys::{ProviderConnection, ProviderKeyStore};
use aiden_settings_service::ConfigStore;
use serde::Serialize;

use crate::app::{App, AppEvent, UiEvent};

/// String error wrapper that implements `From<CredentialSnapshotError>` for `mutate_and_sync`.
#[derive(Debug)]
pub struct SnapshotMutErr(pub String);

impl From<CredentialSnapshotError> for SnapshotMutErr {
    fn from(error: CredentialSnapshotError) -> Self {
        Self(error.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct ProviderCredentialSnapshot {
    id: String,
    kind: String,
    base_url: String,
    needs_key: bool,
}

impl ProviderCredentialSnapshot {
    /// `providerConnectionSnapshot`.
    fn connection(&self) -> ProviderConnection {
        ProviderConnection {
            id: self.id.clone(),
            kind: self.kind.clone(),
            base_url: self.base_url.clone(),
            needs_key: self.needs_key,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize)]
struct PortableCredentialState {
    providers: Vec<ProviderCredentialSnapshot>,
    mcp_servers: Vec<Value>,
}

/// TS `portableCredentialSnapshot()` rejects when the config cannot be read, so no transition is
/// reconciled. This reader cannot fail, so an unreadable config repeats the last state it read
/// (no transition) instead of an empty one, which would read as every provider and MCP server
/// being removed and delete their stored secrets.
fn read_portable_credential_state(
    stores: &PortableConfigStores,
    last_read: &std::sync::Mutex<Option<PortableCredentialState>>,
) -> PortableCredentialState {
    let mut last_read = last_read.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let Ok(doc) = stores.portable.load() else {
        return last_read.clone().unwrap_or_default();
    };
    let state = portable_credential_state(&doc);
    *last_read = Some(state.clone());
    state
}

fn portable_credential_state(doc: &Value) -> PortableCredentialState {
    let providers = doc
        .get("providers")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let obj = item.as_object()?;
                    let id = obj.get("id").and_then(Value::as_str)?.to_owned();
                    let kind = obj.get("kind").and_then(Value::as_str).unwrap_or_default().to_owned();
                    let base_url = obj.get("baseUrl").and_then(Value::as_str).unwrap_or_default().to_owned();
                    let needs_key = obj.get("needsKey").and_then(Value::as_bool).unwrap_or(false);
                    Some(ProviderCredentialSnapshot { id, kind, base_url, needs_key })
                })
                .collect()
        })
        .unwrap_or_default();
    let mcp_servers =
        aiden_chat_orchestration::mcp::load_mcp_servers_from_value(doc).into_iter().map(|s| s.to_value()).collect();
    PortableCredentialState { providers, mcp_servers }
}

fn reconcile_external_provider_credentials(
    previous: &[ProviderCredentialSnapshot],
    current: &[ProviderCredentialSnapshot],
    key_store: &ProviderKeyStore,
) {
    let prev_by_id: BTreeMap<&str, &ProviderCredentialSnapshot> = previous.iter().map(|p| (p.id.as_str(), p)).collect();
    let curr_by_id: BTreeMap<&str, &ProviderCredentialSnapshot> = current.iter().map(|p| (p.id.as_str(), p)).collect();
    let ids: BTreeSet<&str> = prev_by_id.keys().chain(curr_by_id.keys()).copied().collect();
    for id in ids {
        let before = prev_by_id.get(id).map(|provider| provider.connection());
        let after = curr_by_id.get(id).map(|provider| provider.connection());
        let unchanged = match after.as_ref() {
            Some(after) => same_provider_connection(before.as_ref(), after),
            None => before.is_none(),
        };
        if unchanged || !provider_transition_needs_credential_access(before.as_ref(), after.as_ref()) {
            continue;
        }
        let desired = after.map(|connection| connection.binding());
        if let Err(error) = key_store.reconcile_provider_key_quarantine(id, desired.as_deref()) {
            eprintln!("aiden: portable provider credential reconciliation failed for {id}: {error}");
        }
    }
}

fn prune_stored_mcp_field_secrets(server_id: &str, after: Option<&McpServer>, key_store: &ProviderKeyStore) {
    let secret_id = mcp_field_secret_id(server_id);
    if after.is_none() {
        if let Err(error) = key_store.delete_key_guarded(&secret_id, &|| true) {
            eprintln!("aiden: could not delete MCP field secrets for {server_id}: {error}");
        }
        return;
    }
    let existing = match key_store.get_key_strict(&secret_id) {
        Ok(Some(value)) => Some(value.to_string()),
        Ok(None) => None,
        Err(error) => {
            eprintln!("aiden: could not read MCP field secrets for {server_id}: {error}");
            return;
        }
    };
    let parsed = match parse_mcp_field_secret_record(existing.as_deref()) {
        Ok(record) => record,
        Err(error) => {
            eprintln!("aiden: could not parse MCP field secrets for {server_id}: {error}");
            return;
        }
    };
    let Some(record) = parsed else {
        return;
    };
    match prune_mcp_field_secret_record(&record, after) {
        Some(pruned) => {
            let serialized = serialize_mcp_field_secret_record(&pruned);
            if let Err(error) = key_store.set_internal_key(&secret_id, &serialized, MAX_FIELD_SECRET_RECORD_CHARS) {
                eprintln!("aiden: could not update MCP field secrets for {server_id}: {error}");
            }
        }
        None => {
            if let Err(error) = key_store.delete_key_guarded(&secret_id, &|| true) {
                eprintln!("aiden: could not prune MCP field secrets for {server_id}: {error}");
            }
        }
    }
}

fn reconcile_external_mcp_credentials(
    previous: &[Value],
    current: &[Value],
    key_store: &ProviderKeyStore,
    mcp: &McpManager,
) {
    let prev_servers: Vec<McpServer> = previous.iter().map(McpServer::from_value).collect();
    let curr_servers: Vec<McpServer> = current.iter().map(McpServer::from_value).collect();
    for before in &prev_servers {
        let after = curr_servers.iter().find(|s| s.id == before.id);
        let changed = after.is_none_or(|a| a != before);
        if !changed {
            continue;
        }
        mcp.disconnect(&before.id);
        if mcp_field_secret_references_changed(before, after) {
            prune_stored_mcp_field_secrets(&before.id, after, key_store);
        }
    }
}

/// Builds the desktop [`PortableCredentialSnapshot`] and installs its [`LastSafeSnapshotReload`]
/// listener (`setPortableCredentialSnapshotListener(() => reloadAndReconcilePortableConfig.syncCurrent())`).
///
/// `snapshot` is the app's one shared instance (`ProviderServices::credential_snapshot`, also
/// `Services::credential_snapshot`); the listener is installed on it exactly once.
pub fn install(
    snapshot: Arc<PortableCredentialSnapshot>,
    stores: Arc<PortableConfigStores>,
    config: Arc<ConfigStore>,
    key_store: Arc<ProviderKeyStore>,
    mcp: Arc<McpManager>,
) -> Arc<PortableCredentialSnapshot> {
    let safe_config = Arc::clone(&config);
    let read_stores = Arc::clone(&stores);
    let reload_stores = Arc::clone(&stores);
    // Weak: the manager holds the provider sign-in, which holds this snapshot and its listener.
    let mcp = Arc::downgrade(&mcp);
    let last_read = std::sync::Mutex::new(None);
    let reload = Arc::new(LastSafeSnapshotReload::new(
        move || safe_config.portable_config_safe_for_credential_reconciliation(false).unwrap_or(false),
        move || read_portable_credential_state(&read_stores, &last_read),
        move || reload_stores.portable.reload().unwrap_or(false),
        move |previous, current| {
            reconcile_external_provider_credentials(&previous.providers, &current.providers, &key_store);
            if let Some(mcp) = mcp.upgrade() {
                reconcile_external_mcp_credentials(&previous.mcp_servers, &current.mcp_servers, &key_store, &mcp);
            }
        },
    ));
    let from_disk = Arc::clone(&reload);
    snapshot.set_reload(move || from_disk.run().map_err(|error| CredentialSnapshotError(error.to_string())));
    snapshot.set_listener(move || reload.sync_current().map_err(|error| CredentialSnapshotError(error.to_string())));
    // Seed the initial safe baseline if the portable config is already readable.
    drop(snapshot.sync());
    snapshot
}

/// `createPortableConfigWatcher`, for the window's focus: reads `~/.aiden/config.json` again on a
/// thread of its own. When somebody edited it, plain-text connector values go into the key store,
/// and the window shows what the file says now ([`App::config_changed_outside`]).
pub(crate) fn read_outside_edits(app: &App) {
    let services = &app.services;
    let watcher = services.config_watcher.get_or_init(|| {
        let snapshot = Arc::clone(&services.credential_snapshot);
        let controls = crate::hosts::mcp_controls::mcp_controls(app);
        let ui = services.ui.clone();
        Arc::new(PortableConfigWatcher::new(
            move || snapshot.reload(),
            move || {
                aiden_skills::invalidate_skill_discovery_cache();
                controls.seal_plaintext_fields();
                ui.send(UiEvent::App(AppEvent::ConfigChangedOutside));
            },
            |error| eprintln!("aiden: an outside edit of config.json could not be taken over: {error}"),
        ))
    });
    let watcher = Arc::clone(watcher);
    std::thread::spawn(move || watcher.refresh());
}

impl App {
    /// `app:config-externally-changed`: shows what `config.json` says now. Workspaces and the other
    /// settings are not in that file.
    pub(crate) fn config_changed_outside(&mut self) {
        self.app_controls_changed();
        self.reload_agent_slider();
        self.reload_providers();
        self.sync();
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly")]
mod tests {
    use std::collections::BTreeMap;

    use aiden_core::{EnvSnapshot, Platform};
    use aiden_feature_settings::SettingsHost as _;
    use aiden_feature_settings::mcp::{McpHostCall, McpSaveOptions};
    use aiden_json::json;
    use aiden_mcp::secrets::mcp_field_secret_id;
    use aiden_mcp::server::{McpServer, McpTransport};
    use tempfile::TempDir;

    use crate::app::App;
    use crate::launch::{bootstrap, launch_env, test_profile};
    use crate::providers::services::install_memory_keyring_for_test;

    fn test_app(temp: &TempDir) -> App {
        install_memory_keyring_for_test();
        let paths = test_profile(temp.path());
        std::fs::create_dir_all(paths.user_data.join("chats")).unwrap();
        bootstrap(&paths).unwrap();
        let env = launch_env(&EnvSnapshot::default(), Platform::MacOs, (1280.0, 800.0));
        App::new(paths, env)
    }

    #[test]
    fn skill_save_and_remove_reconcile_external_mcp_field_secret_removal() {
        let temp = TempDir::new().unwrap();
        let mut app = test_app(&temp);

        // Save an MCP server with a sealed header secret via the desktop settings host.
        let server = McpServer {
            id: "snap-remote".to_owned(),
            name: "Snap Remote".to_owned(),
            transport: McpTransport::Http,
            url: Some("https://mcp.example.com/mcp".to_owned()),
            headers: BTreeMap::from([("Authorization".to_owned(), "Bearer top-secret-token".to_owned())]),
            enabled: true,
            ..McpServer::default()
        };
        let saved = match app.mcp_save(&server, McpSaveOptions { approve_launch: false, from_editor: false }) {
            McpHostCall::Ready(result) => result.expect("mcp_save succeeds"),
            McpHostCall::Pending => panic!("desktop mcp_save is synchronous"),
        };
        let secret_id = mcp_field_secret_id(&saved.id);
        assert!(
            app.services.provider_services.key_store.get_key_strict(&secret_id).unwrap().is_some(),
            "mcp_save sealed the header into the key store"
        );

        // Simulate an external edit to config.json that drops the MCP server behind Aiden's back.
        app.services
            .stores
            .portable
            .update(
                |doc| {
                    if let Some(arr) = doc
                        .as_object_mut()
                        .and_then(|o| o.get_mut("mcpServers"))
                        .and_then(aiden_json::Value::as_array_mut)
                    {
                        arr.clear();
                    }
                    Ok(())
                },
                &|| true,
                None,
            )
            .unwrap();

        // Saving a skill routes through PortableCredentialSnapshot::mutate_and_sync, whose baseline
        // sync reconciles the external MCP removal and prunes the orphaned field secret.
        let skill = json!({
            "id": "skill-snap-1",
            "name": "Snapshot Skill",
            "description": "Triggers credential snapshot sync",
            "instructions": "Verify reconciliation.",
            "enabled": true
        });
        crate::turns::skills::save_skill(&mut app, &skill).expect("save_skill succeeds");
        assert!(
            app.services.provider_services.key_store.get_key_strict(&secret_id).unwrap().is_none(),
            "mutate_and_sync baseline/reconcile pruned the externally removed MCP server's field secret"
        );

        // Removing the skill also runs cleanly through mutate_and_sync.
        crate::turns::skills::remove_skill(&mut app, "skill-snap-1").expect("remove_skill succeeds");
    }

    /// No request may reach the network from these tests.
    struct NoNetwork;
    impl aiden_providers::http::HttpFetch for NoNetwork {
        fn fetch(
            &self,
            _request: &aiden_providers::http::FetchRequest,
        ) -> Result<aiden_providers::http::FetchResponse, aiden_providers::http::FetchError> {
            panic!("provider save/remove must not fetch");
        }
    }

    fn saved_sealed_mcp_server(app: &mut App, id: &str) -> String {
        let server = McpServer {
            id: id.to_owned(),
            name: "Snap Remote".to_owned(),
            transport: McpTransport::Http,
            url: Some("https://mcp.example.com/mcp".to_owned()),
            headers: BTreeMap::from([("Authorization".to_owned(), "Bearer top-secret-token".to_owned())]),
            enabled: true,
            ..McpServer::default()
        };
        match app.mcp_save(&server, McpSaveOptions { approve_launch: false, from_editor: false }) {
            McpHostCall::Ready(result) => result.expect("mcp_save succeeds"),
            McpHostCall::Pending => panic!("desktop mcp_save is synchronous"),
        };
        let secret_id = mcp_field_secret_id(id);
        assert!(app.services.provider_services.key_store.get_key_strict(&secret_id).unwrap().is_some());
        secret_id
    }

    fn remove_mcp_servers_externally(app: &App) {
        app.services
            .stores
            .portable
            .update(
                |doc| {
                    if let Some(arr) = doc
                        .as_object_mut()
                        .and_then(|o| o.get_mut("mcpServers"))
                        .and_then(aiden_json::Value::as_array_mut)
                    {
                        arr.clear();
                    }
                    Ok(())
                },
                &|| true,
                None,
            )
            .unwrap();
    }

    /// TS `saveProviderWithCredentialRotation` / `removeProviderWithCredentialCleanup` run inside
    /// `mutatePortableConfigAndSync`: a provider save first reconciles an unrelated external edit.
    #[test]
    fn provider_save_and_remove_run_through_the_shared_snapshot_bracket() {
        use aiden_feature_providers::{ProvidersReply, ProvidersRequest};
        use aiden_provider_prefs::types::Provider;

        let temp = TempDir::new().unwrap();
        let mut app = test_app(&temp);
        assert!(
            std::sync::Arc::ptr_eq(
                &app.services.credential_snapshot,
                &app.services.provider_services.credential_snapshot
            ),
            "providers and settings share the one snapshot whose listener is installed"
        );
        let discovery = aiden_providers::discovery::ModelDiscovery::new(
            std::sync::Arc::new(NoNetwork),
            std::sync::Arc::new(aiden_core::FakeClock::new(1_767_225_600_000)),
        );

        let secret_id = saved_sealed_mcp_server(&mut app, "snap-provider-save");
        remove_mcp_servers_externally(&app);
        let provider = Provider {
            id: "custom:snap".to_owned(),
            kind: "openai".to_owned(),
            label: "Snap Box".to_owned(),
            base_url: "http://127.0.0.1:8080/v1".to_owned(),
            models: vec!["local-model".to_owned()],
            default_model: Some("local-model".to_owned()),
            needs_key: false,
            deployment: Some("local".to_owned()),
            ..Provider::default()
        };
        let reply = crate::providers::answer_request(
            &app.services.provider_services,
            &discovery,
            ProvidersRequest::Save { provider, api_key: None },
        );
        assert!(matches!(reply, ProvidersReply::Provider(Ok(_))), "provider save succeeds");
        assert!(
            app.services.provider_services.key_store.get_key_strict(&secret_id).unwrap().is_none(),
            "the provider save's baseline sync reconciled the external MCP removal"
        );

        let secret_id = saved_sealed_mcp_server(&mut app, "snap-provider-remove");
        remove_mcp_servers_externally(&app);
        let reply = crate::providers::answer_request(
            &app.services.provider_services,
            &discovery,
            ProvidersRequest::Remove { provider_id: "custom:snap".to_owned() },
        );
        assert!(matches!(reply, ProvidersReply::Removed(Ok(()))), "provider remove succeeds");
        assert!(
            app.services.provider_services.key_store.get_key_strict(&secret_id).unwrap().is_none(),
            "the provider removal's baseline sync reconciled the external MCP removal"
        );
    }
}
