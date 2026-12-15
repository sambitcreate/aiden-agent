//! port-of: renderer/components/browser-settings.test.tsx

use aiden_browser::types::BrowserState;
use aiden_feature_browser::{BrowserHost, BrowserPanelCommand, BrowserUiState, browser_settings_dialog};
use aiden_rune_test::Harness;
use aiden_theme::{AppearanceConfig, SystemAppearance};
use aiden_ui::{Pal, Type};
use rune::{El, Tx, col};

struct SettingsHarness {
    state: BrowserState,
    ui: BrowserUiState,
    commands: Vec<BrowserPanelCommand>,
}

impl SettingsHarness {
    fn new() -> Self {
        let ui = BrowserUiState { settings_open: true, ..BrowserUiState::default() };
        Self { state: BrowserState::empty("workspace"), ui, commands: Vec::new() }
    }
}

impl BrowserHost for SettingsHarness {
    fn browser_state(&self) -> Option<&BrowserState> {
        Some(&self.state)
    }
    fn browser_ui(&self) -> &BrowserUiState {
        &self.ui
    }
    fn browser_ui_mut(&mut self) -> &mut BrowserUiState {
        &mut self.ui
    }
    fn browser_kit(&self) -> (Pal, Type, bool) {
        let applied = aiden_theme::apply(&AppearanceConfig::default(), SystemAppearance::default());
        (Pal::new(&applied), Type::of(&applied), true)
    }
    fn on_browser_command(&mut self, command: BrowserPanelCommand, _tx: &mut Tx) {
        self.commands.push(command);
    }
    fn on_browser_command_sync(&mut self, command: BrowserPanelCommand) {
        self.commands.push(command);
    }
}

fn view(s: &SettingsHarness, _cx: &mut rune::Cx<SettingsHarness>) -> El {
    let mut root = col().w_full().h_full();
    if let Some(dlg) = browser_settings_dialog(s, &s.state, (900.0, 700.0)) {
        root = root.child(dlg);
    }
    root
}

/// ts: browser settings apply as they change, so the dialog offers one Done and no Cancel
#[test]
fn browser_settings_apply_as_they_change_so_the_dialog_offers_one_done_and_no_cancel() {
    let mut h = Harness::mount(SettingsHarness::new(), view, (900.0, 700.0), false);
    assert!(h.by_role("dialog", "Browser settings").is_some());

    let auto_show = h.by_role("checkbox", "Show the browser when Aiden uses it").expect("autoShow checkbox");
    h.click_node(&auto_show);
    assert_eq!(h.state().commands, vec![BrowserPanelCommand::SetAutoShow(false)]);

    assert!(h.by_role("button", "Cancel").is_none());
    let done = h.by_role("button", "Done").expect("Done button");
    h.click_node(&done);
    assert!(!h.state().ui.settings_open);
    assert_eq!(h.state().commands.len(), 1, "closing sends nothing that would undo or repeat the change");
}

/// ts: Live may not grant browser access: the access controls and their portaled options stay user-only
#[test]
fn live_may_not_grant_browser_access_the_access_controls_and_their_portaled_options_stay_user_only() {
    let mut h = Harness::mount(SettingsHarness::new(), view, (900.0, 700.0), false);
    let dialog = h.by_role("dialog", "Browser settings").expect("Browser settings dialog");

    let guard_of = |h: &Harness<SettingsHarness>, node: &aiden_rune_test::Node| -> Option<&'static str> {
        let (x, y) = node.center();
        h.rt.element_at(x, y).and_then(|picked| aiden_feature_browser::picked_live_guard(&picked))
    };

    let allow_default =
        h.by_role("checkbox", "Allow Aiden to use browsers by default").expect("default access checkbox");
    assert_eq!(guard_of(&h, &allow_default), Some("you"));

    let trigger = h.by_role("combobox", "Access in this workspace").expect("workspace access combobox");
    assert_eq!(guard_of(&h, &trigger), Some("you"));

    let open_links = h.by_role("combobox", "Open links in").expect("Open links in combobox");
    assert_eq!(guard_of(&h, &open_links), None, "other rows stay open to Live");

    h.click_node(&trigger);
    h.settle();
    let allow = h.by_role("option", "Allow").expect("Allow option");
    let dialog_prefix = format!("{}/", dialog.info.path);
    let trigger_prefix = format!("{}/", trigger.info.path);
    assert!(
        !allow.info.path.starts_with(&dialog_prefix) && !allow.info.path.starts_with(&trigger_prefix),
        "the options are portaled out of the row"
    );
    assert_eq!(guard_of(&h, &allow), Some("you"));
}
