//! port-of: renderer/main/bots/bot-browser-tab.test.tsx

use std::rc::Rc;

use aiden_feature_bots_pages::browser_tab::{
    BotBrowserTabInfo, BotBrowserTabState, BotBrowserToolbarAction, BotPanelTab, BrowserHistoryEntry,
    BrowserPanelVariant, BrowserTabHold, bot_browser_panel_with_actions, browser_menu_items,
};
use rune::{Cx, El};

use super::{all_text, has_role_name, kit, mount_with, states};

const WORKSPACE: &str = "bot-home-1";

fn tab(id: &str, title: &str, agent_controlling: bool, held: bool) -> BotBrowserTabInfo {
    BotBrowserTabInfo {
        id: id.to_owned(),
        workspace_id: WORKSPACE.to_owned(),
        url: "https://github.com/login".to_owned(),
        title: title.to_owned(),
        agent_controlling,
        held_for_person: if held { Some(BrowserTabHold { reason: "sign_in".to_owned() }) } else { None },
        can_go_back: false,
        can_go_forward: false,
        loading: false,
    }
}

struct State {
    browser: BotBrowserTabState,
    variant: BrowserPanelVariant,
}

fn view(s: &State, _: &mut Cx<State>) -> El {
    let (p, t, _) = kit();
    bot_browser_panel_with_actions(
        &s.browser,
        s.variant,
        Rc::new(|st: &mut State, action| {
            if action == BotBrowserToolbarAction::ToggleMenu {
                if st.browser.menu_open {
                    st.browser.menu_open = false;
                } else {
                    st.browser.open_menu();
                }
            }
        }),
        &p,
        &t,
    )
}

/// ts: Browser joins the Bot panel once its browser has a tab; a saved Browser tab shows Activity until then
#[test]
fn browser_joins_the_bot_panel_once_its_browser_has_a_tab_a_saved_browser_tab_shows_activity_until_then() {
    let mut s = BotBrowserTabState::new("Planner", WORKSPACE, true, BotPanelTab::Browser);
    assert_eq!(s.active_tab, BotPanelTab::Activity);

    s.on_browser_state(WORKSPACE, vec![tab("tab-1", "Sign in to GitHub", false, false)], Some("tab-1".to_owned()));
    assert_eq!(s.active_tab, BotPanelTab::Browser);

    // Closing the last tab keeps the Browser view where the person is.
    s.on_browser_state(WORKSPACE, vec![], None);
    assert_eq!(s.active_tab, BotPanelTab::Browser);
    let h = mount_with(State { browser: s, variant: BrowserPanelVariant::Bot }, view);
    assert!(all_text(&h).contains("Planner opens pages here"));
}

/// ts: a tab the Bot opens to show reveals its Browser tab without taking focus from the person
#[test]
fn a_tab_the_bot_opens_to_show_reveals_its_browser_tab_without_taking_focus_from_the_person() {
    let mut s = BotBrowserTabState::new("Planner", WORKSPACE, false, BotPanelTab::Activity);
    assert!(!s.panel_open);
    s.on_browser_state(WORKSPACE, vec![tab("tab-1", "Shop", true, false)], Some("tab-1".to_owned()));
    s.on_browser_show(WORKSPACE, "tab-1");
    assert!(s.panel_open);
    assert_eq!(s.active_tab, BotPanelTab::Browser);
    assert!(!s.focus_moved_to_panel);

    let h = mount_with(State { browser: s.clone(), variant: BrowserPanelVariant::Bot }, view);
    assert!(all_text(&h).contains("Planner is using this browser"));

    // Another Bot's browser opening a tab changes nothing here.
    s.on_browser_show("bot-home-2", "x");
    assert_eq!(s.active_tab, BotPanelTab::Browser);
    assert_eq!(s.active_browser_tab_id.as_deref(), Some("tab-1"));
}

