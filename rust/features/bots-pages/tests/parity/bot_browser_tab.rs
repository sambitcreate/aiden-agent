//! port-of: renderer/main/bots/bot-browser-tab.test.tsx
//!
//! When the panel turns to the Bot's browser. The browser it shows is the shared panel, whose Bot
//! variant `features/browser/tests/parity/bot_panel.rs` covers.

use aiden_feature_bots_pages::browser_tab::{BotBrowserTabInfo, BotBrowserTabState, BotPanelTab, BrowserTabHold};

const WORKSPACE: &str = "bot-home-1";

fn tab(id: &str, title: &str, agent_controlling: bool, held: bool) -> BotBrowserTabInfo {
    BotBrowserTabInfo {
        id: id.to_owned(),
        workspace_id: WORKSPACE.to_owned(),
        url: "https://github.com/login".to_owned(),
        title: title.to_owned(),
        agent_controlling,
        held_for_person: if held { Some(BrowserTabHold { reason: "sign_in".to_owned() }) } else { None },
    }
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

    // Another Bot's browser opening a tab changes nothing here.
    s.on_browser_show("bot-home-2", "x");
    assert_eq!(s.active_tab, BotPanelTab::Browser);
    assert_eq!(s.active_browser_tab_id.as_deref(), Some("tab-1"));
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
}
