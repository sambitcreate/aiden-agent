//! Connection checks started from Settings → Connectors: "Test connection" in the editor and the
//! preset dialog, the check after a preset is saved, and "Load tools". A server may take as long as
//! it likes to answer, so a host can return [`McpHostCall::Pending`] and settle the check later with
//! [`finish_probe`]; until then the button says so and the window keeps working.

use aiden_mcp::catalog::McpPresetAuth;
use aiden_mcp::server::McpServer;
use aiden_mcp::status::McpStatusView;
use aiden_mcp::status_events::McpToolSummary;
use rune::{TextEdit, Tx};

use super::view::{close_setup_dialog, connector_tile_key};
use super::{McpEditorState, McpHostCall, McpMacAppStatusView, McpSaveOptions, format_test_status_toast};
use crate::SettingsHost;

/// Which control is waiting for a check. `run` tells a dialog's current check from an earlier one
/// whose dialog has since closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpProbe {
    /// "Test connection" in the custom connector editor.
    EditorTest { run: u64 },
    /// "Test connection" in the preset setup dialog.
    PresetTest { run: u64 },
    /// The check after the preset setup dialog saved its record.
    PresetSaved { run: u64 },
    /// "Load tools" on a connector's page.
    LoadTools { server_id: String },
}

type ProbeResult = Result<McpStatusView, String>;

fn next_run(host: &mut dyn SettingsHost) -> u64 {
    let ui = &mut host.settings_ui_mut().mcp;
    ui.next_probe += 1;
    ui.next_probe
}

fn settle(host: &mut dyn SettingsHost, probe: McpProbe, call: McpHostCall<McpStatusView>, tx: &mut Tx) {
    if let McpHostCall::Ready(result) = call {
        finish_probe(host, probe, result, tx);
    }
}

/// The editor's `handleTest`: checks the draft as typed; nothing is saved until Save.
pub(super) fn test_editor(host: &mut dyn SettingsHost, tx: &mut Tx) {
    let Some(draft) = host.settings_ui().mcp.editing.as_ref().map(McpEditorState::build) else { return };
    let run = next_run(host);
    if let Some(editor) = host.settings_ui_mut().mcp.editing.as_mut() {
        editor.testing = Some(run);
    }
    let probe = McpProbe::EditorTest { run };
    let call = host.mcp_test_draft(&draft, None, &probe);
    settle(host, probe, call, tx);
}

/// The preset dialog's `handleTest`: checks the draft and any pasted key without saving either.
pub(super) fn test_preset(host: &mut dyn SettingsHost, tx: &mut Tx) {
    let Some(setup) = host.settings_ui().mcp.setup.as_ref() else { return };
    let draft = setup.build();
    let key = setup.pasted_key().map(str::to_owned);
    let run = next_run(host);
    if let Some(setup) = host.settings_ui_mut().mcp.setup.as_mut() {
        setup.testing = Some(run);
        setup.sync_busy();
    }
    let probe = McpProbe::PresetTest { run };
    let call = host.mcp_test_draft(&draft, key.as_deref(), &probe);
    settle(host, probe, call, tx);
}

/// The preset dialog's `onConfirm`: save the record, store a pasted key, then check the connection.
/// The dialog closes once the server answers.
pub(super) fn save_preset(host: &mut dyn SettingsHost, tx: &mut Tx) {
    let Some(setup) = host.settings_ui().mcp.setup.clone() else { return };
    let record = setup.build();
    let run = next_run(host);
    if let Some(setup) = host.settings_ui_mut().mcp.setup.as_mut() {
        setup.saving = Some(run);
        setup.connection_error = None;
        setup.sync_busy();
    }
    let probe = McpProbe::PresetSaved { run };
    let approve_launch = setup.state.preset.transport() == "stdio";
    match host.mcp_save(&record, McpSaveOptions { approve_launch, from_editor: false }) {
        McpHostCall::Ready(Ok(_)) => {}
        McpHostCall::Ready(Err(error)) => return finish_probe(host, probe, Err(error), tx),
        McpHostCall::Pending => return,
    }
    if let Some(setup) = host.settings_ui_mut().mcp.setup.as_mut() {
        setup.confirmed = true;
    }
    // `persistKey()`: a pasted key is stored after the record, then cleared.
    if let Some(key) = setup.pasted_key() {
        match host.mcp_set_preset_key(&setup.state.server_id, key) {
            Ok(has_key) => {
                if let Some(setup) = host.settings_ui_mut().mcp.setup.as_mut() {
                    setup.has_key = has_key;
                    setup.api_key = TextEdit::default().secure();
                }
            }
            Err(error) => return finish_probe(host, probe, Err(error), tx),
        }
    }
    if setup.enabled {
        let call = host.mcp_status(&record.id, &probe);
        settle(host, probe, call, tx);
    } else {
        close_saved_preset(host, tx);
    }
}

fn close_saved_preset(host: &mut dyn SettingsHost, tx: &mut Tx) {
    if let Some(setup) = close_setup_dialog(host)
        && setup.existing.is_none()
    {
        tx.focus(connector_tile_key(&setup.state.server_id), true);
    }
}

/// `loadTools`: nothing discovered in this session yet, so list the tools through the same check.
pub(super) fn load_tools(host: &mut dyn SettingsHost, server: &McpServer, tx: &mut Tx) {
    let ui = &mut host.settings_ui_mut().mcp;
    if !ui.loading_tools.insert(server.id.clone()) {
        return;
    }
    ui.tool_load_error.remove(&server.id);
    let probe = McpProbe::LoadTools { server_id: server.id.clone() };
    let call = host.mcp_test_draft(server, None, &probe);
    settle(host, probe, call, tx);
}

