//! port-of: renderer/components/settings/mcp-settings.test.tsx
//!
//! A saved connector's own page: its Advanced card, and how it takes the place of the whole page.

use super::*;

/// ts: connector detail folds Advanced in SettingsDisclosure with live summary, opens when hidden, and keeps Remove outside
/// main: connector detail folds Advanced in SettingsDisclosure with live summary, opens when hidden,
/// and keeps Remove outside (mcp-settings.test.tsx:218)
#[test]
fn connector_detail_folds_advanced_in_settings_disclosure_with_live_summary_opens_when_hidden_and_keeps_remove_outside()
{
    let mut h = mount_mcp(McpTestHost::default());
    open_connector(&mut h, "mcp-files");
    let folded = "Advanced On demand · Command, arguments and environment";
    assert!(button_named(&h, folded).is_some());
    assert!(h.by_role("radio", "On demand").is_none(), "Advanced is closed");
    assert!(button_named(&h, "Remove Files").is_some(), "Remove stays outside the fold");
    // The summary follows the choice made inside.
    h.click(detail::MCP_DETAIL_ADVANCED_KEY);
    let always = role_named(&h, "radio", "Always visible").expect("Model access");
    h.click(&always);
    assert!(button_named(&h, "Advanced Always visible · Command, arguments and environment").is_some());

    let mut srv = local_server();
    srv.exposure = McpExposure::Hidden;
    let mut host = McpTestHost::default();
    host.servers = Ok(vec![srv]);
    let mut h = mount_mcp(host);
    open_connector(&mut h, "mcp-files");
    assert!(button_named(&h, "Advanced Off for the model · Command, arguments and environment").is_some());
    let on_demand = role_named(&h, "radio", "On demand").expect("Advanced opened by itself");
    // It stays open once the reason is gone, and closes with the page.
    h.click(&on_demand);
    h.settle();
    assert!(button_named(&h, folded).is_some());
    assert!(role_named(&h, "radio", "On demand").is_some());
    h.click(aiden_feature_settings::mcp::detail::MCP_DETAIL_BACK_KEY);
    open_connector(&mut h, "mcp-files");
    assert!(role_named(&h, "radio", "On demand").is_none());
}

/// ts: opening a connector detail inside SettingsPage renders one h1, hides tabs, focuses heading, and resets on sidebar re-select
/// main: opening a connector detail inside SettingsPage renders one h1, hides tabs, focuses heading,
/// and resets on sidebar re-select (mcp-settings.test.tsx:2351)
#[test]
fn opening_a_connector_detail_inside_settings_page_renders_one_h1_hides_tabs_focuses_heading_and_resets_on_sidebar_re_select()
 {
    use aiden_feature_settings::mcp::detail::{MCP_DETAIL_BACK_KEY, MCP_DETAIL_HEADING_KEY};
    use aiden_feature_settings::shell::{open_section, shell};
    fn h1(h: &Harness<McpTestHost>) -> Vec<String> {
        let mut names = Vec::new();
        crate::settings_design::h1_names(&crate::a11y_node(h, "settings-page").expect("the page"), &mut names);
        names
    }
    fn focus_on(h: &Harness<McpTestHost>, key: &str) {
        let focused = h.focused();
        assert!(focused.as_deref().is_some_and(|k| k.ends_with(key)), "focus is on {focused:?}, not {key}");
    }
    let mut host = McpTestHost::default();
    host.inner.capabilities = aiden_settings_core::SettingsCapabilities::electron(true, true, true, true, true);
    host.settings_ui_mut().section = aiden_settings_core::SettingsSection::Mcp;
    let mut h = Harness::mount(host, |s, _| shell(s, &s.settings_look()), (1280.0, 1400.0), false);
    h.settle();
    assert_eq!(h1(&h), ["Skills & Connectors"]);
    assert!(h.by_role("tablist", "Skills & Connectors").is_some());

    open_connector(&mut h, "mcp-files");
    h.settle();
    assert_eq!(h1(&h), ["Files"]);
    assert!(h.by_role("tablist", "Skills & Connectors").is_none());
    focus_on(&h, MCP_DETAIL_HEADING_KEY);

    assert!(button_named(&h, "Back to Connectors").is_some());
    assert!(h.click(MCP_DETAIL_BACK_KEY));
    h.settle();
    assert_eq!(h1(&h), ["Skills & Connectors"]);
    assert!(h.by_role("tablist", "Skills & Connectors").is_some());
    focus_on(&h, &view::connector_tile_key("mcp-files"));

    open_connector(&mut h, "mcp-files");
    h.settle();
    h.update(|s, tx| open_section(s, aiden_settings_core::SettingsSection::Mcp, tx));
    h.settle();
    assert_eq!(h1(&h), ["Skills & Connectors"]);

    // A connector that goes while its page is open leaves the overview, with focus on its heading.
    open_connector(&mut h, "mcp-files");
    h.update(|s, _| s.servers = Ok(Vec::new()));
    h.settle();
    assert_eq!(h1(&h), ["Skills & Connectors"]);
    assert_eq!(h.state().settings_ui().mcp.detail_id, None);
    focus_on(&h, view::MCP_HEADING_KEY);
}
