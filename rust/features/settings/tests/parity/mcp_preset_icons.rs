//! port-of: renderer/components/settings/mcp-preset-icons.test.ts

use std::collections::HashSet;

use aiden_feature_settings::mcp::icons::{
    PLUGIN_ICON_CATALOG_IDS, PresetIconMark, plugin_icon_initial, preset_icon_mark,
};
use aiden_feature_settings::mcp::view::COMPOSIO_APPS;
use aiden_mcp::catalog::connector_catalog;

/// ts: connectors without a brand mark render a hidden, centered name initial
#[test]
fn connectors_without_a_brand_mark_render_a_hidden_centered_name_initial() {
    assert_eq!(preset_icon_mark("granola", "Granola"), PresetIconMark::Initial("G".to_owned()));
    assert_eq!(plugin_icon_initial("Dropbox"), "D");
    assert_eq!(plugin_icon_initial("monday.com"), "M");
    assert_eq!(plugin_icon_initial("  granola"), "G");
    assert_eq!(plugin_icon_initial("!!"), "?");
}

/// ts: every mapped connector or Composio app renders a decorative brand mark
#[test]
fn every_mapped_connector_or_composio_app_renders_a_decorative_brand_mark() {
    let mut known_ids: HashSet<String> = connector_catalog().into_iter().map(|entry| entry.id).collect();
    for (id, _) in COMPOSIO_APPS {
        known_ids.insert((*id).to_owned());
    }
    for &id in PLUGIN_ICON_CATALOG_IDS {
        assert!(known_ids.contains(id), "icon mapping for unknown connector {id}");
        match preset_icon_mark(id, id) {
            PresetIconMark::Svg { view_box, path } => {
                assert!(!view_box.is_empty(), "{id} has a viewBox");
                assert!(path.starts_with('M') || path.starts_with('m'), "{id} has a drawn path");
            }
            PresetIconMark::Initial(_) => panic!("{id} should render a brand mark, not an initial"),
        }
    }
}

/// ts: Figma Desktop shares Figma's mark
#[test]
fn figma_desktop_shares_figmas_mark() {
    assert_eq!(preset_icon_mark("figma-desktop", "Figma Desktop"), preset_icon_mark("figma", "Figma"));
}

/// rust-only (`#1072` UI-17): Umami Cloud + Self-hosted setup and URL-bound key rebinding.
#[test]
fn umami_preset_setup_supports_cloud_and_self_hosted_modes_and_rebinds_api_key_on_address_change() {
    use aiden_feature_settings::SettingsHost;
    use aiden_feature_settings::mcp::PresetHostingMode;
    use rune::TextEdit;

    use super::mcp_settings::{McpTestHost, button_named, mount_mcp, open_advanced, preset_record, replace_text};
    use crate::is_disabled;

    assert!(matches!(preset_icon_mark("umami", "Umami Analytics"), PresetIconMark::Svg { .. }));

    let mut h = mount_mcp(McpTestHost::default());
    h.update(|s, _| {
        s.settings_ui_mut().mcp.search = TextEdit::new("umami");
    });
    let setup = button_named(&h, "Set Up Umami Analytics").unwrap();
    h.click(&setup);
    assert_eq!(h.state().settings_ui().mcp.setup.as_ref().unwrap().hosting, PresetHostingMode::Cloud);
    assert_eq!(h.state().settings_ui().mcp.setup.as_ref().unwrap().effective_url(), "https://cloud.umami.is/mcp");
    assert!(is_disabled(&h, &button_named(&h, "Connect").unwrap()));

    let self_hosted_radio = h
        .all_by_role("radio")
        .into_iter()
        .find(|n| n.name().is_some_and(|s| s.starts_with("Self-hosted")))
        .unwrap()
        .key()
        .to_owned();
    h.click(&self_hosted_radio);
    assert_eq!(h.state().settings_ui().mcp.setup.as_ref().unwrap().hosting, PresetHostingMode::SelfHosted);
    replace_text(&mut h, "mcp-preset-self-hosted-url", "https://analytics.example.com");
    assert_eq!(
        h.state().settings_ui().mcp.setup.as_ref().unwrap().effective_url(),
        "https://analytics.example.com/mcp"
    );
    replace_text(&mut h, "mcp-preset-api-key", "umami_secret_123");
    let connect = button_named(&h, "Connect").unwrap();
    assert!(!is_disabled(&h, &connect));
    h.click(&connect);
    assert!(h.state().settings_ui().mcp.setup.is_none());
    assert_eq!(h.state().saved_calls[0].0.url.as_deref(), Some("https://analytics.example.com/mcp"));
    assert_eq!(h.state().preset_key_calls, vec![("preset-umami".to_owned(), "umami_secret_123".to_owned())]);

    let mut umami_state = preset_record("umami");
    umami_state.configured = true;
    umami_state.ready = true;
    let saved_self_hosted = h.state().saved_calls[0].0.clone();
    let mut host2 = McpTestHost::default();
    host2.servers = Ok(vec![saved_self_hosted]);
    host2.presets = Ok(vec![umami_state]);
    let mut h2 = mount_mcp(host2);
    open_advanced(&mut h2, "preset-umami");
    let manage = button_named(&h2, "Manage Umami Analytics").unwrap();
    h2.click(&manage);
    assert_eq!(h2.state().settings_ui().mcp.setup.as_ref().unwrap().hosting, PresetHostingMode::SelfHosted);
    assert!(h2.state().settings_ui().mcp.setup.as_ref().unwrap().has_key_for_draft());
    let cloud_radio = h2
        .all_by_role("radio")
        .into_iter()
        .find(|n| n.name().is_some_and(|s| s.starts_with("Umami Cloud")))
        .unwrap()
        .key()
        .to_owned();
    h2.click(&cloud_radio);
    assert!(!h2.state().settings_ui().mcp.setup.as_ref().unwrap().has_key_for_draft());
    assert!(is_disabled(&h2, &button_named(&h2, "Save").unwrap()));
}