/// ts: a Bot's browser has no profile choice, annotations, DevTools, capture, recording or floating; a workspace browser keeps them
#[test]
fn a_bots_browser_has_no_profile_choice_annotations_devtools_capture_recording_or_floating_a_workspace_browser_keeps_them()
 {
    let mut s = BotBrowserTabState::new("Planner", WORKSPACE, true, BotPanelTab::Browser);
    s.on_browser_state(WORKSPACE, vec![tab("tab-1", "Sign in to GitHub", false, false)], Some("tab-1".to_owned()));

    let ws = mount_with(State { browser: s.clone(), variant: BrowserPanelVariant::Workspace }, view);
    assert!(has_role_name(&ws, "tab", "Sign in to GitHub"));
    assert!(has_role_name(&ws, "button", "Choose browser profile"));
    assert!(has_role_name(&ws, "button", "Grab element"));
    assert!(has_role_name(&ws, "button", "Annotate"));
    let full = browser_menu_items(BrowserPanelVariant::Workspace);
    for item in
        ["Open DevTools", "Record browser", "Float browser over chat", "Open separate preview window", "Clear cookies"]
    {
        assert!(full.contains(&item), "missing {item}");
    }

    let bot_view = mount_with(State { browser: s, variant: BrowserPanelVariant::Bot }, view);
    assert!(has_role_name(&bot_view, "tab", "Sign in to GitHub"));
    assert!(!has_role_name(&bot_view, "button", "Choose browser profile"));
    assert!(!has_role_name(&bot_view, "button", "Grab element"));
    assert!(!has_role_name(&bot_view, "button", "Annotate"));
    let bot_items = browser_menu_items(BrowserPanelVariant::Bot);
    assert!(bot_items.contains(&"Open in system browser"));
    for item in [
        "Open DevTools",
        "Capture screenshot",
        "Record browser",
        "Float browser over chat",
        "Open separate preview window",
        "Clear cookies",
        "Browser settings",
    ] {
        assert!(!bot_items.contains(&item), "bot browser should hide {item}");
    }
}

/// ts: switching tabs dismisses the open menu and discards a delayed selection
#[test]
fn switching_tabs_dismisses_the_open_menu_and_discards_a_delayed_selection() {
    let mut s = BotBrowserTabState::new("Planner", WORKSPACE, true, BotPanelTab::Browser);
    let tabs = vec![tab("tab-1", "Sign in to GitHub", false, false), tab("tab-2", "Other page", false, false)];
    s.on_browser_state(WORKSPACE, tabs.clone(), Some("tab-1".to_owned()));
    let mut h = mount_with(State { browser: s, variant: BrowserPanelVariant::Workspace }, view);

    let menu_gen = super::edit(&mut h, |s| s.browser.open_menu());
    h.settle();
    assert!(states(&h, "button", "Browser menu").iter().any(|st| st == "expanded"));

    h.update(|s, _| s.browser.on_browser_state(WORKSPACE, tabs, Some("tab-2".to_owned())));
    h.settle();
    assert!(!states(&h, "button", "Browser menu").iter().any(|st| st == "expanded"));
    assert_eq!(h.state().browser.dismissed_menu_count, 1);
    assert!(!super::edit(&mut h, |s| s.browser.accept_menu_choice(menu_gen)));
}

/// ts: a tab the person holds says so and names the Bot, and an empty Bot browser never lists the person's history
#[test]
fn a_tab_the_person_holds_says_so_and_names_the_bot_and_an_empty_bot_browser_never_lists_the_persons_history() {
    let mut s = BotBrowserTabState::new("Planner", WORKSPACE, true, BotPanelTab::Browser);
    s.history = vec![BrowserHistoryEntry {
        url: "https://bank.example/".to_owned(),
        title: "My bank".to_owned(),
        visited_at: 1,
    }];
    s.on_browser_state(WORKSPACE, vec![tab("tab-1", "Sign in to GitHub", false, true)], Some("tab-1".to_owned()));
    let held = mount_with(State { browser: s.clone(), variant: BrowserPanelVariant::Bot }, view);
    assert!(all_text(&held).contains("This tab is yours: sign in, then choose I’m done on Planner’s card"));

    s.on_browser_state(WORKSPACE, vec![], None);
    let ws = mount_with(State { browser: s.clone(), variant: BrowserPanelVariant::Workspace }, view);
    assert!(all_text(&ws).contains("My bank"));
    let bot_empty = mount_with(State { browser: s, variant: BrowserPanelVariant::Bot }, view);
    let txt = all_text(&bot_empty);
    assert!(txt.contains("Planner opens pages here, with its own sign-ins"));
    assert!(!txt.contains("My bank"));
}

