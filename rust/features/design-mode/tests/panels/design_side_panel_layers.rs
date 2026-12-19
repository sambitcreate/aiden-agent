//! port-of: renderer/design/design-side-panel-layers.test.tsx

use aiden_design_core::layers::{DesignLayerDirection, DesignLayerPlace};
use aiden_design_core::schema::{DesignCanvas, DesignFrame, DesignFrameKind, empty_design_canvas};
use aiden_feature_design_mode::panels::item_properties::DesignItemEdit;
use aiden_feature_design_mode::panels::side_panel::{
    DesignPanelTab, DesignSidePanelHooks, DesignSidePanelState, SIDE_PANEL_HEIGHT_KEY, SIDE_PANEL_KEY,
    SIDE_PANEL_LAYERS_LIST_KEY, SIDE_PANEL_LAYERS_STATUS_KEY, SIDE_PANEL_WIDTH_KEY, SidePanelCapabilities,
    design_side_panel_view, layer_drop_indicator_key, layer_grip_key, layer_name_key,
};
use aiden_rune_test::Harness;
use pretty_assertions::assert_eq;
use rune::{Cx, El, col};

use super::{motion, pal, subtree_by_role, subtree_texts, typo};

fn note(id: &str) -> DesignFrame {
    let page = empty_design_canvas().pages[0].id.clone();
    let mut f = DesignFrame::new(id, DesignFrameKind::Note, id, page);
    f.w = 200.0;
    f.h = 120.0;
    f.text = Some(id.to_owned());
    f
}

struct LayersHost {
    panel: DesignSidePanelState,
    changes: Vec<String>,
    sizes: Vec<(String, f64, f64)>,
}

impl LayersHost {
    fn new(doc: DesignCanvas, tab: DesignPanelTab, design_live: bool) -> Self {
        let mut panel = DesignSidePanelState::new(doc, "page-1", tab);
        panel.capabilities = SidePanelCapabilities { design_live, ..SidePanelCapabilities::default() };
        Self { panel, changes: Vec::new(), sizes: Vec::new() }
    }
}

fn view(host: &LayersHost, _cx: &mut Cx<LayersHost>) -> El {
    let p = pal();
    let t = typo();
    col().w_full().h_full().fill(p.background).child(design_side_panel_view(
        host,
        DesignSidePanelHooks {
            state: |h: &LayersHost| &h.panel,
            state_mut: |h: &mut LayersHost| &mut h.panel,
            on_tab: |h: &mut LayersHost, tab| h.panel.tab = tab,
            on_tidy: |_| {},
            on_copy_image: |_| {},
            on_remove_measure: |_, _, _| {},
            on_toggle_ready: |_, _| {},
            on_reconfirm_ready: |_, _| {},
            on_handoff_pr: |_, _| {},
            on_select: |h: &mut LayersHost, ids| h.changes.push(format!("select {}", ids.join(" "))),
            on_item: |h: &mut LayersHost, id, edit| {
                let DesignItemEdit::ResizeTo { w, h: hh } = edit else {
                    return;
                };
                h.sizes.push((id.clone(), w, hh));
                if let Some(frame) = h.panel.doc.frames.iter_mut().find(|f| f.id == id) {
                    frame.w = w;
                    frame.h = hh;
                }
            },
            on_reorder: |h: &mut LayersHost, id, target, place| {
                let place_str = if place == DesignLayerPlace::Above { "above" } else { "below" };
                h.changes.push(format!("{id} {place_str} {target}"));
                h.panel.apply_reorder(&id, &target, place);
            },
            on_step: |h: &mut LayersHost, id, direction| {
                let dir_str = if direction == DesignLayerDirection::Forward { "forward" } else { "backward" };
                h.changes.push(format!("{id} {dir_str}"));
                h.panel.apply_step(&id, direction);
            },
            checks: None,
            tweaks: None,
        },
        &motion(),
        &p,
        &t,
    ))
}

fn render_layers() -> Harness<LayersHost> {
    let mut doc = empty_design_canvas();
    doc.frames = vec![note("Back"), note("Middle"), note("Front")];
    Harness::mount(LayersHost::new(doc, DesignPanelTab::Layers, true), view, (400.0, 600.0), false)
}

fn row_names(h: &Harness<LayersHost>) -> Vec<String> {
    subtree_by_role(h, SIDE_PANEL_LAYERS_LIST_KEY, "button")
        .into_iter()
        .filter_map(|b| b.name().and_then(|n| n.strip_prefix("Move ")).map(str::to_owned))
        .collect()
}

