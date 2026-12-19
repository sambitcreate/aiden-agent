//! Parity integration test harness for Design Mode frame nodes (`app-node`, `component-node`,
//! `file-node`, `styles-node`).

#[path = "nodes/app_node.rs"]
mod app_node;
#[path = "nodes/component_node.rs"]
mod component_node;
#[path = "nodes/file_node.rs"]
mod file_node;
#[path = "nodes/node_fixes.rs"]
mod node_fixes;
#[path = "nodes/styles_node.rs"]
mod styles_node;

use aiden_feature_design_mode::nodes::app_node::{AppFrameState, app_frame_view_with};
use aiden_feature_design_mode::nodes::component_node::{ComponentNodeState, component_node_view_with};
use aiden_feature_design_mode::nodes::file_node::{FileFrameState, file_frame_view_with};
use aiden_feature_design_mode::nodes::styles_node::{StylesFrameState, styles_frame_view_with};
use aiden_rune_test::Harness;
use aiden_theme::{AppearanceConfig, SystemAppearance};
use aiden_ui::{Pal, Type};
use rune::{Cx, El};

/// Builds a real applied palette + typography kit for standalone node harness tests.
pub fn test_node_kit<S>(cx: &Cx<S>) -> (Pal, Type) {
    let sys = SystemAppearance { dark: cx.system_dark(), ..SystemAppearance::default() };
    let applied = aiden_theme::apply(&AppearanceConfig::default(), sys);
    (Pal::new(&applied), Type::of(&applied))
}

/// Test-only standalone wrapper mounting `app_frame_view_with` with applied theme tokens.
pub fn test_app_frame_view(state: &AppFrameState, cx: &mut Cx<AppFrameState>) -> El {
    let (p, t) = test_node_kit(cx);
    app_frame_view_with(state, &p, &t)
}

/// Test-only standalone wrapper mounting `styles_frame_view_with` with applied theme tokens.
pub fn test_styles_frame_view(state: &StylesFrameState, cx: &mut Cx<StylesFrameState>) -> El {
    let (p, t) = test_node_kit(cx);
    styles_frame_view_with(state, &p, &t)
}

/// Test-only standalone wrapper mounting `component_node_view_with` with applied theme tokens.
pub fn test_component_node_view(state: &ComponentNodeState, cx: &mut Cx<ComponentNodeState>) -> El {
    let (p, t) = test_node_kit(cx);
    component_node_view_with(state, &p, &t)
}

/// Test-only standalone wrapper mounting `file_frame_view_with` with applied theme tokens.
pub fn test_file_frame_view(state: &FileFrameState, cx: &mut Cx<FileFrameState>) -> El {
    let (p, t) = test_node_kit(cx);
    file_frame_view_with(state, &p, &t)
}

/// Collects all visible non-inert element text strings in tree order.
pub fn all_texts<S: 'static>(h: &Harness<S>) -> Vec<String> {
    h.elements().into_iter().filter(|e| !e.inert).filter_map(|e| e.text).collect()
}

/// Collects all visible non-inert element texts inside the subtree rooted at `key`.
pub fn subtree_texts<S: 'static>(h: &Harness<S>, key: &str) -> Vec<String> {
    let Some(root) = h.by_key(key) else {
        return Vec::new();
    };
    let prefix = format!("{}/", root.info.path);
    h.elements()
        .into_iter()
        .filter(|e| !e.inert && (e.path == root.info.path || e.path.starts_with(&prefix)))
        .filter_map(|e| e.text)
        .collect()
}

/// Shared `rawInspected()` fixture matching `renderer/design/inspect-test-fixtures.ts`.
pub fn raw_inspected() -> aiden_json::Value {
    let json = serde_json::json!({
        "selector": "#main > section:nth-of-type(2)",
        "tag": "section",
        "text": "Pro plan",
        "rect": { "x": 40, "y": 120, "w": 320, "h": 200 },
        "parentRect": { "x": 16, "y": 96, "w": 368, "h": 248 },
        "crumbs": ["body", "div#root", "main#main", "section.card"],
        "values": {
            "fontFamily": "\"Inter\", system-ui, sans-serif",
            "fontSize": "16px",
            "fontWeight": "600",
            "lineHeight": "24px",
            "letterSpacing": "normal",
            "paddingTop": "24px",
            "paddingRight": "16px",
            "paddingBottom": "24px",
            "paddingLeft": "16px",
            "display": "flex",
            "rowGap": "12px",
            "columnGap": "normal",
            "alignItems": "center",
            "justifyContent": "space-between",
            "radiusTopLeft": "12px",
            "radiusTopRight": "12px",
            "radiusBottomRight": "12px",
            "radiusBottomLeft": "12px",
            "color": "rgb(26, 28, 30)",
            "backgroundColor": "rgb(255, 255, 255)"
        },
        "steps": { "parent": true, "child": true, "previous": true, "next": false }
    });
    aiden_json::parse(&json.to_string()).unwrap_or_else(|err| panic!("valid raw_inspected json: {err}"))
}