/// rust-only (`#1073` UI-16): detail page groups read-only/change tools, caps at 5, returns focus.
#[test]
fn connector_detail_groups_read_only_and_change_tools_caps_at_five_and_returns_focus_to_tile_on_back() {
    use aiden_feature_settings::SettingsHost;
    use aiden_feature_settings::mcp::view;
    use aiden_mcp::status_events::{McpLiveState, McpLiveStatus, McpToolSummary};

    use super::mcp_settings::{McpTestHost, button_named, mount_mcp, open_connector, switch_named};
    use crate::has_text;

    let mut tools = Vec::new();
    for i in 1..=6 {
        tools.push(McpToolSummary {
            name: format!("read_{i}"),
            title: Some(format!("Read {i}")),
            read_only: Some(true),
        });
    }
    tools.push(McpToolSummary {
        name: "create_item".to_owned(),
        title: Some("Create item".to_owned()),
        read_only: Some(false),
    });
    let mut host = McpTestHost::default();
    host.live_status = vec![McpLiveStatus {
        server_id: "mcp-files".to_owned(),
        state: Some(McpLiveState::Connected),
        tool_count: Some(7),
        ..McpLiveStatus::default()
    }];
    host.tool_list = Some(tools);
    let mut h = mount_mcp(host);
    open_connector(&mut h, "mcp-files");

    assert!(has_text(&h, "Look things up"));
    assert!(has_text(&h, "6 of 6 on"));
    assert!(has_text(&h, "Make changes"));
    assert!(has_text(&h, "1 of 1 on"));
    assert!(switch_named(&h, "Let the model use Read 5").is_some());
    assert!(switch_named(&h, "Let the model use Read 6").is_none());

    let show_all = button_named(&h, "Show all 6").unwrap();
    h.click(&show_all);
    assert!(switch_named(&h, "Let the model use Read 6").is_some());

    let group_sw = switch_named(&h, "Let the model use every tool to look things up").unwrap();
    h.click(&group_sw);
    assert_eq!(h.state().saved_calls.len(), 1);
    assert_eq!(h.state().saved_calls[0].0.hidden_tools.len(), 6);

    let back = button_named(&h, "Back to Connectors").unwrap();
    h.click(&back);
    assert!(h.state().settings_ui().mcp.detail_id.is_none());
    assert_eq!(h.focused().as_deref(), Some(view::connector_tile_key("mcp-files").as_str()));
}