fn status_text(h: &Harness<LayersHost>) -> String {
    h.by_key(SIDE_PANEL_LAYERS_STATUS_KEY).and_then(|n| n.info.text).unwrap_or_default()
}

/// ts: a layer's grip picks it up, moves it in a draft and drops it as one reorder
#[test]
fn grip_picks_up_moves_in_draft_and_drops_as_one_reorder() {
    let mut h = render_layers();
    assert_eq!(row_names(&h), vec!["Front", "Middle", "Back"]);

    h.focus(&layer_grip_key("Front"));
    h.type_text(" ");
    assert_eq!(status_text(&h), "Picked up Front, position 1 of 3.");

    h.press("ArrowDown");
    h.press("ArrowDown");
    assert_eq!(row_names(&h), vec!["Middle", "Back", "Front"]);
    assert_eq!(h.focused().as_deref(), Some(layer_grip_key("Front").as_str()));
    assert!(h.state().changes.is_empty(), "canvas untouched until drop");

    h.press("Enter");
    assert_eq!(h.state().changes, vec!["Front below Back"]);
    assert_eq!(row_names(&h), vec!["Middle", "Back", "Front"]);
    assert_eq!(h.focused().as_deref(), Some(layer_grip_key("Front").as_str()));
    assert_eq!(status_text(&h), "Dropped Front at position 3 of 3.");
}

/// ts: Escape puts a held layer back and keeps focus on its grip
#[test]
fn escape_puts_held_layer_back_and_keeps_focus_on_grip() {
    let mut h = render_layers();
    h.focus(&layer_grip_key("Back"));
    h.press("Enter");
    h.press("Home");
    assert_eq!(row_names(&h), vec!["Back", "Front", "Middle"]);

    h.press("Escape");
    assert_eq!(row_names(&h), vec!["Front", "Middle", "Back"]);
    assert!(h.state().changes.is_empty());
    assert_eq!(h.focused().as_deref(), Some(layer_grip_key("Back").as_str()));
    assert_eq!(status_text(&h), "Moved Back back to position 3 of 3.");
}

/// ts: Option-arrow on a layer's name still steps it at once
#[test]
fn option_arrow_on_layer_name_steps_it_at_once() {
    let mut h = render_layers();
    h.focus(&layer_name_key("Middle"));
    h.press("alt+ArrowUp");
    assert_eq!(h.state().changes, vec!["Middle forward"]);
    assert_eq!(row_names(&h), vec!["Middle", "Front", "Back"]);
}

/// ts: a pointer drag starts past 3px, shows where it lands, and commits once on release
#[test]
fn pointer_drag_starts_past_3px_shows_landing_and_commits_on_release() {
    let mut h = render_layers();
    h.update(|s, _| {
        s.panel.pointer_down_layer("Front", 10.0);
        s.panel.pointer_move_layer(12.0, 32.0);
    });
    assert!(h.state().panel.pointer_drag.active_drag().is_none(), "under threshold is still a click");

    h.update(|s, _| s.panel.pointer_move_layer(90.0, 32.0));
    assert_eq!(h.state().panel.pointer_drag.active_drag().map(|(id, _)| id), Some("Front"));
    assert!(
        h.elements()
            .iter()
            .any(|e| { e.key.as_deref().is_some_and(|k| k.ends_with(&layer_drop_indicator_key("Back"))) })
    );

    h.update(|s, _| {
        if let Some((id, target, place)) = s.panel.pointer_up_layer(90.0, 32.0) {
            let place_str = if place == DesignLayerPlace::Above { "above" } else { "below" };
            s.changes.push(format!("{id} {place_str} {target}"));
            s.panel.apply_reorder(&id, &target, place);
        }
    });
    assert_eq!(h.state().changes, vec!["Front below Back"]);
    assert_eq!(row_names(&h), vec!["Middle", "Back", "Front"]);
    assert!(h.state().panel.pointer_drag.active_drag().is_none());
}

/// ts: Escape cancels a pointer drag without reordering
#[test]
fn escape_cancels_pointer_drag_without_reordering() {
    let mut h = render_layers();
    h.update(|s, _| {
        s.panel.pointer_down_layer("Back", 80.0);
        s.panel.pointer_move_layer(4.0, 32.0);
    });
    assert_eq!(h.state().panel.pointer_drag.active_drag().map(|(id, _)| id), Some("Back"));

    h.update(|s, _| {
        assert!(s.panel.cancel_pointer_drag());
        let _ = s.panel.pointer_up_layer(4.0, 32.0);
    });
    assert!(h.state().changes.is_empty());
    assert_eq!(row_names(&h), vec!["Front", "Middle", "Back"]);
    assert!(h.state().panel.pointer_drag.active_drag().is_none());
}

