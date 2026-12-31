//! port-of: renderer/main/settings-view.test.tsx
//!
//! The Settings sidebar and its search, driven through the whole Settings view. Main's search lists
//! pages, tabs and anchors; the app's also lists single rows, so the counts here are lower bounds.

use aiden_feature_settings::fake::FakeSettingsHost;
use aiden_feature_settings::shell::{SEARCH_KEY, SEARCH_LISTBOX_KEY, SEARCH_LIVE_KEY, nav_key, search_option_key};
use aiden_rune_test::Harness;
use aiden_settings_core::section::available_settings_pages;
use aiden_settings_core::{SettingsCapabilities, SettingsPageId, SettingsSection};

use crate::{a11y_node, field, has_text, mount_shell, states};

fn input_key() -> String {
    format!("{SEARCH_KEY}-input")
}

fn mount(capabilities: Option<SettingsCapabilities>) -> Harness<FakeSettingsHost> {
    let mut host = FakeSettingsHost::new(SettingsSection::Providers);
    host.capabilities = capabilities.unwrap_or_else(|| SettingsCapabilities::electron(true, true, true, true, true));
    host.appearance = Some(aiden_theme::AppearanceConfig::default());
    let mut h = mount_shell(host);
    h.settle();
    h
}

fn search(h: &mut Harness<FakeSettingsHost>, query: &str) {
    h.focus(&input_key());
    h.type_text(query);
    h.settle();
}

fn section(h: &Harness<FakeSettingsHost>) -> SettingsSection {
    h.state().ui.section
}

fn status(h: &Harness<FakeSettingsHost>) -> String {
    h.by_key(SEARCH_LIVE_KEY).and_then(|n| n.info.text.clone()).unwrap_or_default()
}

/// The names of the result options, in order.
fn options(h: &Harness<FakeSettingsHost>) -> Vec<String> {
    h.all_by_role("option").iter().filter_map(|n| n.name().map(str::to_owned)).collect()
}

fn selected(h: &Harness<FakeSettingsHost>) -> Option<String> {
    let chosen = |n: &aiden_rune_test::Node| states(h, n.key()).iter().any(|s| s == "selected");
    h.all_by_role("option").into_iter().find(chosen).and_then(|n| n.name().map(str::to_owned))
}

/// The keys of what the search controls.
fn controls(h: &Harness<FakeSettingsHost>) -> Vec<String> {
    let node = a11y_node(h, &input_key()).expect("the search");
    let ids = node["controls"].as_array().cloned().unwrap_or_default();
    ids.iter().filter_map(|id| id.as_str().map(str::to_owned)).collect()
}

/// The search is a closed combobox: no list, nothing it controls, no active option.
fn assert_closed(h: &Harness<FakeSettingsHost>) {
    assert!(h.by_role("combobox", "Search settings").is_some());
    assert_eq!(field(h, &input_key(), "autoComplete").as_deref(), Some("list"));
    assert!(states(h, &input_key()).iter().any(|s| s == "collapsed"), "{:?}", a11y_node(h, &input_key()));
    assert!(controls(h).is_empty());
    assert_eq!(field(h, &input_key(), "activeDescendant"), None);
    assert!(h.by_key(SEARCH_LISTBOX_KEY).is_none());
}

/// Moves to the option named `name` with the arrows.
fn walk_to(h: &mut Harness<FakeSettingsHost>, name: &str) {
    let index = options(h).iter().position(|o| o == name).unwrap_or_else(|| panic!("{name} in {:?}", options(h)));
    for _ in 0..index {
        h.press("ArrowDown");
    }
    h.settle();
    assert_eq!(selected(h).as_deref(), Some(name));
}

