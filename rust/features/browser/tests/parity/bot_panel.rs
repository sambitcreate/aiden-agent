//! port-of: renderer/main/bots/bot-browser-tab.test.tsx
//!
//! The browser panel a Bot's side panel shows: the shared panel in its Bot variant.

use aiden_browser::types::{BrowserHeldForPerson, BrowserHistoryEntry, BrowserHoldReason, BrowserState, BrowserTab};
use aiden_feature_browser::{BrowserHost, BrowserPanelCommand, BrowserPanelVariant, BrowserUiState, browser_panel};
use aiden_rune_test::Harness;
use aiden_theme::{AppearanceConfig, SystemAppearance};
use aiden_ui::{Pal, Type};
use rune::{El, Tx, col};

struct Host {
    state: BrowserState,
    ui: BrowserUiState,
    variant: BrowserPanelVariant,
    commands: Vec<BrowserPanelCommand>,
}

impl BrowserHost for Host {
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
    fn browser_variant(&self) -> BrowserPanelVariant {
        self.variant
    }
    fn browser_agent_name(&self) -> Option<&str> {
        (self.variant == BrowserPanelVariant::Bot).then_some("Planner")
    }
    fn on_browser_command(&mut self, command: BrowserPanelCommand, _tx: &mut Tx) {
        self.commands.push(command);
    }
    fn on_browser_command_sync(&mut self, command: BrowserPanelCommand) {
        self.commands.push(command);
    }
}

fn view(s: &Host, _cx: &mut rune::Cx<Host>) -> El {
    col().w_full().h_full().child(browser_panel(s))
}

fn page(id: &str, title: &str) -> BrowserTab {
    BrowserTab {
        id: id.to_owned(),
        workspace_id: "bot-home-1".to_owned(),
        url: "https://github.com/login".to_owned(),
        title: title.to_owned(),
        ..super::browser_panel::tab()
    }
}

fn mount(variant: BrowserPanelVariant, tabs: Vec<BrowserTab>) -> Harness<Host> {
    let mut state = BrowserState::empty("bot-home-1");
    state.active_tab_id = tabs.first().map(|tab| tab.id.clone());
    state.tabs = tabs;
    let mut ui = BrowserUiState::default();
    ui.sync_menu(state.active_tab_id.as_deref());
    Harness::mount(Host { state, ui, variant, commands: Vec::new() }, view, (460.0, 800.0), false)
}

fn menu(h: &mut Harness<Host>) -> Vec<String> {
    h.update(|s, _| s.ui.more_menu_open = true);
    h.settle();
    h.elements().into_iter().filter(|e| e.role == "menuitem").filter_map(|e| e.label).collect()
}

fn says(h: &Harness<Host>, words: &str) -> bool {
    h.elements().iter().any(|e| e.text.as_deref().is_some_and(|text| text.contains(words)))
}

/// ts: a Bot's browser has no profile choice, annotations, DevTools, capture, recording or floating; a workspace browser keeps them
#[test]
fn a_bots_browser_has_no_profile_choice_annotations_devtools_capture_recording_or_floating_a_workspace_browser_keeps_them()
 {
    let controls = ["Choose browser profile", "Grab element", "Annotate"];
    let mut workspace = mount(BrowserPanelVariant::Workspace, vec![page("tab-1", "Sign in to GitHub")]);
    assert!(workspace.by_role("tab", "Sign in to GitHub").is_some());
    for name in controls {
        assert!(workspace.by_role("button", name).is_some(), "{name}");
    }
    let full = menu(&mut workspace);
    let only_there = [
        "Open DevTools",
        "Capture screenshot",
        "Record browser",
        "Float browser over chat",
        "Open separate preview window",
        "Clear cookies",
        "Browser settings…",
    ];
    for item in only_there {
        assert!(full.iter().any(|label| label == item), "{item} in {full:?}");
    }

    let mut bot = mount(BrowserPanelVariant::Bot, vec![page("tab-1", "Sign in to GitHub")]);
    assert!(bot.by_role("tab", "Sign in to GitHub").is_some());
    assert!(bot.by_role("textbox", "Search or enter URL").is_some(), "the person can go to a page");
    for name in controls {
        assert!(bot.by_role("button", name).is_none(), "{name}");
    }
    let items = menu(&mut bot);
    assert!(items.iter().any(|label| label == "Open in system browser"));
    for item in only_there {
        assert!(!items.iter().any(|label| label == item), "{item}");
    }
}

/// ts: switching tabs dismisses the open menu and discards a delayed selection
#[test]
fn switching_tabs_dismisses_the_open_menu_and_discards_a_delayed_selection() {
    let tabs = vec![page("tab-1", "Sign in to GitHub"), page("tab-2", "Other page")];
    let mut h = mount(BrowserPanelVariant::Workspace, tabs);
    assert!(!menu(&mut h).is_empty());
    h.update(|s, _| {
        s.state.active_tab_id = Some("tab-2".to_owned());
        s.ui.sync_menu(Some("tab-2"));
    });
    h.settle();
    assert!(!h.state().ui.more_menu_open);
    assert!(!h.elements().iter().any(|e| e.role == "menuitem"), "nothing is left to choose");
    let reloads = |command: &BrowserPanelCommand| matches!(command, BrowserPanelCommand::Reload { .. });
    assert!(!h.state().commands.iter().any(reloads));
}

/// ts: a tab the person holds says so and names the Bot, and an empty Bot browser never lists the person's history
#[test]
fn a_tab_the_person_holds_says_so_and_names_the_bot_and_an_empty_bot_browser_never_lists_the_persons_history() {
    let mut held = page("tab-1", "Sign in to GitHub");
    held.held_for_person = Some(BrowserHeldForPerson { reason: BrowserHoldReason::SignIn });
    let h = mount(BrowserPanelVariant::Bot, vec![held]);
    assert!(says(&h, "This tab is yours: sign in, then choose I’m done on Planner’s card"));

    let visited =
        BrowserHistoryEntry { url: "https://bank.example/".to_owned(), title: "My bank".to_owned(), visited_at: 1 };
    for (variant, listed) in [(BrowserPanelVariant::Workspace, true), (BrowserPanelVariant::Bot, false)] {
        let mut h = mount(variant, Vec::new());
        h.update(|s, _| s.state.history = vec![visited.clone()]);
        h.settle();
        assert_eq!(says(&h, "My bank"), listed, "{variant:?}");
        assert_eq!(says(&h, "Planner opens pages here, with its own sign-ins"), !listed);
    }
}

/// ts: a tab the Bot opens to show reveals its Browser tab without taking focus from the person
#[test]
fn a_page_the_bot_uses_names_it() {
    let mut used = page("tab-1", "Shop");
    used.agent_controlling = true;
    let h = mount(BrowserPanelVariant::Bot, vec![used]);
    assert!(says(&h, "Planner is using this browser"));
}
