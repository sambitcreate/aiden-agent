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