/// ts: browse mode shows all 12 settings pages without listbox semantics or nested rows
#[test]
fn browse_mode_shows_all_12_settings_pages_without_listbox_semantics_or_nested_rows() {
    let h = mount(None);
    assert_closed(&h);
    let pages = available_settings_pages(&h.state().capabilities);
    assert_eq!(pages.len(), 12);
    assert!(pages.iter().all(|page| h.by_key(&nav_key(page.id)).is_some()));
    assert!(h.by_role("button", "Experiments").is_none());
    assert!(options(&h).is_empty());
}

/// ts: searching 'chat bubbles' surfaces Experiments under Preferences and Enter opens it as an anchor
#[test]
fn searching_chat_bubbles_surfaces_experiments_under_preferences_and_enter_opens_it_as_an_anchor() {
    let mut h = mount(None);
    search(&mut h, "chat bubbles");
    walk_to(&mut h, "Preferences: Experiments, Section");
    h.press("Enter");
    h.settle();
    assert_eq!(section(&h), SettingsSection::Experiments);
    assert!(h.state().ui.anchor.is_some());
    assert!(h.by_role("switch", "Chat bubbles").is_some());
}

/// ts: searching 'open links' surfaces Links under Preferences and Enter opens it with replace navigation
#[test]
fn searching_open_links_surfaces_links_under_preferences_and_enter_opens_it() {
    let mut h = mount(None);
    search(&mut h, "open links");
    assert!(h.by_role("listbox", "Settings search results").is_some());
    assert!(states(&h, &input_key()).iter().any(|s| s == "expanded"));
    assert_eq!(controls(&h), [SEARCH_LISTBOX_KEY]);
    let links = search_option_key(SettingsPageId::Preferences, SettingsSection::Links);
    assert_eq!(selected(&h).as_deref(), Some("Preferences: Links, Section"));
    assert!(field(&h, &input_key(), "activeDescendant").is_some_and(|k| k.ends_with(&links)));
    assert!(status(&h).contains("matching setting"));
    h.press("Enter");
    h.settle();
    assert_eq!(section(&h), SettingsSection::Links);
    assert!(h.state().ui.anchor.is_some());
}

/// ts: searching 'bot' surfaces Bots, Bot computers, and Bot bubbles under Devices & Bots with MatchText highlights and arrow-key navigation
#[test]
fn searching_bot_surfaces_bots_bot_computers_and_bot_bubbles_and_the_arrows_walk_them() {
    let mut h = mount(None);
    search(&mut h, "bot");
    let names = options(&h);
    assert_eq!(status(&h), format!("{} matching settings", names.len()));
    let at = |name: &str| names.iter().position(|o| o == name).unwrap_or_else(|| panic!("{name} in {names:?}"));
    let bots = at("Devices & Bots: Bots, Tab");
    assert_eq!(at("Devices & Bots: Bot computers, Tab"), bots + 1);
    assert_eq!(at("Devices & Bots: Bot bubbles, Section"), bots + 2);

    walk_to(&mut h, &names[bots]);
    for (name, opened) in [
        (&names[bots], SettingsSection::Bots),
        (&names[bots + 1], SettingsSection::BotComputers),
        (&names[bots + 2], SettingsSection::BotBubbles),
    ] {
        assert_eq!(selected(&h).as_ref(), Some(name));
        h.focus(&input_key());
        h.press("Enter");
        h.settle();
        assert_eq!(section(&h), opened);
        h.focus(&input_key());
        h.press("ArrowDown");
        h.settle();
    }
    // ArrowUp walks back and wraps from the first option to the last.
    for _ in 0..bots + 3 {
        h.press("ArrowUp");
    }
    h.settle();
    assert_eq!(selected(&h).as_ref(), names.first());
    h.press("ArrowUp");
    h.settle();
    assert_eq!(selected(&h).as_ref(), names.last());
}

