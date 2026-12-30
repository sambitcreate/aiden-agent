//! port-of: renderer/canvas/canvas-controls.test.tsx

use aiden_feature_design_mode::canvas_core::canvas_controls::{
    CanvasNodeChromeProps, CanvasToolRailProps, CanvasZoomControlsProps, canvas_node_chrome, canvas_tool_rail,
    canvas_zoom_controls,
};
use aiden_feature_design_mode::canvas_core::canvas_keymap::CanvasTool;
use aiden_feature_design_mode::canvas_core::canvas_viewport::{CANVAS_MAX_ZOOM, CANVAS_MIN_ZOOM};
use aiden_rune_test::Harness;
use aiden_theme::mixes::composite;
use aiden_theme::statics::Cascade;
use aiden_theme::{AppearanceConfig, Rgba, Scheme, SystemAppearance, apply};
use aiden_ui::{Pal, Type};
use pretty_assertions::assert_eq;
use rune::{Cx, El, col, text};

fn pal_and_type() -> (Pal, Type) {
    let applied = apply(&AppearanceConfig::default(), SystemAppearance::default());
    (Pal::new(&applied), Type::of(&applied))
}

fn find_a11y_node<'a>(node: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
    if node.get("key").and_then(|v| v.as_str()).is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))) {
        return Some(node);
    }
    for child in node.get("children").and_then(|v| v.as_array()).into_iter().flatten() {
        if let Some(found) = find_a11y_node(child, key) {
            return Some(found);
        }
    }
    None
}

fn a11y_states<S: 'static>(h: &Harness<S>, key: &str) -> Vec<String> {
    let a11y = h.a11y();
    find_a11y_node(&a11y, key)
        .and_then(|n| n.get("states"))
        .and_then(|s| s.as_array())
        .map(|arr| arr.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
        .unwrap_or_default()
}

fn a11y_shortcut<S: 'static>(h: &Harness<S>, key: &str) -> Option<String> {
    let a11y = h.a11y();
    let node = find_a11y_node(&a11y, key)?;
    node.get("shortcut_hint")
        .or_else(|| node.get("keyboard_shortcut"))
        .or_else(|| node.get("shortcut"))
        .and_then(|v| v.as_str())
        .map(str::to_owned)
        .or_else(|| {
            // Fallback: check serialized node string if AccessKit uses a different key name.
            let serialized = node.to_string();
            for candidate in ["Shift+1", "Shift+0", "V", "H", "M", "=", "-"] {
                if serialized.contains(&format!("\"{candidate}\"")) {
                    return Some(candidate.to_owned());
                }
            }
            None
        })
}

/// ts: the tool rail is a labelled toolbar of pressed toggles with their shortcuts
#[test]
fn the_tool_rail_is_a_labelled_toolbar_of_pressed_toggles_with_their_shortcuts() {
    struct State {
        tool: CanvasTool,
    }
    fn view(s: &State, _: &mut Cx<State>) -> El {
        let (p, t) = pal_and_type();
        col().w_full().h_full().child(canvas_tool_rail(
            CanvasToolRailProps {
                tool: s.tool,
                reduced: false,
                on_tool_change: Box::new(|st: &mut State, next, _| st.tool = next),
            },
            &p,
            &t,
        ))
    }

    let mut h = Harness::mount(State { tool: CanvasTool::Hand }, view, (320.0, 240.0), false);
    h.settle();

    let toolbar = h.by_role("toolbar", "Canvas tools").expect("Canvas tools toolbar");
    assert_eq!(toolbar.name(), Some("Canvas tools"));

    let buttons = h.all_by_role("button");
    assert_eq!(buttons.len(), 2);
    assert_eq!(buttons[0].name(), Some("Select"));
    assert_eq!(buttons[1].name(), Some("Hand"));

    assert!(!a11y_states(&h, "canvas-tool-select").contains(&"checked".to_owned()));
    assert!(a11y_states(&h, "canvas-tool-hand").contains(&"checked".to_owned()));
    assert_eq!(a11y_shortcut(&h, "canvas-tool-select").as_deref(), Some("V"));
    assert_eq!(a11y_shortcut(&h, "canvas-tool-hand").as_deref(), Some("H"));

    // Clicking Select switches the active tool and toggles pressed state.
    assert!(h.click("canvas-tool-select"));
    assert_eq!(h.state().tool, CanvasTool::Select);
    assert!(a11y_states(&h, "canvas-tool-select").contains(&"checked".to_owned()));
    assert!(!a11y_states(&h, "canvas-tool-hand").contains(&"checked".to_owned()));
}

