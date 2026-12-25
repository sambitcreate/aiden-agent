//! Settings → Connectors' `mcp:*` controls (`main/handlers/mcp-controls.ts`, `phase2.ts`,
//! `main/services/mcp-server-save.ts`) over [`aiden_chat_orchestration::mcp::McpManager`].
//!
//! Env and header values are stored in `aiden_secrets::ProviderKeyStore` under
//! `mcp-fields:<server id>`; `config.json` keeps only `aiden-secret:v1:` markers.

use std::sync::Arc;

use aiden_chat_orchestration::mcp::controls::{ApprovalCardShown, McpPublish, McpSecretStore, McpSettingsControls};
use aiden_feature_settings::mcp::{McpHostCall, McpMacAppStatusView, McpProbe, McpWatchInspectResult};
use aiden_json::Value;
use aiden_mcp::server::McpServer;
use aiden_mcp::status::McpStatusView;
use aiden_secrets::provider_keys::ProviderKeyStore;

use crate::app::{App, AppEvent, UiEvent};

/// [`McpSecretStore`] over the desktop's encrypted provider key store.
pub struct ProviderKeyStoreMcpSecrets(pub Arc<ProviderKeyStore>);

impl McpSecretStore for ProviderKeyStoreMcpSecrets {
    fn get_strict(&self, id: &str) -> Result<Option<String>, String> {
        self.0.get_key_strict(id).map(|value| value.map(|value| value.to_string())).map_err(|err| err.to_string())
    }

    fn set_internal(&self, id: &str, value: &str, max_chars: usize) -> Result<(), String> {
        self.0.set_internal_key(id, value, max_chars).map_err(|err| err.to_string())
    }

    fn delete(&self, id: &str, is_current: &dyn Fn() -> bool) -> Result<(), String> {
        self.0.delete_key_guarded(id, is_current).map_err(|err| err.to_string())
    }

    fn provider_key(&self, id: &str, binding: &str) -> Option<String> {
        self.0.get_provider_key(id, binding).map(|key| key.to_string())
    }

    fn legacy_provider_key(&self, id: &str, binding: &str) -> Option<String> {
        self.0.get_or_bind_legacy_provider_key(id, binding).map(|key| key.to_string())
    }
}

/// The desktop's MCP secrets store (also what turn connections resolve markers through).
pub fn mcp_secret_store(app: &App) -> Arc<dyn McpSecretStore> {
    Arc::new(ProviderKeyStoreMcpSecrets(Arc::clone(&app.services.provider_services.key_store)))
}

/// `providerCredentialSource()`: one read of the credential Aiden stores for a built-in provider,
/// plus the fingerprint that was opted in. It never merges a model provider's headers, base URL or
/// environment into the connector.
struct DesktopProviderCredentialSource {
    services: crate::providers::services::ProviderServices,
    store: Arc<dyn McpSecretStore>,
}

impl aiden_mcp_oauth::provider_auth::McpProviderCredentialSource for DesktopProviderCredentialSource {
    fn is_builtin(&self, provider_id: &str) -> bool {
        crate::providers::services::is_builtin(provider_id)
    }

    fn stored_credential(
        &self,
        provider_id: &str,
    ) -> Result<Option<aiden_mcp_oauth::provider_auth::McpProviderStoredCredential>, String> {
        use aiden_mcp_oauth::provider_auth::McpProviderStoredCredential;
        let credential = self.services.pi_credentials.read(provider_id, None).map_err(|error| error.to_string())?;
        let Some(credential) = credential else { return Ok(None) };
        Ok(match credential.get("type").and_then(Value::as_str) {
            Some("oauth") => Some(McpProviderStoredCredential::OAuth),
            Some("api_key") => Some(McpProviderStoredCredential::ApiKey(
                credential.get("key").and_then(Value::as_str).map(str::to_owned),
            )),
            _ => None,
        })
    }

    fn shared_fingerprint(&self, provider_id: &str) -> Result<Option<String>, String> {
        let record = self.store.get_strict(aiden_mcp_oauth::provider_auth::MCP_PROVIDER_KEY_SHARING_KEY)?;
        Ok(aiden_mcp_oauth::provider_auth::parse_mcp_provider_key_sharing(record.as_deref()).get(provider_id).cloned())
    }
}

