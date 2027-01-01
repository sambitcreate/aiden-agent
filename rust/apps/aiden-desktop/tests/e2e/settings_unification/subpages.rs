//! port-of: renderer/components/settings/settings-page.test.tsx
//!
//! Desktop E2E: a page that opens in place of a whole Settings page (`SettingsSubpage`, #1189) has
//! the only heading, no tabs, starts at the top with the focus on that heading, and Back returns to
//! the control that opened it.

use aiden_e2e::{AppHarness, Options};
use aiden_feature_settings::SettingsHost as _;
use aiden_feature_settings::mcp::detail::{MCP_DETAIL_BACK_KEY, MCP_DETAIL_HEADING_KEY};
use aiden_feature_settings::mcp::view::connector_tile_key;
use aiden_feature_settings::shell::{PAGE_KEY, nav_key};
use aiden_feature_settings::web_search::{BROWSE_PROVIDERS_KEY, BROWSER_HEADING_KEY, DETAIL_HEADING_KEY};
use aiden_feature_voice::local_voice::{MANAGE_MODELS_KEY, MODELS_HEADING_KEY};
use aiden_mcp::server::{McpServer, McpTransport};
use aiden_settings_core::{SettingsPageId, SettingsSection};
use serde_json::Value;

use crate::click_into_view;

/// The level 1 headings inside the page; Settings' own toolbar title is above it.
fn page_headings(app: &AppHarness) -> Vec<String> {
    fn walk(node: &Value, in_page: bool, out: &mut Vec<String>) {
        let in_page = in_page
            || node["key"].as_str().is_some_and(|key| key == PAGE_KEY || key.ends_with(&format!("/{PAGE_KEY}")));
        if in_page && node["role"] == "heading" && node["level"].as_u64() == Some(1) {
            out.push(node["name"].as_str().unwrap_or_default().to_owned());
        }
        for child in node["children"].as_array().into_iter().flatten() {
            walk(child, in_page, out);
        }
    }
    let mut out = Vec::new();
    walk(&app.h.a11y(), false, &mut out);
    out
}

/// The page is `title` with its tab strip, and the focus is on `opener`.
fn assert_page(app: &mut AppHarness, title: &str, opener: &str) {
    app.wait_until(&format!("the {title} page"), |a| page_headings(a) == [title]);
    assert!(app.role("tablist", title).is_some(), "{title} has its tabs back");
    app.wait_until(&format!("focus on {opener}"), |a| focus_is(a, opener));
}

/// `title` has taken the page's place, from its top, with the focus on its heading.
fn assert_subpage(app: &mut AppHarness, title: &str, heading_key: &str) {
    app.wait_until(&format!("the {title} subpage"), |a| page_headings(a) == [title]);
    assert!(app.all("tablist").is_empty(), "{title} hides the page's tabs");
    app.wait_until(&format!("focus on {title}"), |a| focus_is(a, heading_key));
    let content = app.h.by_key(aiden_feature_settings::shell::CONTENT_KEY).expect("the content").info.rect;
    let page = app.h.by_key(PAGE_KEY).expect("the page").info.rect;
    assert!(page[1] >= content[1], "{title} opens at the top: {page:?} in {content:?}");
}

fn focus_is(app: &AppHarness, key: &str) -> bool {
    app.h.focused().is_some_and(|focused| focused == key || focused.ends_with(&format!("/{key}")))
}

fn launched() -> AppHarness {
    aiden_desktop::providers::services::install_memory_keyring_for_test();
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    app
}

#[test]
fn search_providers_and_one_providers_details_take_the_place_of_web_and_media() {
    let mut app = launched();
    crate::open_settings_section(&mut app, SettingsSection::Websearch);
    click_into_view(&mut app, BROWSE_PROVIDERS_KEY);
    assert_subpage(&mut app, "Browse providers", BROWSER_HEADING_KEY);
    let exa = "settings-web-search-provider-row-exa";
    click_into_view(&mut app, exa);
    assert_subpage(&mut app, "Exa", DETAIL_HEADING_KEY);

    app.click_button("All providers");
    app.wait_until("the list again", |a| page_headings(a) == ["Browse providers"]);
    app.wait_until("focus on Exa", |a| focus_is(a, exa));
    app.click_button("Back to Web Search");
    assert_page(&mut app, "Web & Media", BROWSE_PROVIDERS_KEY);

    // Choosing Web & Media again closes both levels.
    click_into_view(&mut app, BROWSE_PROVIDERS_KEY);
    click_into_view(&mut app, exa);
    assert_subpage(&mut app, "Exa", DETAIL_HEADING_KEY);
    app.click_key(&nav_key(SettingsPageId::WebMedia));
    app.wait_until("the page itself", |a| page_headings(a) == ["Web & Media"]);
    assert!(app.role("switch", "Allow Web Search").is_some());
}