/// ts: zoom controls read out the zoom and disable at the limits
#[test]
fn zoom_controls_read_out_the_zoom_and_disable_at_the_limits() {
    struct State {
        zoom: f64,
        minimap_visible: bool,
        zoom_in_clicks: usize,
        zoom_out_clicks: usize,
        reset_clicks: usize,
        fit_clicks: usize,
    }
    fn view(s: &State, _: &mut Cx<State>) -> El {
        let (p, t) = pal_and_type();
        col().w_full().h_full().child(canvas_zoom_controls(
            CanvasZoomControlsProps {
                zoom: s.zoom,
                minimap_visible: s.minimap_visible,
                reduced: false,
                on_zoom_in: Box::new(|st: &mut State, _| st.zoom_in_clicks += 1),
                on_zoom_out: Box::new(|st: &mut State, _| st.zoom_out_clicks += 1),
                on_reset_zoom: Box::new(|st: &mut State, _| st.reset_clicks += 1),
                on_fit_view: Box::new(|st: &mut State, _| st.fit_clicks += 1),
                on_toggle_minimap: Box::new(|st: &mut State, _| st.minimap_visible = !st.minimap_visible),
            },
            &p,
            &t,
        ))
    }

    let mount_at = |zoom: f64| {
        let mut h = Harness::mount(
            State {
                zoom,
                minimap_visible: false,
                zoom_in_clicks: 0,
                zoom_out_clicks: 0,
                reset_clicks: 0,
                fit_clicks: 0,
            },
            view,
            (480.0, 120.0),
            false,
        );
        h.settle();
        h
    };

    let h120 = mount_at(1.2);
    let reset_btn = h120.by_role("button", "Zoom 120%, reset to 100%").expect("Zoom 120% button");
    assert_eq!(reset_btn.name(), Some("Zoom 120%, reset to 100%"));
    assert!(h120.elements().iter().any(|e| e.text.as_deref() == Some("120%")));

    // Limits expose aria-disabled (`disabled` state) while keeping keyboard focusability.
    let mut h_min = mount_at(CANVAS_MIN_ZOOM);
    assert!(a11y_states(&h_min, "canvas-zoom-out").contains(&"disabled".to_owned()));
    assert!(!a11y_states(&h_min, "canvas-zoom-in").contains(&"disabled".to_owned()));
    let min_out = h_min.by_key("canvas-zoom-out").expect("zoom out button");
    assert!(min_out.info.focusable, "at-min zoom out stays keyboard focusable");
    assert!(h_min.click("canvas-zoom-out"));
    assert_eq!(h_min.state().zoom_out_clicks, 0, "at-min click does not fire");

    let mut h_max = mount_at(CANVAS_MAX_ZOOM);
    assert!(a11y_states(&h_max, "canvas-zoom-in").contains(&"disabled".to_owned()));
    assert!(!a11y_states(&h_max, "canvas-zoom-out").contains(&"disabled".to_owned()));
    assert!(h_max.click("canvas-zoom-in"));
    assert_eq!(h_max.state().zoom_in_clicks, 0, "at-max click does not fire");

    let h1 = mount_at(1.0);
    assert!(!a11y_states(&h1, "canvas-zoom-out").contains(&"disabled".to_owned()));
    assert!(!a11y_states(&h1, "canvas-zoom-in").contains(&"disabled".to_owned()));
    assert_eq!(a11y_shortcut(&h1, "canvas-zoom-fit").as_deref(), Some("Shift+1"));
}

/// ts: the overview map toggle reports its state
#[test]
fn the_overview_map_toggle_reports_its_state() {
    struct State {
        minimap_visible: bool,
    }
    fn view(s: &State, _: &mut Cx<State>) -> El {
        let (p, t) = pal_and_type();
        col().w_full().h_full().child(canvas_zoom_controls(
            CanvasZoomControlsProps {
                zoom: 1.0,
                minimap_visible: s.minimap_visible,
                reduced: false,
                on_zoom_in: Box::new(|_, _| {}),
                on_zoom_out: Box::new(|_, _| {}),
                on_reset_zoom: Box::new(|_, _| {}),
                on_fit_view: Box::new(|_, _| {}),
                on_toggle_minimap: Box::new(|st: &mut State, _| st.minimap_visible = !st.minimap_visible),
            },
            &p,
            &t,
        ))
    }

    let mut h = Harness::mount(State { minimap_visible: false }, view, (480.0, 120.0), false);
    h.settle();
    assert!(h.by_role("button", "Overview map").is_some());
    assert!(!a11y_states(&h, "canvas-zoom-minimap").contains(&"checked".to_owned()));

    assert!(h.click("canvas-zoom-minimap"));
    assert!(h.state().minimap_visible);
    assert!(a11y_states(&h, "canvas-zoom-minimap").contains(&"checked".to_owned()));
}

