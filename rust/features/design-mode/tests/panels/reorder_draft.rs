//! port-of: renderer/lib/reorder-draft.test.tsx
//!
//! The list is the Design panel's layers list, the app's own user of this module. Rune never
//! delivers a key press that an input method is composing, so the `isComposing` line has no
//! Rust input to make.

use aiden_design_core::layers::DesignLayerPlace;
use aiden_design_core::schema::{DesignFrame, DesignFrameKind, empty_design_canvas};
use aiden_feature_design_mode::panels::reorder::{
    PointerDropPlace, PointerDropTarget, ReorderAxis, ReorderDraft, ReorderKeyAction, ReorderStep, RowBounds,
    arrange_by_draft, draft_changed, edge_scroll_velocity, pick_up, pointer_drop_target, reorder_key_action,
    reorder_key_action_along, step_draft,
};
use aiden_feature_design_mode::panels::side_panel::{
    DesignPanelTab, DesignSidePanelHooks, DesignSidePanelState, SIDE_PANEL_LAYERS_LIST_KEY,
    SIDE_PANEL_LAYERS_STATUS_KEY, SidePanelCapabilities, design_side_panel_view, layer_grip_key,
};
use aiden_rune_test::Harness;
use pretty_assertions::assert_eq;
use rune::{Cx, El, Key, Mods, col, el};

use super::{motion, pal, subtree_by_role, typo};

fn ids(entries: &[&str]) -> Vec<String> {
    entries.iter().map(|entry| (*entry).to_owned()).collect()
}

fn picked(order: &[&str], id: &str) -> ReorderDraft {
    pick_up(&ids(order), id).unwrap_or_else(|| panic!("{id} is picked up"))
}

/// ts: a picked-up item moves in its draft, stops at the ends and jumps with Home and End
#[test]
fn a_picked_up_item_moves_in_its_draft_stops_at_the_ends_and_jumps_with_home_and_end() {
    let draft = picked(&["a", "b", "c", "d"], "b");
    assert_eq!(pick_up(&ids(&["a"]), "z"), None);
    assert_eq!(step_draft(&draft, ReorderStep::Previous).order, ids(&["b", "a", "c", "d"]));
    let top = step_draft(&draft, ReorderStep::First);
    assert_eq!(top.order, ids(&["b", "a", "c", "d"]));
    assert_eq!(step_draft(&top, ReorderStep::Previous), top, "past the first slot nothing changes");
    let bottom = step_draft(&draft, ReorderStep::Last);
    assert_eq!(bottom.order, ids(&["a", "c", "d", "b"]));
    assert_eq!(step_draft(&bottom, ReorderStep::Next), bottom);
    assert_eq!(bottom.original, ids(&["a", "b", "c", "d"]), "the original order is kept for cancel");
    assert!(draft_changed(&bottom));
    assert!(!draft_changed(&step_draft(&step_draft(&draft, ReorderStep::Next), ReorderStep::Previous)));
}

/// ts: keys: Space and Enter pick up and drop, arrows follow the orientation and reading direction
#[test]
fn keys_space_and_enter_pick_up_and_drop_arrows_follow_the_orientation_and_reading_direction() {
    let none = Mods::default();
    let space = Key::Text(" ".into());
    assert_eq!(reorder_key_action(&space, none, false), Some(ReorderKeyAction::Pick));
    assert_eq!(reorder_key_action(&Key::Down, none, false), None, "arrows wait for a pick-up");
    assert_eq!(reorder_key_action(&Key::Enter, none, true), Some(ReorderKeyAction::Drop));
    assert_eq!(reorder_key_action(&Key::Escape, none, true), Some(ReorderKeyAction::Cancel));
    assert_eq!(reorder_key_action(&Key::Up, Mods { alt: true, ..none }, true), None);
    assert_eq!(reorder_key_action(&Key::Left, none, true), None);
    let across = |rtl| reorder_key_action_along(&Key::Left, none, true, ReorderAxis::Horizontal { rtl });
    assert_eq!(across(false), Some(ReorderKeyAction::Step(ReorderStep::Previous)));
    assert_eq!(across(true), Some(ReorderKeyAction::Step(ReorderStep::Next)));
    assert_eq!(reorder_key_action(&Key::End, none, true), Some(ReorderKeyAction::Step(ReorderStep::Last)));
}

/// ts: arrangeByDraft reorders only the draft's members and leaves the rest in place
#[test]
fn arrange_by_draft_reorders_only_the_drafts_members_and_leaves_the_rest_in_place() {
    let draft = step_draft(&picked(&["a", "c"], "c"), ReorderStep::First);
    let arrange = |list: &[&str]| arrange_by_draft(&ids(list), |id| id.as_str(), Some(&draft));
    assert_eq!(arrange(&["a", "b", "c"]), ids(&["c", "b", "a"]));
    assert_eq!(arrange(&["x", "y"]), ids(&["x", "y"]));
}

