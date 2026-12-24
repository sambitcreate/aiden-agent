//! port-of: renderer/components/settings/mcp-settings.test.tsx
//!
//! Connection checks from Settings → Connectors: "Test connection", the check after a preset is
//! saved, and "Load tools". The window keeps working however long the server takes.

use aiden_feature_settings::SettingsHost;
use aiden_feature_settings::mcp::{McpProbe, detail, finish_probe, view};
use aiden_mcp::status::McpStatusView;
use aiden_rune_test::Harness;
use rune::TextEdit;

use super::mcp_settings::{
    McpTestHost, button_named, mount_mcp, open_advanced, open_connector, remote_server, switch_named, toast_msg,
};
use crate::{has_text, is_disabled};

fn unanswered() -> McpTestHost {
    let mut host = McpTestHost::default();
    host.unanswered = true;
    host
}

fn click(h: &mut Harness<McpTestHost>, name: &str) {
    let key = button_named(h, name).unwrap_or_else(|| panic!("no button {name}"));
    assert!(!is_disabled(h, &key), "{name} is disabled");
    h.click(&key);
}

/// The host's worker thread reports back.
fn answer(h: &mut Harness<McpTestHost>, result: Result<McpStatusView, String>) {
    h.update(move |host, tx| {
        let probe: McpProbe = host.waiting.remove(0);
        finish_probe(host, probe, result, tx);
    });
}

fn listed(tools: &[&str]) -> Result<McpStatusView, String> {
    Ok(McpStatusView {
        connected: true,
        tool_count: tools.len(),
        tools: tools.iter().map(|&tool| tool.to_owned()).collect(),
        ..McpStatusView::default()
    })
}

fn toasts(h: &Harness<McpTestHost>) -> Vec<String> {
    h.state().inner.toasts.iter().map(|toast| toast_msg(toast).to_owned()).collect()
}

/// ts: testing an edited server connects to the draft without saving it
#[test]
fn testing_an_edited_server_connects_to_the_draft_without_saving_it() {
    let mut h = mount_mcp(McpTestHost::default());
    open_advanced(&mut h, "mcp-files");
    let edit = button_named(&h, "Edit Files").unwrap();
    h.click(&edit);
    h.update(|s, _| {
        s.settings_ui_mut().mcp.editing.as_mut().unwrap().args = TextEdit::new("--draft");
    });
    let test_btn = button_named(&h, "Test connection").unwrap();
    h.click(&test_btn);
    assert_eq!(h.state().test_draft_calls.len(), 1);
    assert_eq!(h.state().test_draft_calls[0].0.args, vec!["--draft"]);
    let cancel = button_named(&h, "Cancel").unwrap();
    h.click(&cancel);
    assert!(h.state().settings_ui().mcp.editing.is_none());
    assert_eq!(h.state().saved_calls.len(), 0);
}

/// `handleTest` (mcp-settings.tsx:1182): the button waits, the dialog does not.
// rust-only: main's press is asynchronous by nature
#[test]
fn a_test_that_is_still_connecting_leaves_the_editor_usable_and_reports_when_it_settles() {
    let mut h = mount_mcp(unanswered());
    open_advanced(&mut h, "mcp-files");
    click(&mut h, "Edit Files");
    click(&mut h, "Test connection");
    let waiting = button_named(&h, "Connecting…").expect("the button says it is connecting");
    assert!(is_disabled(&h, &waiting));
    assert!(toasts(&h).is_empty());
    h.update(|s, _| s.settings_ui_mut().mcp.editing.as_mut().unwrap().name = TextEdit::new("Renamed"));

    answer(&mut h, listed(&["read", "write"]));
    assert_eq!(toasts(&h), ["Connected — 2 tools available."]);
    assert!(button_named(&h, "Test connection").is_some());
    assert_eq!(h.state().settings_ui().mcp.editing.as_ref().unwrap().name.text, "Renamed");
}

/// The answer to a closed dialog's test is still announced, but never settles a newer one.
// rust-only
#[test]
fn a_late_answer_never_settles_another_editors_test() {
    let mut h = mount_mcp(unanswered());
    open_advanced(&mut h, "mcp-files");
    for _ in 0..2 {
        click(&mut h, "Edit Files");
        click(&mut h, "Test connection");
        if h.state().waiting.len() == 1 {
            click(&mut h, "Cancel");
        }
    }
    answer(&mut h, Err("the first server went away".to_owned()));
    assert_eq!(toasts(&h), ["the first server went away"]);
    assert!(button_named(&h, "Connecting…").is_some(), "the second test is still waiting");
    answer(&mut h, listed(&["read"]));
    assert!(button_named(&h, "Connecting…").is_none());
}