/// ts: the click that follows an Escape-cancelled drag does not select the row
#[test]
fn click_following_escape_cancelled_drag_does_not_select_row() {
    let mut h = render_layers();
    h.update(|s, _| {
        s.panel.pointer_down_layer("Back", 80.0);
        s.panel.pointer_move_layer(4.0, 32.0);
        s.panel.cancel_pointer_drag();
    });
    // First click after Escape cancel is swallowed.
    let name_btn = h.by_role("button", "Back").expect("Back button");
    h.click_node(&name_btn);
    assert!(h.state().changes.is_empty());

    // A later click selects as usual.
    let name_btn = h.by_role("button", "Back").expect("Back button");
    h.click_node(&name_btn);
    assert_eq!(h.state().changes, vec!["select Back"]);
}

/// ts: hovering the dragged row itself shows no landing spot and drops nowhere
#[test]
fn hovering_dragged_row_shows_no_landing_spot_and_drops_nowhere() {
    let mut h = render_layers();
    h.update(|s, _| {
        s.panel.pointer_down_layer("Middle", 40.0);
        s.panel.pointer_move_layer(50.0, 32.0);
    });
    assert_eq!(h.state().panel.pointer_drag.active_drag().map(|(id, _)| id), Some("Middle"));
    assert!(h.state().panel.pointer_drag.active_drag().and_then(|(_, over)| over).is_none());
    assert!(
        !h.elements().iter().any(|e| e.key.as_deref().is_some_and(|k| k.contains("design-layer-drop-"))),
        "no drop indicator when hovering self"
    );

    h.update(|s, _| {
        if let Some((id, target, place)) = s.panel.pointer_up_layer(50.0, 32.0) {
            s.changes.push(format!("{id} {target} {place:?}"));
        }
    });
    assert!(h.state().changes.is_empty());
}

fn styles_doc() -> DesignCanvas {
    let mut doc = empty_design_canvas();
    let page = doc.pages[0].id.clone();
    let mut styles = DesignFrame::new("s", DesignFrameKind::Styles, "Web app", page);
    styles.app_root = Some("apps/web".to_owned());
    styles.w = 960.0;
    styles.h = 720.0;
    doc.frames = vec![note("Back"), styles];
    doc
}

/// ts: 5b: a styles frame is listed as Styles with its title; flag off it isn't listed
#[test]
fn styles_frame_listed_as_styles_when_flag_on_and_hidden_when_off() {
    let h_on = Harness::mount(LayersHost::new(styles_doc(), DesignPanelTab::Layers, true), view, (400.0, 600.0), false);
    assert_eq!(row_names(&h_on), vec!["Web app", "Back"]);

    let mut host_props = LayersHost::new(styles_doc(), DesignPanelTab::Properties, true);
    host_props.panel.set_selection(["s".to_owned()]);
    let h_props = Harness::mount(host_props, view, (400.0, 600.0), false);
    assert!(subtree_texts(&h_props, SIDE_PANEL_KEY).iter().any(|t| t == "Styles"));

    let h_off =
        Harness::mount(LayersHost::new(styles_doc(), DesignPanelTab::Layers, false), view, (400.0, 600.0), false);
    assert_eq!(row_names(&h_off), vec!["Back"]);
}

/// ts: 5b: a Styles frame's W and H stop at its 480 × 360 floor, and the fields show the size the frame keeps
#[test]
fn styles_frame_w_and_h_stop_at_480_by_360_floor() {
    let mut host = LayersHost::new(styles_doc(), DesignPanelTab::Properties, true);
    host.panel.set_selection(["s".to_owned()]);
    let mut h = Harness::mount(host, view, (400.0, 600.0), false);

    h.update(|s, _| s.panel.w_draft.text = "100".to_owned());
    h.focus(SIDE_PANEL_WIDTH_KEY);
    h.press("Enter");

    h.update(|s, _| s.panel.h_draft.text = "50".to_owned());
    h.focus(SIDE_PANEL_HEIGHT_KEY);
    h.press("Enter");

    assert_eq!(h.state().sizes, vec![("s".to_owned(), 480.0, 720.0), ("s".to_owned(), 480.0, 360.0)]);
    assert_eq!(h.state().panel.w_draft.text, "480");
    assert_eq!(h.state().panel.h_draft.text, "360");
}