/// ts: Home and End in search input keep text editing free and do not jump listbox options
#[test]
fn home_and_end_in_search_input_keep_text_editing_free_and_do_not_jump_listbox_options() {
    let mut h = mount(None);
    search(&mut h, "bot");
    let names = options(&h);
    h.press("ArrowDown");
    h.settle();
    assert_eq!(selected(&h).as_ref(), Some(&names[1]));
    for key in ["End", "Home"] {
        h.press(key);
        h.settle();
        assert_eq!(selected(&h).as_ref(), Some(&names[1]), "{key}");
    }
    // Home moved the caret to the start of the text: what is typed next goes there.
    h.type_text("ro");
    assert_eq!(h.state().ui.search.text, "robot");
}

/// ts: pressing Enter on the Clear button clears the search query without navigating to the active option
#[test]
fn pressing_enter_on_the_clear_button_clears_the_search_query_without_navigating_to_the_active_option() {
    let mut h = mount(None);
    search(&mut h, "open links");
    let clear = h.by_role("button", "Clear settings search").expect("Clear");
    h.focus(clear.key());
    h.press("Enter");
    h.settle();
    assert_eq!(h.state().ui.search.text, "");
    assert_closed(&h);
    assert_eq!(section(&h), SettingsSection::Providers);
}

/// ts: searching 'connect' disambiguates Skills & Connectors and Connections with matching tabs
#[test]
fn searching_connect_disambiguates_skills_connectors_and_connections_with_matching_tabs() {
    let mut h = mount(None);
    search(&mut h, "connect");
    let names = options(&h);
    for name in [
        "Skills & Connectors: Connectors, Tab",
        "Connections: Control this device, Tab",
        "Connections: Control other devices, Tab",
        "Connections: Apps using Aiden, Tab",
    ] {
        assert!(names.iter().any(|o| o == name), "{name} in {names:?}");
    }
    let connectors = search_option_key(SettingsPageId::SkillsConnectors, SettingsSection::Mcp);
    assert_eq!(field(&h, &connectors, "description").as_deref(), Some("Skills, MCP connectors & hooks"));
    let apps = search_option_key(SettingsPageId::Connections, SettingsSection::OtherApps);
    assert_eq!(field(&h, &apps, "description").as_deref(), Some("Paired devices & local apps"));
    assert!(h.click(&apps));
    h.settle();
    assert_eq!(section(&h), SettingsSection::OtherApps);
}

/// ts: on Linux where Devices & Bots collapses to Bots, searching 'message each other' keeps Bots clickable as a presentation header and surfaces Bot messaging
#[test]
fn on_linux_searching_message_each_other_keeps_bots_clickable_as_a_presentation_header() {
    let mut h = mount(Some(SettingsCapabilities::electron(false, false, false, false, true)));
    search(&mut h, "message each other");
    assert_eq!(options(&h).first().map(String::as_str), Some("Bots: Bot messaging, Section"));
    assert!(h.by_role("button", "Bots").is_none(), "the page is a heading of its results, not a control");
    assert!(has_text(&h, "Bots"));
    assert!(h.click(&nav_key(SettingsPageId::DevicesBots)));
    h.settle();
    assert_eq!(section(&h), SettingsSection::Bots);
}

/// ts: pressing Escape clears the query, resets selection, blurs input, and restores browse mode
#[test]
fn pressing_escape_clears_the_query_resets_selection_blurs_input_and_restores_browse_mode() {
    let mut h = mount(None);
    search(&mut h, "bot");
    h.press("ArrowDown");
    h.press("Escape");
    h.settle();
    assert_eq!(h.state().ui.search.text, "");
    assert_eq!(h.state().ui.search_active_index, 0);
    assert_closed(&h);
    assert!(h.focused().is_none_or(|k| !k.ends_with(&input_key())));
    assert_eq!(status(&h), "");
}

/// ts: no-match search announces 0 matching settings without mounting an empty listbox
#[test]
fn no_match_search_announces_0_matching_settings_without_mounting_an_empty_listbox() {
    let mut h = mount(None);
    search(&mut h, "not-a-real-settings-section");
    assert_closed(&h);
    assert!(has_text(&h, "No settings match “not-a-real-settings-section”"));
    assert_eq!(status(&h), "0 matching settings");
}