/// Install provider-key sharing (`mcp-provider-auth.ts`): the opt-in record, the grants and the
/// token read a provider-authenticated connection performs on every request.
pub fn install_provider_auth(
    services: &crate::providers::services::ProviderServices,
    mcp: &Arc<aiden_chat_orchestration::mcp::McpManager>,
) {
    let store: Arc<dyn McpSecretStore> = Arc::new(ProviderKeyStoreMcpSecrets(Arc::clone(&services.key_store)));
    let source = Arc::new(DesktopProviderCredentialSource { services: services.clone(), store: Arc::clone(&store) });
    mcp.install_provider_auth(Arc::new(aiden_chat_orchestration::mcp::provider_auth::McpProviderAuthService::new(
        store, source,
    )));
}

/// `providers:list` + `mcpProviderKeySharingIds`: the built-in providers a custom connector may use
/// the key of, as the Connectors editor's provider picker and the Providers key-sharing row see
/// them. A replaced key, a sign-in, a logout or a turned-off opt-in no longer matches.
pub fn shareable_providers(app: &App) -> Vec<aiden_feature_settings::mcp::McpShareableProviderView> {
    let Some(auth) = app.services.mcp.provider_auth() else { return Vec::new() };
    let types: std::collections::BTreeMap<String, String> = app
        .services
        .provider_services
        .pi_credentials
        .list(None)
        .map(|infos| infos.into_iter().map(|info| (info.provider_id, info.credential_type)).collect())
        .unwrap_or_default();
    aiden_providers::provider_list::builtin_provider_records(&|_| false)
        .into_iter()
        .map(|provider| {
            let credential_type = types.get(&provider.id).cloned();
            aiden_feature_settings::mcp::McpShareableProviderView {
                has_key: app.services.provider_services.has_stored_key(&provider),
                is_builtin: true,
                connector_key_sharing: credential_type.as_deref() == Some("api_key") && auth.is_shared(&provider.id),
                id: provider.id,
                label: provider.label,
                credential_type,
            }
        })
        .collect()
}

/// `configStore.saveMcpServer`: replace or append the record in portable `config.json`.
fn portable_publish(app: &App) -> McpPublish {
    let stores = Arc::clone(&app.services.stores);
    Arc::new(move |server: &McpServer| {
        let value = server.to_value();
        stores
            .portable
            .update(
                |doc| {
                    if let Some(obj) = doc.as_object_mut() {
                        if obj.get("mcpServers").is_none() {
                            obj.insert("mcpServers".to_owned(), Value::Array(Vec::new()));
                        }
                        if let Some(arr) = obj.get_mut("mcpServers").and_then(Value::as_array_mut) {
                            if let Some(slot) =
                                arr.iter_mut().find(|item| item.get("id").and_then(Value::as_str) == Some(&server.id))
                            {
                                *slot = value.clone();
                            } else {
                                arr.push(value.clone());
                            }
                        }
                    }
                    Ok(())
                },
                &|| true,
                None,
            )
            .map(|_| ())
            .map_err(|err| err.to_string())
    })
}

/// The controls for one Settings call.
pub fn mcp_controls(app: &App) -> McpSettingsControls {
    McpSettingsControls::new(
        Arc::clone(&app.services.mcp),
        mcp_secret_store(app),
        portable_publish(app),
        Arc::new(ApprovalCardShown),
    )
}

/// `mcp:authorize` off the UI thread: the result comes back as `AppEvent::McpAuthorizeFinished`.
pub(crate) fn start_authorize(app: &App, server: &aiden_mcp::server::McpServer) {
    let controls = mcp_controls(app);
    let ui = app.services.ui.clone();
    let mcp = Arc::clone(&app.services.mcp);
    let server = server.clone();
    std::thread::spawn(move || {
        let result = controls.authorize(&server).map(|outcome| aiden_feature_settings::mcp::McpAuthorizeResult {
            authorized: outcome.authorized,
            connection_error: outcome.connection_error,
        });
        if result.is_ok() {
            mcp.prewarm(Some(&server.id));
        }
        ui.send(crate::app::UiEvent::App(crate::app::AppEvent::McpAuthorizeFinished { server_id: server.id, result }));
    });
}

/// `mcp:status` or `mcp:testDraft` off the UI thread: the result comes back as
/// `AppEvent::McpCheckFinished`, for the control that asked.
pub(crate) fn start_probe(
    app: &App,
    probe: &McpProbe,
    check: impl FnOnce() -> Result<McpStatusView, String> + Send + 'static,
) -> McpHostCall<McpStatusView> {
    let ui = app.services.ui.clone();
    let probe = probe.clone();
    std::thread::spawn(move || {
        let result = check();
        ui.send(UiEvent::App(AppEvent::McpCheckFinished(McpCheckFinished::Probe { probe, result })));
    });
    McpHostCall::Pending
}

