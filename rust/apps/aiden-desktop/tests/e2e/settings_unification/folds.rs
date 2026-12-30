//! The cards that hold a page's rarely changed settings (`SettingsDisclosure`, #1192): closed, with
//! what is set in one line, which a restart keeps and a settings search opens.

use aiden_feature_scheduled::settings_page::NEW_TASK_DEFAULTS_KEY;
use aiden_feature_settings::appearance::CHAT_DETAILS_KEY;
use aiden_feature_settings::quick_chat;
use aiden_feature_settings::search::{hit_key, search_index};
use aiden_feature_settings::shell::SEARCH_KEY;
use aiden_settings_core::SettingsSection;

use super::{click_revealed, launched, wait_for_settings};
use crate::{is_expanded, open_settings_card, open_settings_section};

#[test]
fn a_card_says_what_is_set_inside_it_after_it_closes_and_after_a_restart() {
    let mut app = launched();
    open_settings_section(&mut app, SettingsSection::Appearance);
    assert!(app.button("Quick Chat Temporary · Stays open").is_some());
    open_settings_card(&mut app, quick_chat::GROUP_KEY);
    click_revealed(&mut app, quick_chat::KEEP_OPEN_KEY);
    click_revealed(&mut app, quick_chat::GROUP_KEY);
    app.wait_until("the card to close", |a| a.h.by_key(quick_chat::KEEP_OPEN_KEY).is_none());
    let says = "Quick Chat Temporary · Hides on click outside";
    assert!(app.button(says).is_some());
    wait_for_settings(&mut app, "the choice", |s| {
        s.get("quickChatKeepOpenOnBlur").and_then(aiden_json::Value::as_bool) == Some(false)
    });

    let mut app = app.relaunch();
    open_settings_section(&mut app, SettingsSection::Appearance);
    assert!(app.button(says).is_some());
    assert!(!is_expanded(&app, quick_chat::GROUP_KEY));

    // Open cards close with their page.
    open_settings_card(&mut app, quick_chat::GROUP_KEY);
    open_settings_section(&mut app, SettingsSection::ScheduledTasks);
    open_settings_card(&mut app, NEW_TASK_DEFAULTS_KEY);
    open_settings_section(&mut app, SettingsSection::Appearance);
    assert!(!is_expanded(&app, quick_chat::GROUP_KEY));
    open_settings_section(&mut app, SettingsSection::ScheduledTasks);
    assert!(!is_expanded(&app, NEW_TASK_DEFAULTS_KEY));
}

#[test]
fn a_settings_search_opens_the_card_that_holds_the_row() {
    let mut app = launched();
    for (title, row, card) in [
        ("Show tool activity", "appearance-tool-activity-row", CHAT_DETAILS_KEY),
        ("Default timezone", "sched-timezone-row", NEW_TASK_DEFAULTS_KEY),
    ] {
        open_settings_section(&mut app, SettingsSection::Providers);
        app.fill(&format!("{SEARCH_KEY}-input"), title);
        let hit = hit_key(search_index(app.state()).get(row).expect("the row is listed"));
        app.wait_until(title, |a| a.h.by_key(&hit).is_some());
        app.click_key(&hit);
        app.wait_until("the row", |a| a.h.by_key(row).is_some());
        assert!(is_expanded(&app, card), "{title} opened {card}");
        app.fill(&format!("{SEARCH_KEY}-input"), "");
    }
}
