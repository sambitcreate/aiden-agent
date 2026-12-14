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