/// `mcp:inspectComposioWatch` off the UI thread: the outcome arrives as
/// `AppEvent::McpCheckFinished`.
pub(crate) fn start_composio_check(
    app: &App,
    calendar_read: bool,
    check: impl FnOnce() -> Result<McpWatchInspectResult, String> + Send + 'static,
) -> McpHostCall<McpWatchInspectResult> {
    let ui = app.services.ui.clone();
    std::thread::spawn(move || {
        let result = check();
        ui.send(UiEvent::App(AppEvent::McpCheckFinished(McpCheckFinished::Composio { calendar_read, result })));
    });
    McpHostCall::Pending
}

/// `mcp:macAppStatus` off the UI thread, after `mcp:openMacApp` with `open`: each asks system tools
/// that can take seconds. The outcome arrives as `AppEvent::McpCheckFinished`.
pub(crate) fn start_mac_app_check(
    app: &App,
    preset_id: &str,
    run: u64,
    open: bool,
) -> McpHostCall<McpMacAppStatusView> {
    let controls = mcp_controls(app);
    let ui = app.services.ui.clone();
    let preset_id = preset_id.to_owned();
    std::thread::spawn(move || {
        let opened = if open { controls.open_mac_app(&preset_id) } else { Ok(()) };
        let result = opened.map(|()| {
            controls.mac_app_status(&preset_id).map_or_else(
                |_| McpMacAppStatusView::default(),
                |status| McpMacAppStatusView {
                    supported: status.supported,
                    installed: status.installed,
                    open: status.open,
                    command: status.command,
                },
            )
        });
        ui.send(UiEvent::App(AppEvent::McpCheckFinished(McpCheckFinished::MacApp { run, result })));
    });
    McpHostCall::Pending
}

/// What a Settings → Connectors check found, on its way back to the window.
#[derive(Debug)]
pub enum McpCheckFinished {
    Probe { probe: McpProbe, result: Result<McpStatusView, String> },
    Composio { calendar_read: bool, result: Result<McpWatchInspectResult, String> },
    MacApp { run: u64, result: Result<McpMacAppStatusView, String> },
}

impl McpCheckFinished {
    /// Shows the outcome wherever the check was started.
    pub(crate) fn settle(self, app: &mut App, tx: &mut rune::Tx) {
        use aiden_feature_settings::SettingsHost as _;
        match self {
            Self::Probe { probe, result } => aiden_feature_settings::mcp::finish_probe(app, probe, result, tx),
            Self::MacApp { run, result } => aiden_feature_settings::mcp::finish_mac_app_check(app, run, result),
            Self::Composio { calendar_read: true, result } => {
                app.settings_ui_mut().mcp.finish_composio_calendar(result);
            }
            Self::Composio { calendar_read: false, result } => {
                app.settings_ui_mut().mcp.finish_composio_watch(result);
            }
        }
        app.sync();
    }
}

/// `prewarmMcpServers(servers)` off the UI thread: connects `server_id`, or every enabled server.
/// Settings hears each one through `AppEvent::McpStatusChanged`.
pub(crate) fn prewarm(app: &App, server_id: Option<&str>) {
    let mcp = Arc::clone(&app.services.mcp);
    let server_id = server_id.map(str::to_owned);
    drop(std::thread::spawn(move || mcp.prewarm(server_id.as_deref())));
}

/// A connector was saved, removed, signed in or out, or its key changed: open chats read again what
/// their cards say about it. Its live status alone does not tell, because a connector without a
/// connection sends none.
pub(crate) fn connections_changed(app: &mut App) {
    app.app_controls.proposals.sign_ins_changed();
    app.services.bots.runtime.refresh_connect_cards();
}

