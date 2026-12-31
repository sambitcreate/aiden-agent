//! When a connector dialog can save, and what its footer says while it can't (`confirmDisabled` with
//! `confirmDisabledReason` in `mcp-settings.tsx`, `mcp-preset-setup.tsx`, `mcp-mac-app-setup.tsx`).

use aiden_mcp::preset_state::mcp_preset_credential_ready;
use aiden_mcp::server::McpTransport;

use super::{McpEditorState, PresetSetupState, mcp_oauth_metadata_field_error};

/// Whether a dialog's confirm button works.
pub(super) enum Confirm {
    Ready,
    /// Its own action, or a check, is running.
    Working,
    Blocked(String),
}

impl Confirm {
    pub(super) fn ready(&self) -> bool {
        matches!(self, Self::Ready)
    }

    pub(super) fn reason(&self) -> Option<&str> {
        match self {
            Self::Blocked(reason) => Some(reason),
            Self::Ready | Self::Working => None,
        }
    }

    fn check(missing: Option<impl Into<String>>) -> Self {
        missing.map_or(Self::Ready, |reason| Self::Blocked(reason.into()))
    }
}

/// The custom connector's Save.
pub(super) fn editor(editor: &McpEditorState) -> Confirm {
    let blank = |edit: &rune::TextEdit| edit.text.trim().is_empty();
    let stdio = editor.transport == McpTransport::Stdio;
    let metadata = (!stdio && editor.oauth)
        .then(|| mcp_oauth_metadata_field_error(&editor.auth_server_metadata_url.text))
        .flatten();
    if metadata.is_some() {
        return Confirm::check(metadata);
    }
    Confirm::check(if blank(&editor.name) {
        Some("Enter a name to save.")
    } else if stdio && blank(&editor.command) {
        Some("Enter a command to save.")
    } else if !stdio && blank(&editor.url) {
        Some("Enter a server URL to save.")
    } else {
        None
    })
}

/// A catalog connector's Connect or Save; a Mac app's also gates its Test connection.
pub(super) fn preset(setup: &PresetSetupState) -> Confirm {
    let preset = &setup.state.preset;
    if setup.saving.is_some() || setup.testing.is_some() || setup.toggling {
        return Confirm::Working;
    }
    let no_name = setup.name.text.trim().is_empty().then_some("Enter a name to connect.");
    if preset.transport() == "stdio" {
        if setup.mac_app_check.is_some() {
            return Confirm::Working;
        }
        if !preset.is_available() || setup.mac_app.as_ref().is_some_and(|app| !app.supported) {
            return Confirm::Blocked(format!("{} works only on a Mac.", preset.name));
        }
        if setup.build().command.is_none_or(|command| command.is_empty()) {
            return Confirm::Blocked(format!("Install {} to connect.", preset.name));
        }
        return Confirm::check(no_name);
    }
    let credential_ready =
        || mcp_preset_credential_ready(&preset.auth, setup.has_key_for_draft(), &setup.api_key.text, setup.authorized);
    Confirm::check(if setup.authorizing {
        Some("Finish signing in before connecting.")
    } else if !preset.is_available() {
        Some("This connector is unavailable on this computer.")
    } else if no_name.is_some() {
        no_name
    } else if setup.effective_url().is_empty() {
        Some("Enter a server address to connect.")
    } else if !credential_ready() {
        Some("Enter the required credentials to connect.")
    } else {
        None
    })
}