/// Looks for the Mac app of the open preset dialog; `open` starts it first ("Open <app>").
pub(super) fn check_mac_app(host: &mut dyn SettingsHost, open: bool) {
    let run = next_run(host);
    let Some(setup) = host.settings_ui_mut().mcp.setup.as_mut() else { return };
    setup.mac_app_check = Some(run);
    let preset_id = setup.state.preset.id.clone();
    let call = if open { host.mcp_open_mac_app(&preset_id, run) } else { host.mcp_mac_app_status(&preset_id, run) };
    if let McpHostCall::Ready(result) = call {
        finish_mac_app_check(host, run, result);
    }
}

/// Settles a check of a Mac app the host left [`McpHostCall::Pending`]. It fails only when the app
/// could not be opened.
pub fn finish_mac_app_check(host: &mut dyn SettingsHost, run: u64, result: Result<McpMacAppStatusView, String>) {
    let current = host.settings_ui_mut().mcp.setup.as_mut().filter(|setup| setup.mac_app_check == Some(run));
    let Some(setup) = current else { return };
    setup.mac_app_check = None;
    match result {
        Ok(status) => setup.mac_app = Some(status),
        Err(error) => {
            let message = format!("Couldn’t open {}: {error}", setup.state.preset.name);
            host.toast_error(&message, None);
        }
    }
}

/// Settles a check the host left [`McpHostCall::Pending`]. The outcome of a test is always
/// announced, as in Electron, even when its dialog has closed; only the dialog that started it
/// changes.
pub fn finish_probe(host: &mut dyn SettingsHost, probe: McpProbe, result: ProbeResult, tx: &mut Tx) {
    match probe {
        McpProbe::EditorTest { run } => {
            if let Some(editor) =
                host.settings_ui_mut().mcp.editing.as_mut().filter(|editor| editor.testing == Some(run))
            {
                editor.testing = None;
                if let Ok(status) = &result {
                    if editor.oauth
                        && let Some(authorized) = status.authorized
                    {
                        editor.set_authorized(authorized && status.needs_sign_in != Some(true));
                    }
                    editor.needs_sign_in |= status.needs_sign_in == Some(true);
                    editor.has_session |= status.has_session == Some(true);
                }
            }
            announce_test(host, result);
        }
        McpProbe::PresetTest { run } => {
            if let Some(setup) = host.settings_ui_mut().mcp.setup.as_mut().filter(|setup| setup.testing == Some(run)) {
                setup.testing = None;
                setup.sync_busy();
                if let Ok(status) = &result {
                    if status.needs_sign_in == Some(true) {
                        setup.needs_sign_in = true;
                        setup.authorized = false;
                    }
                    setup.mac_app_test_failed |= !status.connected && setup.state.preset.transport() == "stdio";
                }
            }
            announce_test(host, result);
        }
        McpProbe::PresetSaved { run } => {
            let current = host.settings_ui_mut().mcp.setup.as_mut().filter(|setup| setup.saving == Some(run));
            let open = current.is_some();
            if let Some(setup) = current {
                setup.saving = None;
                setup.sync_busy();
            }
            match result.and_then(|status| match status.connected {
                true => Ok(status.tool_count),
                false => Err(status
                    .error
                    .unwrap_or_else(|| "Saved, but the connection is not ready. Try connecting again.".to_owned())),
            }) {
                Ok(count) => {
                    host.toast_success(&format!("Connected — {count} tools available."), None);
                    if open {
                        close_saved_preset(host, tx);
                    }
                }
                Err(message) => {
                    if open && let Some(setup) = host.settings_ui_mut().mcp.setup.as_mut() {
                        setup.connection_error = Some(message.clone());
                    }
                    host.toast_error(&message, None);
                }
            }
        }
        McpProbe::LoadTools { server_id } => {
            let ui = &mut host.settings_ui_mut().mcp;
            if !ui.loading_tools.remove(&server_id) {
                return;
            }
            match result {
                Ok(status) if status.connected => {
                    let tools = status.tools.into_iter();
                    let tools = tools.map(|name| McpToolSummary { name, title: None, read_only: None }).collect();
                    ui.loaded_tools.insert(server_id, tools);
                }
                Ok(status) => {
                    let error = status.error.unwrap_or_else(|| "Couldn’t connect to this server.".to_owned());
                    ui.tool_load_error.insert(server_id, error);
                }
                Err(error) => {
                    ui.tool_load_error.insert(server_id, error);
                }
            }
        }
    }
}

fn announce_test(host: &mut dyn SettingsHost, result: ProbeResult) {
    match result.and_then(|status| format_test_status_toast(&status)) {
        Ok(message) => host.toast_success(&message, None),
        Err(message) => host.toast_error(&message, None),
    }
}

impl super::PresetSetupState {
    /// The key typed for a preset that takes one, not yet stored.
    pub(super) fn pasted_key(&self) -> Option<&str> {
        let key = self.api_key.text.trim();
        (matches!(self.state.preset.auth, McpPresetAuth::ApiKey { .. }) && !key.is_empty()).then_some(key)
    }

    /// `busy={saving || testing || toggling}`: the dialog cannot be dismissed while it waits.
    fn sync_busy(&mut self) {
        self.dialog.busy = self.saving.is_some() || self.testing.is_some() || self.toggling;
    }
}