/// ts: a sign-in opened from a phone shows its held tab once the chat opens, and only that once
#[test]
fn a_sign_in_opened_from_a_phone_shows_its_held_tab_once_the_chat_opens_and_only_that_once() {
    let mut s = BotBrowserTabState::new("Planner", WORKSPACE, false, BotPanelTab::Activity);
    let tabs = vec![tab("tab-1", "Sign in to GitHub", false, true)];
    s.on_browser_state(WORKSPACE, tabs.clone(), Some("tab-1".to_owned()));
    assert!(s.panel_open);
    assert_eq!(s.active_tab, BotPanelTab::Browser);

    s.back_to_activity();
    assert_eq!(s.active_tab, BotPanelTab::Activity);
    // Same held tab update does not pull back to Browser.
    s.on_browser_state(WORKSPACE, tabs.clone(), Some("tab-1".to_owned()));
    assert_eq!(s.active_tab, BotPanelTab::Activity);

    // A later sign-in in another tab is new: it shows.
    let mut tabs2 = tabs;
    tabs2.push(tab("tab-2", "Sign in to Slack", false, true));
    s.on_browser_state(WORKSPACE, tabs2, Some("tab-2".to_owned()));
    assert_eq!(s.active_tab, BotPanelTab::Browser);
}

/// rust-only: a tab held again for another sign-in, after the first one ended, shows again
#[test]
fn a_tab_held_again_after_its_first_hold_ended_shows_again() {
    let mut s = BotBrowserTabState::new("Planner", WORKSPACE, false, BotPanelTab::Activity);
    let held = |held: bool| vec![tab("tab-1", "Sign in", false, held)];
    s.on_browser_state(WORKSPACE, held(true), None);
    s.back_to_activity();
    s.on_browser_state(WORKSPACE, held(true), None);
    assert_eq!(s.active_tab, BotPanelTab::Activity, "one hold shows once");
    s.on_browser_state(WORKSPACE, held(false), None);
    s.on_browser_state(WORKSPACE, held(true), None);
    assert_eq!(s.active_tab, BotPanelTab::Browser);
}

/// ts: Open sign-in on the Mac moves the person into the Bot's Browser tab, where the held sign-in page is
#[test]
fn open_sign_in_on_the_mac_moves_the_person_into_the_bots_browser_tab_where_the_held_sign_in_page_is() {
    let mut s = BotBrowserTabState::new("Planner", WORKSPACE, false, BotPanelTab::Activity);
    s.on_browser_state(WORKSPACE, vec![tab("tab-1", "Sign in to GitHub", false, true)], Some("tab-1".to_owned()));
    s.on_person_open_sign_in();
    assert_eq!(s.active_tab, BotPanelTab::Browser);
    assert!(s.focus_moved_to_panel);
    let h = mount_with(State { browser: s, variant: BrowserPanelVariant::Bot }, view);
    assert!(all_text(&h).contains("This tab is yours: sign in, then choose I’m done on Planner’s card"));
    assert!(has_role_name(&h, "button", "Back to Planner"));
}