#[test]
fn a_connectors_page_takes_the_place_of_skills_and_connectors() {
    let app = launched();
    let server = McpServer {
        id: "mcp-files".to_owned(),
        name: "Files".to_owned(),
        transport: McpTransport::Http,
        url: Some("http://127.0.0.1:9/mcp".to_owned()),
        enabled: false,
        ..McpServer::default()
    };
    let servers = aiden_json::Value::Array(vec![server.to_value()]);
    let save = |doc: &mut aiden_json::Value| {
        if let Some(doc) = doc.as_object_mut() {
            doc.insert("mcpServers", servers.clone());
        }
        Ok(())
    };
    app.state().services.stores.portable.update(save, &|| true, None).expect("save the connector");
    let mut app = app.relaunch();
    crate::open_settings_section(&mut app, SettingsSection::Mcp);
    let tile = connector_tile_key("mcp-files");
    app.wait_until("the connector", |a| a.h.by_key(&tile).is_some());
    click_into_view(&mut app, &tile);
    assert_subpage(&mut app, "Files", MCP_DETAIL_HEADING_KEY);
    assert!(app.button("Back to Connectors").is_some());
    click_into_view(&mut app, MCP_DETAIL_BACK_KEY);
    assert_page(&mut app, "Skills & Connectors", &tile);

    // Leaving for another page closes it too.
    click_into_view(&mut app, &tile);
    assert_subpage(&mut app, "Files", MCP_DETAIL_HEADING_KEY);
    app.click_key(&nav_key(SettingsPageId::Preferences));
    app.wait_until("Preferences", |a| page_headings(a) == ["Preferences"]);
    crate::open_settings_section(&mut app, SettingsSection::Mcp);
    app.wait_until("the overview", |a| page_headings(a) == ["Skills & Connectors"]);
}

/// ts: the Transcription models subpage replaces the parent Voice & Speech h1 and tab strip
/// (settings-page.test.tsx:695); opening Manage Models hides parent tabs and sibling Voice groups,
/// focuses h1, restores focus on back, and resets on sidebar re-select (voice-settings.test.tsx:361)
#[test]
fn the_transcription_models_take_the_place_of_voice_and_speech() {
    const GROUPS: [&str; 4] = [
        "dictation-shortcut-settings",
        "dictation-vocabulary-group",
        "dictation-history-controls",
        "local-voice-performance-fold",
    ];
    let mut app = launched();
    crate::open_settings_section(&mut app, SettingsSection::Voice);
    app.wait_until("the Voice page", |a| a.h.by_key(MANAGE_MODELS_KEY).is_some());
    assert_eq!(page_headings(&app), ["Voice & Speech"]);
    for group in GROUPS {
        assert!(app.h.by_key(group).is_some(), "{group}");
    }
    click_into_view(&mut app, MANAGE_MODELS_KEY);
    assert_subpage(&mut app, "Transcription models", MODELS_HEADING_KEY);
    for group in GROUPS {
        assert!(app.h.by_key(group).is_none(), "{group} is behind the models");
    }
    app.click_button("Back to Voice");
    assert_page(&mut app, "Voice & Speech", MANAGE_MODELS_KEY);
    for group in GROUPS {
        assert!(app.h.by_key(group).is_some(), "{group}");
    }

    click_into_view(&mut app, MANAGE_MODELS_KEY);
    assert_subpage(&mut app, "Transcription models", MODELS_HEADING_KEY);
    app.click_key(&nav_key(SettingsPageId::VoiceSpeech));
    app.wait_until("the page itself", |a| page_headings(a) == ["Voice & Speech"]);
}

/// rust-only (`areNotificationPreviewsEnabled`): with a damaged `settings.json` banners show no
/// message text, and Settings says so.
#[test]
fn notifications_shows_previews_as_off_while_the_saved_choice_cannot_be_read() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    let settings = app.paths().user_data.join("settings.json");
    assert!(app.state().notification_previews());
    let app = app.relaunch_with(|_| std::fs::write(&settings, b"{\"settings\":{\"notif").expect("a damaged file"));
    assert!(!app.state().notification_previews(), "no banner shows message text now");
}
