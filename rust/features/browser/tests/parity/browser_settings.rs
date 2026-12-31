//! port-of: renderer/components/browser-settings.test.tsx

use aiden_browser::types::{BrowserState, BrowserViewport, BrowserViewportMode};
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

fn a11y_node(node: &serde_json::Value, key: &str) -> Option<serde_json::Value> {
    let own = node["key"].as_str().is_some_and(|own| own == key || own.ends_with(&format!("/{key}")));
    if own {
        return Some(node.clone());
    }
    node["children"].as_array()?.iter().find_map(|child| a11y_node(child, key))
}

fn says(h: &Harness<SettingsHarness>, needle: &str) -> bool {
    h.elements().into_iter().any(|e| e.text.is_some_and(|text| text.contains(needle)))
}

/// ts: browser settings apply as they change, so the dialog offers one Done and no Cancel
#[test]
fn browser_settings_apply_as_they_change_so_the_dialog_offers_one_done_and_no_cancel() {
    let mut h = Harness::mount(SettingsHarness::new(), view, (900.0, 700.0), false);
    assert!(h.by_role("dialog", "Browser settings").is_some());

    let auto_show = h.by_role("switch", "Show the browser when Aiden uses it").expect("autoShow switch");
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

    let allow_default = h.by_role("switch", "Allow Aiden to use browsers by default").expect("default access switch");
    assert_eq!(guard_of(&h, &allow_default), Some("you"));

    let trigger = h.by_role("combobox", "Access in this workspace").expect("workspace access combobox");
    assert_eq!(guard_of(&h, &trigger), Some("you"));

    // Appearance, Zoom, Recording frame rate and Open links in are folded behind what they are set to.
    let fold = h
        .by_role("button", "Display & links System · 100% · 30 fps · Ask each time")
        .expect("the fold says what is in it");
    h.click_node(&fold);
    h.settle();
    assert!(says(&h, "Settings → Preferences → Links"), "Open links in is the setting on the Links page too");
    h.update(|_, tx| tx.scroll_into_view("browser-settings-links"));
    h.settle();
    let open_links = h.by_role("combobox", "Open links in").expect("Open links in combobox");
    assert_eq!(guard_of(&h, &open_links), None, "other rows stay open to Live");

    h.update(|_, tx| tx.scroll_into_view("browser-settings-ws-access"));
    h.settle();
    let trigger = h.by_role("combobox", "Access in this workspace").expect("workspace access combobox");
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

/// ts: responsive viewport dimensions show an inline range error linked via aria-describedby when out of bounds
#[test]
fn responsive_viewport_dimensions_show_one_range_error_for_both_fields() {
    let mut host = SettingsHarness::new();
    host.state.defaults.viewport.mode = BrowserViewportMode::Responsive;
    (host.state.defaults.viewport.width, host.state.defaults.viewport.height) = (1280, 720);
    let state = host.state.clone();
    host.ui.sync_settings_fields(&state);
    let mut h = Harness::mount(host, view, (900.0, 900.0), false);
    let fields = ["browser-default-width", "browser-default-height"];
    // What is read with a field, and whether it is `aria-invalid`.
    let node = |h: &Harness<SettingsHarness>, key: &str| {
        let found = a11y_node(&h.a11y(), key).unwrap_or_else(|| panic!("no {key}"));
        let said = found["description"].as_str().unwrap_or_default().to_owned();
        let states = found["states"].as_array().cloned().unwrap_or_default();
        (said, states.iter().any(|state| state == "invalid"))
    };
    for key in fields {
        assert_eq!(node(&h, key), (String::new(), false));
    }

    let type_width = |h: &mut Harness<SettingsHarness>, value: &str| {
        h.click(fields[0]);
        h.press("Cmd+a");
        h.type_text(value);
        h.press("Tab");
        h.settle();
    };
    type_width(&mut h, "100");
    assert!(h.state().commands.is_empty(), "an impossible size is not saved");
    let error = "Enter width and height between 240 and 3840 px.";
    assert!(h.by_role("alert", error).is_some());
    for key in fields {
        assert_eq!(node(&h, key), (error.to_owned(), true));
    }

    type_width(&mut h, "1440");
    assert!(h.by_role("alert", error).is_none());
    assert_eq!(
        h.state().commands,
        [BrowserPanelCommand::SetDefaultViewport(BrowserViewport {
            mode: BrowserViewportMode::Responsive,
            width: 1440,
            height: 720,
            device_name: None,
            ratio_locked: None,
        })]
    );
}

/// rust-only: browser-settings.tsx:373-377, :440-447: another profile starts without what was found for the first
#[test]
fn the_import_fold_says_which_profile_it_fills() {
    let mut host = SettingsHarness::new();
    host.ui.import.message = "Imported 3 cookies. 0 skipped.".to_owned();
    let mut h = Harness::mount(host, view, (900.0, 900.0), false);
    let default = h.state().state.profiles[0].name.clone();
    assert!(h.by_role("button", "Import browser cookies Imported 3 cookies. 0 skipped.").is_some());
    h.update(|s, _| s.ui.manage_profile("default"));
    let name = format!("Import browser cookies Copy cookies from another browser into {default}");
    let fold = h.by_role("button", &name).expect("the fold").key().to_owned();
    h.update(|_, tx| tx.scroll_into_view("browser-settings-import"));
    h.settle();
    h.click(&fold);
    h.settle();
    h.update(|_, tx| tx.scroll_into_view("browser-import-sources-btn"));
    h.settle();
    let sources = h.by_role("button", "Import browser cookies…").expect("the first step");
    h.click_node(&sources);
    assert_eq!(h.state().commands, [BrowserPanelCommand::ImportSources]);
}