/// rust-only: Bot browser toolbar actions dispatch navigation, menu open and reload, tab switch, and close; taking control stays on the Bot's card
#[test]
fn browser_toolbar_actions_dispatch_navigation_menu_and_tab_close() {
    use aiden_feature_bots_pages::browser_tab::{BotBrowserToolbarAction, bot_browser_panel_with_actions};

    struct ToolbarState {
        browser: BotBrowserTabState,
        actions: Vec<BotBrowserToolbarAction>,
    }

    fn toolbar_view(s: &ToolbarState, _: &mut Cx<ToolbarState>) -> El {
        let (p, t, _) = kit();
        bot_browser_panel_with_actions(
            &s.browser,
            BrowserPanelVariant::Bot,
            Rc::new(|st: &mut ToolbarState, action: BotBrowserToolbarAction| {
                st.browser.apply_toolbar_action(&action);
                st.actions.push(action);
            }),
            &p,
            &t,
        )
    }

    let mut s = BotBrowserTabState::new("Planner", WORKSPACE, true, BotPanelTab::Browser);
    let first = BotBrowserTabInfo {
        can_go_back: true,
        can_go_forward: true,
        ..tab("tab-1", "Sign in to GitHub", false, false)
    };
    let second = BotBrowserTabInfo { loading: true, ..tab("tab-2", "Docs", false, false) };
    s.on_browser_state(WORKSPACE, vec![first, second], Some("tab-1".to_owned()));
    let mut h = mount_with(ToolbarState { browser: s, actions: Vec::new() }, toolbar_view);

    assert!(super::click_role(&mut h, "button", "Back"));
    assert!(super::click_role(&mut h, "button", "Forward"));
    assert!(super::click_role(&mut h, "button", "Reload"));
    assert!(!has_role_name(&h, "button", "Take control"), "the hand-off card owns it");
    assert!(super::click_role(&mut h, "button", "Browser menu"));
    h.settle();
    assert!(super::click_role(&mut h, "menuitem", "Open in system browser"));
    h.settle();
    assert!(super::click_role(&mut h, "button", "Browser menu"));
    h.settle();
    assert!(super::click_role(&mut h, "menuitem", "Hard reload"));
    h.settle();
    assert!(!h.state().browser.menu_open);

    assert!(super::click_role(&mut h, "tab", "Docs"));
    h.settle();
    assert_eq!(h.state().browser.active_browser_tab_id.as_deref(), Some("tab-2"));

    let disabled = |h: &aiden_rune_test::Harness<ToolbarState>, name: &str| {
        super::states(h, "button", name).iter().any(|state| state == "disabled")
    };
    assert!(disabled(&h, "Back") && disabled(&h, "Forward"), "this tab has nowhere to go");
    assert!(super::click_role(&mut h, "button", "Stop loading"));

    assert!(super::click_role(&mut h, "button", "Close Docs"));
    h.settle();
    assert_eq!(h.state().browser.tabs.len(), 1);
    assert_eq!(h.state().browser.active_browser_tab_id.as_deref(), Some("tab-1"));

    assert_eq!(
        h.state().actions,
        vec![
            BotBrowserToolbarAction::GoBack { tab_id: "tab-1".to_owned() },
            BotBrowserToolbarAction::GoForward { tab_id: "tab-1".to_owned() },
            BotBrowserToolbarAction::Reload { tab_id: "tab-1".to_owned(), ignore_cache: false },
            BotBrowserToolbarAction::ToggleMenu,
            BotBrowserToolbarAction::OpenExternal {
                tab_id: "tab-1".to_owned(),
                url: "https://github.com/login".to_owned(),
            },
            BotBrowserToolbarAction::ToggleMenu,
            BotBrowserToolbarAction::Reload { tab_id: "tab-1".to_owned(), ignore_cache: true },
            BotBrowserToolbarAction::SelectTab { tab_id: "tab-2".to_owned() },
            BotBrowserToolbarAction::Stop { tab_id: "tab-2".to_owned() },
            BotBrowserToolbarAction::CloseTab { tab_id: "tab-2".to_owned() },
        ]
    );
}
