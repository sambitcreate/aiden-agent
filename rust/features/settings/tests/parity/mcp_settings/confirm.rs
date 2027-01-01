//! What the connector dialogs say while they can't save, and Enter once they can
//! (`mcp-settings.tsx:1198-1214`, `mcp-preset-setup.tsx:325-367`, `mcp-mac-app-setup.tsx:185-214`).

use super::*;
use crate::described;

fn says(h: &Harness<McpTestHost>, dialog: &str) -> String {
    let confirm = format!("{dialog}-confirm");
    let said = described(h, &confirm);
    assert_eq!(is_disabled(h, &confirm), !said.is_empty(), "the button is off exactly while it says why");
    said
}

/// rust-only: mcp-settings.tsx:1198-1214, :1247, :1289, :1321 (React's tests check the prop, not each reason)
#[test]
fn the_custom_connector_says_what_is_missing_and_enter_saves_it() {
    let mut h = mount_mcp(McpTestHost::default());
    let more = button_named(&h, "Edit Files");
    assert!(more.is_none(), "the list opens on the page, not the editor");
    open_advanced(&mut h, "mcp-files");
    h.click(&button_named(&h, "Edit Files").unwrap());
    let dialog = view::MCP_EDITOR_DIALOG_KEY;
    assert_eq!(says(&h, dialog), "");

    replace_text(&mut h, "mcp-editor-name", " ");
    assert_eq!(says(&h, dialog), "Enter a name to save.");
    assert!(has_text(&h, "Enter a name to save."), "the reason is on screen, beside the buttons");
    h.focus("mcp-editor-name");
    h.press("Enter");
    assert!(h.state().saved_calls.is_empty());

    replace_text(&mut h, "mcp-editor-name", "Papers");
    replace_text(&mut h, "mcp-editor-command", " ");
    assert_eq!(says(&h, dialog), "Enter a command to save.");
    replace_text(&mut h, "mcp-editor-command", "npx");
    // Arguments are lines: Enter starts one there.
    h.focus("mcp-editor-args");
    h.press("Enter");
    assert!(h.state().saved_calls.is_empty());
    h.focus("mcp-editor-name");
    h.press("Enter");
    assert_eq!(h.state().saved_calls.len(), 1);
    assert_eq!(h.state().saved_calls[0].0.name, "Papers");
    assert!(h.state().settings_ui().mcp.editing.is_none());
}

/// rust-only: mcp-preset-setup.tsx:353-367
#[test]
fn a_catalog_connector_says_what_is_missing() {
    let mut h = mount_mcp(McpTestHost::default());
    h.click(&button_named(&h, "Set Up Linear").unwrap());
    let dialog = view::MCP_PRESET_DIALOG_KEY;
    assert_eq!(says(&h, dialog), "Enter the required credentials to connect.");
    h.update(|s, _| s.settings_ui_mut().mcp.setup.as_mut().unwrap().name = TextEdit::new(""));
    assert_eq!(says(&h, dialog), "Enter a name to connect.");
    h.update(|s, _| {
        let setup = s.settings_ui_mut().mcp.setup.as_mut().unwrap();
        setup.name = TextEdit::new("Linear");
        setup.authorizing = true;
    });
    assert_eq!(says(&h, dialog), "Finish signing in before connecting.");
    h.update(|s, _| {
        let setup = s.settings_ui_mut().mcp.setup.as_mut().unwrap();
        setup.authorizing = false;
        setup.authorized = true;
    });
    assert_eq!(says(&h, dialog), "");
    h.click("mcp-preset-details");
    h.focus("mcp-preset-name");
    h.press("Enter");
    assert_eq!(h.state().saved_calls.len(), 1, "Enter connects");
}

/// rust-only: mcp-mac-app-setup.tsx:203-214 (Connect needs the app installed, not running)
#[test]
fn a_mac_app_connector_says_when_the_app_is_missing() {
    let mut host = McpTestHost::default();
    host.on_mac = true;
    host.mac_app_status = McpMacAppStatusView { supported: true, ..Default::default() };
    let mut h = mount_mcp(host);
    h.click(view::MCP_DIRECTORY_SHOW_ALL_KEY);
    h.click(&button_named(&h, "Set Up iMCP").unwrap());
    let dialog = view::MCP_PRESET_DIALOG_KEY;
    assert_eq!(says(&h, dialog), "Install iMCP to connect.");
    h.update(|s, _| {
        let setup = s.settings_ui_mut().mcp.setup.as_mut().unwrap();
        setup.mac_app = Some(McpMacAppStatusView {
            supported: true,
            installed: true,
            open: false,
            command: Some(IMCP_SERVER.to_owned()),
        });
    });
    assert_eq!(says(&h, dialog), "");
}