/// rust-only (`#1073` UI-16): Fix button for attention status and search Open for owned connectors.
#[test]
fn connector_detail_offers_fix_for_attention_status_and_search_offers_open_for_owned_connectors() {
    use aiden_feature_settings::SettingsHost;
    use aiden_feature_settings::mcp::view;
    use aiden_mcp::presets::{McpPresetHost, server_from_preset};
    use rune::TextEdit;

    use super::mcp_settings::{McpTestHost, button_named, catalog_preset_states, mount_mcp};
    use crate::has_text;

    let linear_preset = connector_catalog().into_iter().find(|p| p.id == "linear").unwrap();
    let linear = server_from_preset(&linear_preset, None, &McpPresetHost::current()).unwrap();
    let mut presets = catalog_preset_states();
    if let Some(p) = presets.iter_mut().find(|p| p.preset.id == "linear") {
        p.configured = true;
        p.ready = false;
        p.needs_sign_in = true;
    }
    let mut host = McpTestHost::default();
    host.servers = Ok(vec![linear.clone()]);
    host.presets = Ok(presets);
    let mut h = mount_mcp(host);

    assert!(h.by_key(&view::connector_tile_key(&linear.id)).is_some());
    assert!(h.by_key(&view::connector_card_key("linear")).is_none());
    h.update(|s, _| {
        s.settings_ui_mut().mcp.search = TextEdit::new("linear");
    });
    let open_btn = button_named(&h, "Open Linear").unwrap();
    h.click(&open_btn);

    assert!(has_text(&h, "Needs sign-in"));
    let fix = button_named(&h, "Fix Linear").unwrap();
    h.click(&fix);
    assert!(h.state().settings_ui().mcp.setup.is_some());
}

/// rust-only (`#1073` M3 + `#1072` m1/m2): navigating away from or re-selecting Connectors resets
/// detail_id to the overview, stale detail_id clears when a server disappears, and Umami shows
/// Hosting + docs/key-help links.
#[test]
fn connectors_detail_resets_on_navigation_stale_id_clears_and_umami_shows_hosting_and_links() {
    use aiden_feature_settings::SettingsHost;
    use aiden_feature_settings::mcp::view;
    use aiden_feature_settings::shell::open_section;
    use aiden_settings_core::section::SettingsSection;
    use rune::TextEdit;

    use super::mcp_settings::{McpTestHost, button_named, mount_mcp, open_connector};
    use crate::has_text;

    let mut h = mount_mcp(McpTestHost::default());
    open_connector(&mut h, "mcp-files");
    assert_eq!(h.state().settings_ui().mcp.detail_id.as_deref(), Some("mcp-files"));

    // Re-selecting Connectors in Settings nav returns to the overview (M3).
    h.update(|s, tx| open_section(s, SettingsSection::Mcp, tx));
    h.settle();
    assert!(h.state().settings_ui().mcp.detail_id.is_none());

    // Leaving Connectors to another section also clears detail_id (M3).
    open_connector(&mut h, "mcp-files");
    assert_eq!(h.state().settings_ui().mcp.detail_id.as_deref(), Some("mcp-files"));
    h.update(|s, tx| open_section(s, SettingsSection::About, tx));
    h.settle();
    assert!(h.state().settings_ui().mcp.detail_id.is_none());

    // If the open server disappears externally, detail_id clears so re-adding never auto-reopens.
    h.update(|s, tx| open_section(s, SettingsSection::Mcp, tx));
    open_connector(&mut h, "mcp-files");
    h.update(|s, _| s.servers = Ok(Vec::new()));
    h.settle();
    assert!(h.state().settings_ui().mcp.detail_id.is_none());

    // Umami setup dialog shows "Hosting" (m2) and docs + key-help links (m1).
    h.update(|s, _| s.settings_ui_mut().mcp.search = TextEdit::new("umami"));
    let setup = button_named(&h, "Set Up Umami Analytics").unwrap();
    h.click(&setup);
    assert!(has_text(&h, "Hosting"));
    // Both are `<a>` in main (mcp-preset-setup.tsx:546-555, :632-643).
    let links: Vec<_> = h.all_by_role("link").iter().filter_map(|n| n.name().map(str::to_owned)).collect();
    assert!(links.iter().any(|name| name == "Get a key from Umami Analytics"), "{links:?}");
    assert!(links.iter().any(|name| name == "Umami Analytics docs"), "{links:?}");

    let self_hosted = h
        .all_by_role("radio")
        .into_iter()
        .find(|n| n.name().is_some_and(|s| s.starts_with("Self-hosted")))
        .unwrap()
        .key()
        .to_owned();
    h.click(&self_hosted);
    let links: Vec<_> = h.all_by_role("link").iter().filter_map(|n| n.name().map(str::to_owned)).collect();
    assert!(links.iter().any(|name| name == "How to create a self-hosted API key"), "{links:?}");
    assert!(links.iter().any(|name| name == "Umami Analytics docs"), "{links:?}");
    let _ = view::MCP_PAGE_KEY;
}