/// ts: pointer targets and edge scrolling
#[test]
fn pointer_targets_and_edge_scrolling() {
    let row = |id: &str, top, bottom| RowBounds { id: id.to_owned(), top, bottom };
    let rows = [row("a", 0.0, 32.0), row("b", 32.0, 64.0)];
    let at = |id: &str, place| Some(PointerDropTarget { id: id.to_owned(), place });
    assert_eq!(pointer_drop_target(10.0, &rows, None), at("a", PointerDropPlace::Before));
    assert_eq!(pointer_drop_target(50.0, &rows, None), at("b", PointerDropPlace::After));
    assert_eq!(pointer_drop_target(500.0, &rows, None), at("b", PointerDropPlace::After), "past the end");
    assert_eq!(pointer_drop_target(10.0, &[], None), None);
    assert_eq!(pointer_drop_target(10.0, &rows, Some("a")), None, "over the dragged row itself it lands nowhere");
    assert_eq!(pointer_drop_target(40.0, &rows, Some("a")), at("b", PointerDropPlace::Before));
    assert_eq!(edge_scroll_velocity(200.0, 0.0, 400.0), 0.0);
    assert_eq!(edge_scroll_velocity(0.0, 0.0, 400.0), -18.0);
    assert_eq!(edge_scroll_velocity(400.0, 0.0, 400.0), 18.0);
    let near = edge_scroll_velocity(376.0, 0.0, 400.0);
    assert!(near > 0.0 && near < 18.0);
}

struct Host {
    panel: DesignSidePanelState,
    commits: Vec<(String, String, DesignLayerPlace)>,
}

fn view(host: &Host, _: &mut Cx<Host>) -> El {
    let (p, t) = (pal(), typo());
    col()
        .w_full()
        .h_full()
        .child(design_side_panel_view(
            host,
            DesignSidePanelHooks {
                state: |h: &Host| &h.panel,
                state_mut: |h: &mut Host| &mut h.panel,
                on_tab: |_, _| {},
                on_tidy: |_| {},
                on_copy_image: |_| {},
                on_remove_measure: |_, _, _| {},
                on_toggle_ready: |_, _| {},
                on_reconfirm_ready: |_, _| {},
                on_handoff_pr: |_, _| {},
                on_select: |_, _| {},
                on_item: |_, _, _| {},
                on_reorder: |h: &mut Host, id, target, place| {
                    h.panel.apply_reorder(&id, &target, place);
                    h.commits.push((id, target, place));
                },
                on_step: |_, _, _| {},
                checks: None,
                tweaks: None,
            },
            &motion(),
            &p,
            &t,
        ))
        .child(el().key("elsewhere").role("button").label("Elsewhere").focusable(true).w(20.0).h(20.0))
}

/// The list reads Alpha, Beta, Gamma; layers are listed front to back, so the document is reversed.
fn list() -> Harness<Host> {
    let mut doc = empty_design_canvas();
    let page = doc.pages[0].id.clone();
    doc.frames = ["Gamma", "Beta", "Alpha"]
        .map(|id| {
            let mut frame = DesignFrame::new(id, DesignFrameKind::Note, id, page.clone());
            frame.w = 200.0;
            frame.h = 120.0;
            frame.text = Some(id.to_owned());
            frame
        })
        .to_vec();
    let mut panel = DesignSidePanelState::new(doc, "page-1", DesignPanelTab::Layers);
    panel.capabilities = SidePanelCapabilities { design_live: true, ..SidePanelCapabilities::default() };
    Harness::mount(Host { panel, commits: Vec::new() }, view, (400.0, 600.0), false)
}

fn order(h: &Harness<Host>) -> Vec<String> {
    subtree_by_role(h, SIDE_PANEL_LAYERS_LIST_KEY, "button")
        .into_iter()
        .filter_map(|button| button.name().and_then(|name| name.strip_prefix("Move ")).map(str::to_owned))
        .collect()
}

fn status(h: &Harness<Host>) -> String {
    h.by_key(SIDE_PANEL_LAYERS_STATUS_KEY).and_then(|node| node.info.text).unwrap_or_default()
}

/// ts: a drop commits once, and only when the order changed
#[test]
fn a_drop_commits_once_and_only_when_the_order_changed() {
    let mut h = list();
    let alpha = layer_grip_key("Alpha");
    h.focus(&alpha);
    h.type_text(" ");
    h.press("Enter");
    assert!(h.state().commits.is_empty(), "dropping where it was picked up commits nothing");
    assert_eq!(status(&h), "Dropped Alpha at position 1 of 3.");

    h.type_text(" ");
    h.press("ArrowDown");
    h.press("ArrowDown");
    assert!(h.state().commits.is_empty(), "moves stay in the draft");
    h.type_text(" ");
    assert_eq!(h.state().commits, [("Alpha".to_owned(), "Gamma".to_owned(), DesignLayerPlace::Below)]);
    assert_eq!(order(&h), ["Beta", "Gamma", "Alpha"]);
    assert_eq!(h.focused().as_deref(), Some(alpha.as_str()));
}

/// ts: leaving the handle cancels the draft and restores the order
#[test]
fn leaving_the_handle_cancels_the_draft_and_restores_the_order() {
    let mut h = list();
    h.focus(&layer_grip_key("Gamma"));
    h.type_text(" ");
    h.press("ArrowUp");
    assert_eq!(order(&h), ["Alpha", "Gamma", "Beta"]);
    h.focus("elsewhere");
    h.settle();
    assert_eq!(order(&h), ["Alpha", "Beta", "Gamma"]);
    assert!(h.state().commits.is_empty());
    assert_eq!(status(&h), "Moved Gamma back to position 3 of 3.");
    assert_eq!(h.focused().as_deref(), Some("elsewhere"), "focus stays where the person took it");
}
