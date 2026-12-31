//! The Mac app connector dialog while its app is looked for.

use aiden_feature_settings::mcp::finish_mac_app_check;

use super::*;

/// rust-only: as mcp-mac-app-setup.tsx:241-252 (no button while the first look runs, only the badge
/// once the app is there), :243, :267 (`Looking for…`, `status.isFetching`) and :107 (the failed Open)
#[test]
fn the_imcp_dialog_works_on_while_the_app_is_looked_for() {
    let mut host = McpTestHost::default();
    host.on_mac = true;
    host.mac_app_answers_later = true;
    let mut h = mount_mcp(host);
    h.click(view::MCP_DIRECTORY_SHOW_ALL_KEY);
    let setup = button_named(&h, "Set Up iMCP").unwrap();
    h.click(&setup);
    assert!(has_text(&h, "Looking for iMCP…"));
    assert!(button_named(&h, "Checking…").is_none() && button_named(&h, "Check again").is_none());

    let found =
        |open| McpMacAppStatusView { supported: true, installed: true, open, command: Some(IMCP_SERVER.to_owned()) };
    h.update(|s, _| {
        let run = s.mac_app_runs[0];
        // The answer to an earlier dialog's check changes nothing here.
        finish_mac_app_check(s, run + 100, Ok(found(true)));
        assert!(s.settings_ui().mcp.setup.as_ref().unwrap().mac_app.is_none());
        finish_mac_app_check(s, run, Ok(found(false)));
    });
    assert!(has_text(&h, "Installed") && button_named(&h, "Check again").is_none());

    let open = button_named(&h, "Open iMCP").unwrap();
    h.click(&open);
    assert!(is_disabled(&h, &button_named(&h, "Open iMCP").unwrap()));
    h.update(|s, _| {
        let run = s.mac_app_runs[1];
        finish_mac_app_check(s, run, Err("Couldn’t open /Applications/iMCP.app.".to_owned()));
    });
    assert!(has_text(&h, "Installed"));
    assert!(!is_disabled(&h, &button_named(&h, "Open iMCP").unwrap()));
}
