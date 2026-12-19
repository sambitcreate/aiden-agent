//! port-of: renderer/design/layers-core.test.ts

use std::collections::HashSet;

use aiden_design_core::schema::{DesignCanvas, DesignFrame, DesignFrameKind, empty_design_canvas};
use aiden_feature_design_mode::canvas_core::canvas_adapter::nodes_from_canvas;
use aiden_feature_design_mode::canvas_core::layers::{
    DesignLayer, DesignLayerDirection, DesignLayerPlace, bring_layer_to_front, design_layers, reorder_layer,
    send_layer_to_back, step_layer,
};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

fn frame(id: &str) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::Note, id, "page-1");
    f.w = 200.0;
    f.h = 120.0;
    f.text = Some(String::new());
    f
}

fn canvas(frames: Vec<DesignFrame>) -> DesignCanvas {
    let mut doc = empty_design_canvas();
    doc.frames = frames;
    doc
}

fn outline(layers: &[DesignLayer]) -> Value {
    Value::Array(
        layers
            .iter()
            .map(|layer| {
                if layer.children.is_empty() {
                    json!(layer.frame.id)
                } else {
                    json!([layer.frame.id, outline(&layer.children)])
                }
            })
            .collect(),
    )
}

fn on_screen(doc: &DesignCanvas) -> Vec<String> {
    let mut ids: Vec<String> = nodes_from_canvas(doc, "page-1", &HashSet::new()).into_iter().map(|n| n.id).collect();
    ids.reverse();
    ids
}

fn page_doc() -> DesignCanvas {
    let mut a = frame("a");
    a.group_id = Some("board".into());
    let mut board = frame("board");
    board.kind = DesignFrameKind::Frame;
    let loose = frame("loose");
    let mut b = frame("b");
    b.group_id = Some("board".into());
    let mut group = frame("group");
    group.kind = DesignFrameKind::Group;
    let mut elsewhere = frame("elsewhere");
    elsewhere.page_id = "page-2".into();
    canvas(vec![a, board, loose, b, group, elsewhere])
}

/// ts: the list is the page's frames front-most first, with an artboard's items under it
#[test]
fn the_list_is_the_pages_frames_front_most_first_with_an_artboards_items_under_it() {
    let page = page_doc();
    let layers = design_layers(&page, "page-1");
    assert_eq!(outline(&layers), json!(["loose", "group", ["board", ["b", "a"]]]));

    let drawn = on_screen(&page);
    fn check(layers: &[DesignLayer], drawn: &[String]) {
        for pair in layers.windows(2) {
            let pos_prev = drawn.iter().position(|id| id == &pair[0].frame.id).unwrap();
            let pos_curr = drawn.iter().position(|id| id == &pair[1].frame.id).unwrap();
            assert!(pos_prev < pos_curr);
        }
        for layer in layers {
            check(&layer.children, drawn);
        }
    }
    check(&layers, &drawn);
}

/// ts: dragging a layer above another brings it in front, and below sends it behind
#[test]
fn dragging_a_layer_above_another_brings_it_in_front_and_below_sends_it_behind() {
    let page = page_doc();
    let front = reorder_layer(&page, "a", "b", DesignLayerPlace::Above);
    let front_outline = outline(&design_layers(&front, "page-1"));
    assert_eq!(front_outline.as_array().unwrap().last().unwrap(), &json!(["board", ["a", "b"]]));
    let screen = on_screen(&front);
    assert!(screen.iter().position(|id| id == "a") < screen.iter().position(|id| id == "b"));

    let back = reorder_layer(&front, "a", "b", DesignLayerPlace::Below);
    let back_outline = outline(&design_layers(&back, "page-1"));
    assert_eq!(back_outline.as_array().unwrap().last().unwrap(), &json!(["board", ["b", "a"]]));
}

/// ts: only siblings trade places: an item never moves into another artboard or behind a container
#[test]
fn only_siblings_trade_places_an_item_never_moves_into_another_artboard_or_behind_a_container() {
    let page = page_doc();
    assert_eq!(reorder_layer(&page, "loose", "a", DesignLayerPlace::Above), page);
    assert_eq!(reorder_layer(&page, "loose", "group", DesignLayerPlace::Below), page);
    assert_eq!(reorder_layer(&page, "a", "a", DesignLayerPlace::Above), page);
    assert_eq!(reorder_layer(&page, "missing", "a", DesignLayerPlace::Above), page);
}

/// ts: one step forward or back trades with the next sibling, and stops at the ends
#[test]
fn one_step_forward_or_back_trades_with_the_next_sibling_and_stops_at_the_ends() {
    let page = page_doc();
    let forward = step_layer(&page, "a", DesignLayerDirection::Forward);
    let forward_outline = outline(&design_layers(&forward, "page-1"));
    assert_eq!(forward_outline.as_array().unwrap().last().unwrap(), &json!(["board", ["a", "b"]]));
    assert_eq!(step_layer(&forward, "a", DesignLayerDirection::Forward), forward);
    assert_eq!(step_layer(&page, "loose", DesignLayerDirection::Forward), page);

    let board_forward = step_layer(&page, "board", DesignLayerDirection::Forward);
    let board_outline = outline(&design_layers(&board_forward, "page-1"));
    assert_eq!(&board_outline.as_array().unwrap()[1..], &[json!(["board", ["b", "a"]]), json!("group")]);
}

/// ts: bringing a layer to the front or back moves it past all its siblings, and only them
#[test]
fn bringing_a_layer_to_the_front_or_back_moves_it_past_all_its_siblings_and_only_them() {
    let page = page_doc();
    let front = bring_layer_to_front(&page, "loose");
    assert_eq!(front, page);

    let back = send_layer_to_back(&page, "b");
    let back_outline = outline(&design_layers(&back, "page-1"));
    assert_eq!(back_outline.as_array().unwrap().last().unwrap(), &json!(["board", ["a", "b"]]));

    let to_front = bring_layer_to_front(&back, "b");
    let to_front_outline = outline(&design_layers(&to_front, "page-1"));
    assert_eq!(to_front_outline.as_array().unwrap().last().unwrap(), &json!(["board", ["b", "a"]]));

    let mut x = frame("x");
    x.page_id = "page-2".into();
    let mut y = frame("y");
    y.page_id = "page-2".into();
    let other = canvas(vec![x, y]);
    let ids: Vec<String> = bring_layer_to_front(&other, "x").frames.into_iter().map(|e| e.id).collect();
    assert_eq!(ids, vec!["y", "x"]);
    assert_eq!(send_layer_to_back(&page, "missing"), page);
}