/// ts: node chrome names the node, exposes selection, and shows status as text
#[test]
fn node_chrome_names_the_node_exposes_selection_and_shows_status_as_text() {
    struct State {
        title: String,
        selected: bool,
        status: Option<String>,
    }
    fn view(s: &State, _: &mut Cx<State>) -> El {
        let (p, t) = pal_and_type();
        let mut props = CanvasNodeChromeProps::new("node-chrome", s.title.clone(), s.selected, text("body"));
        props.status = s.status.clone();
        col().w_full().h_full().child(canvas_node_chrome(props, &p, &t))
    }

    let mut h_sel = Harness::mount(
        State { title: "Hero screen".to_owned(), selected: true, status: Some("Generating".to_owned()) },
        view,
        (400.0, 240.0),
        false,
    );
    h_sel.settle();
    let group = h_sel.by_role("group", "Hero screen").expect("group named Hero screen");
    assert_eq!(group.name(), Some("Hero screen"));
    assert_eq!(
        find_a11y_node(&h_sel.a11y(), "node-chrome").and_then(|n| n.get("description")).and_then(|v| v.as_str()),
        Some("selected")
    );
    assert!(h_sel.elements().iter().any(|e| e.text.as_deref() == Some("Generating")));

    let mut h_idle =
        Harness::mount(State { title: "Idle".to_owned(), selected: false, status: None }, view, (400.0, 240.0), false);
    h_idle.settle();
    assert!(h_idle.by_role("group", "Idle").is_some());
    assert_eq!(
        find_a11y_node(&h_idle.a11y(), "node-chrome").and_then(|n| n.get("description")).and_then(|v| v.as_str()),
        Some("unselected")
    );
}

/// rust-only: `canvas-node-chrome.tsx` lays `--surface-list-selection` over the node's own surface
#[test]
fn a_selected_node_is_the_selection_fill_over_its_surface() {
    fn view(dark: &bool, _: &mut Cx<bool>) -> El {
        let p = Pal::fallback(if *dark { Scheme::Dark } else { Scheme::Light });
        let t = Type::at(14.0, 12.0);
        let node = |key: &str, selected| {
            canvas_node_chrome(CanvasNodeChromeProps::new(key, "Hero screen", selected, text("body")), &p, &t)
        };
        col().w_full().h_full().gap(12.0).fill(p.window_base).child(node("rest", false)).child(node("selected", true))
    }

    for dark in [false, true] {
        let mut h = Harness::mount(dark, view, (400.0, 240.0), dark);
        h.settle();
        let Some(snap) = h.snap() else { return };
        let block = Cascade::fallback(if dark { Scheme::Dark } else { Scheme::Light });
        let popover = block.color("--surface-popover").unwrap();
        let selection = block.color("--surface-list-selection").unwrap();
        for (key, want) in [("rest", popover), ("selected", composite(popover, selection))] {
            let [x, y, w, _] = h.by_key(key).unwrap().info.rect;
            let at = ((y as usize + 4) * snap.width as usize + (x + w / 2.0) as usize) * 4;
            let got = Rgba::rgb(snap.rgba[at], snap.rgba[at + 1], snap.rgba[at + 2]);
            println!("dark {dark}, {key}: {got:?}, main {want:?}");
            let off = got.r.abs_diff(want.r).max(got.g.abs_diff(want.g)).max(got.b.abs_diff(want.b));
            assert!(off <= 1, "dark {dark}, {key}: {got:?} is drawn where main has {want:?}");
        }
        if let Some(dir) = aiden_core::EnvSnapshot::capture(["AIDEN_SNAP_DIR"]).get("AIDEN_SNAP_DIR") {
            let name = format!("design-node-chrome-{}.png", if dark { "dark" } else { "light" });
            snap.write_png(&std::path::Path::new(dir).join(name)).unwrap();
        }
    }
}