/// Settle a finished `mcp:authorize` on whichever dialog started it (the custom connector editor
/// or the preset setup dialog).
pub(crate) fn finish_authorize(
    app: &mut App,
    server_id: &str,
    result: Result<aiden_feature_settings::mcp::McpAuthorizeResult, String>,
) {
    use aiden_feature_settings::SettingsHost as _;
    connections_changed(app);
    if crate::app_proposals::sign_in_finished(app, server_id, &result) {
        return;
    }
    let editor = app.settings_ui().mcp.editing.as_ref().is_some_and(|ed| ed.original.id == server_id && ed.authorizing);
    if editor {
        aiden_feature_settings::mcp::view::finish_editor_authorize(app, result);
    } else {
        aiden_feature_settings::mcp::view::finish_preset_authorize(app, result);
    }
    app.sync();
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly")]
mod tests {
    use super::*;
    use crate::launch::{bootstrap, launch_env, test_profile};
    use crate::providers::services::install_memory_keyring_for_test;
    use aiden_chat_orchestration::mcp::controls::McpSaveRequest;
    use aiden_core::{EnvSnapshot, Platform};
    use aiden_feature_settings::SettingsHost as _;
    use aiden_feature_settings::mcp::McpSaveOptions;
    use aiden_mcp::credentials::mcp_preset_key_binding;
    use aiden_mcp::presets::{McpPresetHost, get_mcp_preset, preset_secret_id, server_from_preset};
    use aiden_mcp::secrets::{is_mcp_field_secret_marker, mcp_field_secret_id, mcp_stdio_launch_fingerprint};
    use aiden_mcp::server::McpTransport;
    use std::collections::BTreeMap;
    use std::path::Path;
    use tempfile::TempDir;

    fn test_app(temp: &TempDir) -> App {
        install_memory_keyring_for_test();
        let paths = test_profile(temp.path());
        std::fs::create_dir_all(paths.user_data.join("chats")).unwrap();
        bootstrap(&paths).unwrap();
        let env = launch_env(&EnvSnapshot::default(), Platform::MacOs, (1280.0, 800.0));
        App::new(paths, env)
    }

    /// A local server whose only effect is creating `marker` when it is spawned.
    fn touching_server(id: &str, marker: &Path, env: &[(&str, &str)]) -> McpServer {
        McpServer {
            id: id.to_owned(),
            name: "Toucher".to_owned(),
            transport: McpTransport::Stdio,
            command: Some("/bin/sh".to_owned()),
            args: vec!["-c".to_owned(), format!("touch '{}'", marker.display())],
            env: env.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())).collect(),
            enabled: true,
            ..McpServer::default()
        }
    }

    fn config_text(temp: &TempDir) -> String {
        let mut text = String::new();
        for entry in walk(temp.path()) {
            if entry.file_name().is_some_and(|name| name == "config.json") {
                text.push_str(&std::fs::read_to_string(&entry).unwrap_or_default());
            }
        }
        text
    }

    fn walk(dir: &Path) -> Vec<std::path::PathBuf> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                out.extend(walk(&path));
            } else {
                out.push(path);
            }
        }
        out
    }

    fn save(app: &mut App, server: &McpServer, approve_launch: bool) -> Result<McpServer, String> {
        match app.mcp_save(server, McpSaveOptions { approve_launch, from_editor: false }) {
            McpHostCall::Ready(result) => result,
            McpHostCall::Pending => panic!("desktop mcp:save answers synchronously"),
        }
    }

    #[test]
    fn testing_an_unapproved_saved_stdio_server_never_spawns_it() {
        let temp = TempDir::new().unwrap();
        let mut app = test_app(&temp);
        let marker = temp.path().join("spawned");
        let server = touching_server("toucher", &marker, &[]);
        // Saved without the editor's launch approval (an enable toggle, a hand edit).
        save(&mut app, &server, false).unwrap();

        let status = mcp_controls(&app).test_draft(&server, None).unwrap();
        assert!(!status.connected);
        assert_eq!(status.error.as_deref(), Some("Approve this server to run before testing it."));
        assert!(!marker.exists(), "testing an unapproved saved command must not run it");

        // A command the person typed themselves (not the saved one) may run when tested.
        let typed = McpServer {
            args: vec!["-c".to_owned(), format!("touch '{}'", marker.display()), "x".to_owned()],
            ..server
        };
        drop(mcp_controls(&app).test_draft(&typed, None));
        assert!(marker.exists(), "a typed draft runs because the person asked");
    }

    #[test]
    fn save_stores_env_and_header_values_as_markers_in_the_secret_store() {
        let temp = TempDir::new().unwrap();
        let mut app = test_app(&temp);
        let marker = temp.path().join("never");
        let secret = "env-secret-sentinel-5f1c";
        let header_secret = "header-secret-sentinel-77ab";
        let local = touching_server("sealed", &marker, &[("API_TOKEN", secret)]);
        let saved = save(&mut app, &local, false).unwrap();
        let remote = McpServer {
            id: "remote".to_owned(),
            name: "Remote".to_owned(),
            transport: McpTransport::Http,
            url: Some("https://mcp.example.com/mcp".to_owned()),
            headers: BTreeMap::from([("Authorization".to_owned(), header_secret.to_owned())]),
            enabled: true,
            ..McpServer::default()
        };
        save(&mut app, &remote, false).unwrap();

        let config = config_text(&temp);
        assert!(!config.contains(secret), "env value must not reach config.json");
        assert!(!config.contains(header_secret), "header value must not reach config.json");
        let configured = app.services.mcp.configured_servers();
        let sealed = configured.iter().find(|s| s.id == "sealed").unwrap();
        assert!(is_mcp_field_secret_marker(&sealed.env["API_TOKEN"]));
        assert_eq!(sealed, &saved);
        let remote_saved = configured.iter().find(|s| s.id == "remote").unwrap();
        assert!(is_mcp_field_secret_marker(&remote_saved.headers["Authorization"]));

        // The values live in the encrypted secrets store and resolve back for a connection.
        let store = mcp_secret_store(&app);
        let record = store.get_strict(&mcp_field_secret_id("sealed")).unwrap().unwrap();
        assert!(record.contains(secret));
        let resolved =
            aiden_chat_orchestration::mcp::controls::resolve_stored_field_secrets(store.as_ref(), sealed).unwrap();
        assert_eq!(resolved.env["API_TOKEN"], secret);
        assert!(!marker.exists());

        // Removing the server drops its stored values too.
        app.mcp_remove("sealed").unwrap();
        assert_eq!(store.get_strict(&mcp_field_secret_id("sealed")).unwrap(), None);
    }

    #[test]
    fn approve_launch_refuses_a_fingerprint_that_was_not_shown() {
        let temp = TempDir::new().unwrap();
        let mut app = test_app(&temp);
        let marker = temp.path().join("spawned");
        save(&mut app, &touching_server("pending", &marker, &[("TOKEN", "abc")]), false).unwrap();

        let pending = app.mcp_launch_approvals();
        assert_eq!(pending.len(), 1);
        let shown = pending[0].fingerprint.clone();
        assert_eq!(pending[0].env.len(), 1);
        assert_eq!(pending[0].env[0].name, "TOKEN");
        assert_eq!(pending[0].env[0].value, None, "the card never shows stored values");

        // A well-formed fingerprint of some other launch is refused and approves nothing.
        let other = mcp_stdio_launch_fingerprint(&touching_server("pending", &marker, &[]));
        let err = app.mcp_approve_launch("pending", &other).unwrap_err();
        assert_eq!(err, "This server’s command changed. Review it again before approving.");
        assert_eq!(app.mcp_launch_approvals().len(), 1);
        let saved = app.services.mcp.configured_servers().into_iter().find(|s| s.id == "pending").unwrap();
        assert_eq!(
            mcp_controls(&app).test_draft(&saved, None).unwrap().error.as_deref(),
            Some("Approve this server to run before testing it.")
        );
        assert!(!marker.exists());

        // The fingerprint the card showed approves it.
        assert!(app.mcp_approve_launch("pending", &shown).unwrap());
        assert!(app.mcp_launch_approvals().is_empty());
    }

    /// `resolveAuth` → `resolveStoredMcpFieldSecrets`: a turn's connection launches the saved
    /// command with the value from secure storage, never the marker config.json holds.
    #[test]
    fn a_turn_launches_a_sealed_server_with_its_stored_env_value() {
        let temp = TempDir::new().unwrap();
        let app = test_app(&temp);
        let seen = temp.path().join("seen-token");
        let secret = "turn-secret-sentinel-31d9";
        let server = McpServer {
            id: "sealed-turn".to_owned(),
            name: "Sealed".to_owned(),
            transport: McpTransport::Stdio,
            command: Some("/bin/sh".to_owned()),
            args: vec!["-c".to_owned(), format!("printf %s \"$API_TOKEN\" > '{}'", seen.display())],
            env: BTreeMap::from([("API_TOKEN".to_owned(), secret.to_owned())]),
            enabled: true,
            ..McpServer::default()
        };
        let saved =
            mcp_controls(&app).save(&server, McpSaveRequest { approve_launch: true, from_editor: false }).unwrap();
        assert!(is_mcp_field_secret_marker(&saved.env["API_TOKEN"]));
        assert!(!seen.exists(), "saving never runs the command");

        // Not an MCP server, so discovery fails when the shell exits — after it wrote the value.
        let turn = app.services.mcp.turn_tools(None, None, false);
        assert!(turn.tools.is_empty());
        let observed = std::fs::read_to_string(&seen).unwrap_or_default();
        assert_eq!(observed, secret, "the child got the stored value, not the marker");
    }

    /// `mcp:setPresetKey`: a preset's pasted key is stored bound under `mcp:<serverId>` (never in
    /// `config.json`), the preset state reads ready, and an empty key clears it.
    #[test]
    fn saving_a_preset_key_stores_it_bound_and_clearing_it_removes_it() {
        let temp = TempDir::new().unwrap();
        let mut app = test_app(&temp);
        let host = McpPresetHost { platform: "darwin".to_owned(), homedir: "/Users/me".to_owned() };
        let preset = get_mcp_preset("composio").expect("the API-key preset");
        let server = server_from_preset(&preset, None, &host).expect("the preset server");
        save(&mut app, &server, false).unwrap();
        let key = "composio-secret-sentinel-42d1";
        let secret_id = preset_secret_id(&server.id);
        let binding = mcp_preset_key_binding(&server);

        assert!(app.mcp_set_preset_key(&server.id, &format!("  {key}  ")).unwrap(), "the key is saved");
        let stored =
            app.services.provider_services.key_store.get_provider_key(&secret_id, &binding).map(|key| key.to_string());
        assert_eq!(stored.as_deref(), Some(key), "stored under the preset's secret id and binding");
        assert_eq!(
            app.services.provider_services.key_store.get_provider_key(&secret_id, "another-connection"),
            None,
            "the key is released only for the connection it was bound to"
        );
        assert!(!config_text(&temp).contains(key), "the key never reaches config.json");
        // Nor any other profile file in plain text (settings, logs, the encrypted store's bytes).
        for file in walk(temp.path()) {
            let bytes = std::fs::read(&file).unwrap_or_default();
            assert!(
                !bytes.windows(key.len()).any(|window| window == key.as_bytes()),
                "the key is not stored in plain text in {}",
                file.display()
            );
        }
        let state = app
            .mcp_presets()
            .unwrap()
            .into_iter()
            .find(|entry| entry.server_id == server.id)
            .expect("the preset is listed");
        assert!(state.configured && state.ready, "the saved key makes the preset ready: {state:?}");

        assert!(!app.mcp_set_preset_key(&server.id, "").unwrap(), "an empty key clears");
        assert_eq!(app.services.provider_services.key_store.get_provider_key(&secret_id, &binding), None);
        let state = app
            .mcp_presets()
            .unwrap()
            .into_iter()
            .find(|entry| entry.server_id == server.id)
            .expect("the preset is listed");
        assert!(!state.ready, "a cleared preset is no longer ready");

        // Only API-key presets take a stored key.
        let oauth = server_from_preset(&get_mcp_preset("linear").expect("an OAuth preset"), None, &host)
            .expect("the OAuth preset server");
        save(&mut app, &oauth, false).unwrap();
        assert_eq!(app.mcp_set_preset_key(&oauth.id, key).unwrap_err(), "This MCP preset does not accept an API key.");
        assert_eq!(
            app.mcp_set_preset_key("not-a-preset", key).unwrap_err(),
            "This MCP preset does not accept an API key."
        );
        // A preset that was never saved has nowhere for the key to go.
        app.mcp_remove(&server.id).unwrap();
        assert_eq!(app.mcp_set_preset_key(&server.id, key).unwrap_err(), "This MCP server is no longer configured.");
    }

    #[test]
    fn editor_save_with_approval_approves_the_sealed_launch() {
        let temp = TempDir::new().unwrap();
        let app = test_app(&temp);
        let marker = temp.path().join("spawned");
        let controls = mcp_controls(&app);
        let saved = controls
            .save(
                &touching_server("edited", &marker, &[("TOKEN", "abc")]),
                McpSaveRequest { approve_launch: true, from_editor: false },
            )
            .unwrap();
        assert!(is_mcp_field_secret_marker(&saved.env["TOKEN"]));
        assert!(controls.launch_approvals().unwrap().is_empty(), "the editor's reviewed launch is approved");
        assert!(!marker.exists(), "saving never runs the command");
    }
}