/// `handleTest` (mcp-settings.tsx:1187-1190): a test also tells whether the stored sign-in works.
// rust-only
#[test]
fn testing_a_server_whose_sign_in_expired_asks_for_a_new_one() {
    let mut host = McpTestHost::default();
    host.servers = Ok(vec![remote_server()]);
    host.test_draft_result = Ok(McpStatusView {
        error: Some("Sign in again.".to_owned()),
        authorized: Some(false),
        needs_sign_in: Some(true),
        has_session: Some(true),
        ..McpStatusView::default()
    });
    let mut h = mount_mcp(host);
    open_advanced(&mut h, "mcp-remote");
    click(&mut h, "Edit Remote");
    assert!(button_named(&h, "Sign in again").is_none());
    click(&mut h, "Test connection");
    assert!(button_named(&h, "Sign in again").is_some());
}

/// `onConfirm` (mcp-preset-setup.tsx:353): the dialog saves, waits for the server without freezing
/// the window, and closes once it answers.
// rust-only
#[test]
fn connecting_a_preset_waits_for_the_server_before_the_dialog_closes() {
    let mut h = mount_mcp(unanswered());
    click(&mut h, "Set Up Figma Desktop");
    click(&mut h, "Connect");
    assert_eq!(h.state().saved_calls.len(), 1);
    let saving = button_named(&h, "Saving…").expect("the button says it is saving");
    assert!(is_disabled(&h, &saving));
    h.press("escape");
    assert!(h.state().settings_ui().mcp.setup.is_some(), "a saving dialog cannot be dismissed");

    answer(&mut h, Err("nothing is listening".to_owned()));
    assert!(has_text(&h, "nothing is listening"));
    click(&mut h, "Connect");
    answer(&mut h, listed(&["read"]));
    assert!(h.state().settings_ui().mcp.setup.is_none());
    assert_eq!(toasts(&h), ["nothing is listening", "Connected — 1 tools available."]);
    assert!(h.by_key(&view::connector_tile_key(&h.state().saved_calls[0].0.id)).is_some());
}

/// The preset dialog's `busy` also covers a test (mcp-preset-setup.tsx:341).
// rust-only
#[test]
fn a_preset_being_tested_cannot_be_dismissed_until_the_server_answers() {
    let mut h = mount_mcp(unanswered());
    click(&mut h, "Set Up Figma Desktop");
    click(&mut h, "Test connection");
    assert!(button_named(&h, "Connecting…").is_some());
    h.press("escape");
    assert!(h.state().settings_ui().mcp.setup.is_some());
    answer(&mut h, listed(&["read"]));
    assert_eq!(h.state().saved_calls.len(), 0);
    click(&mut h, "Cancel");
    assert!(h.state().settings_ui().mcp.setup.is_none());
}

/// ts: before any discovery the Tools list can load tools with a connection test that saves nothing
#[test]
fn before_any_discovery_the_tools_list_can_load_tools_with_a_connection_test_that_saves_nothing() {
    let mut host = McpTestHost::default();
    host.tool_list = None;
    host.test_draft_result = Ok(McpStatusView {
        connected: true,
        tool_count: 1,
        tools: vec!["search".to_owned()],
        ..McpStatusView::default()
    });
    let mut h = mount_mcp(host);
    open_connector(&mut h, "mcp-files");
    let load = button_named(&h, "Load tools").unwrap();
    h.click(&load);
    assert!(switch_named(&h, "Let the model use search").is_some());
    assert_eq!(h.state().test_draft_calls.len(), 1);
    assert_eq!(h.state().saved_calls.len(), 0);
}

/// `loadTools` (mcp-exposure-controls.tsx:207): "Loading…" until the server answers, on whichever
/// page the person is by then.
// rust-only
#[test]
fn loading_tools_says_so_until_the_server_answers() {
    let mut h = mount_mcp(unanswered());
    open_connector(&mut h, "mcp-files");
    click(&mut h, "Load tools");
    let loading = button_named(&h, "Loading…").expect("the button says it is loading");
    assert!(is_disabled(&h, &loading));
    h.click(detail::MCP_DETAIL_BACK_KEY);
    open_connector(&mut h, "mcp-files");
    assert!(button_named(&h, "Loading…").is_some());

    answer(&mut h, Err("no answer".to_owned()));
    assert!(has_text(&h, "Couldn’t load tools: no answer"));
    click(&mut h, "Load tools");
    assert!(!has_text(&h, "Couldn’t load tools: no answer"));
    answer(&mut h, listed(&["search"]));
    assert!(switch_named(&h, "Let the model use search").is_some());
}
