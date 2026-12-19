//! port-of: renderer/design/design-canvas-region.test.tsx

use aiden_design_core::schema::empty_design_canvas;
use aiden_feature_design_mode::panels::canvas_region::{
    CANVAS_LOADING_KEY, CanvasPlacement, CanvasSaveOutcome, DESIGN_CANVAS_EMPTY_COPY, DesignCanvasRegionHooks,
    DesignCanvasRegionState, design_canvas_region_view,
};
use aiden_rune_test::Harness;
use pretty_assertions::assert_eq;
use rune::{Cx, El, Tx, col};

use super::{pal, subtree_texts, typo};

struct RegionHost {
    region: DesignCanvasRegionState,
    get_calls: Vec<String>,
    saves: Vec<(String, String)>,
    revision: u64,
    move_chat_1_from_ws1: bool,
}

impl RegionHost {
    fn new(chat_id: &str, workspace_id: &str, chunk_loaded: bool) -> Self {
        let mut region =
            DesignCanvasRegionState::new(chat_id, workspace_id, 800.0, CanvasPlacement::Split, false, chunk_loaded);
        let mut get_calls = Vec::new();
        if chunk_loaded {
            get_calls.push(workspace_id.to_owned());
            region.doc = empty_design_canvas();
        }
        Self { region, get_calls, saves: Vec::new(), revision: 0, move_chat_1_from_ws1: true }
    }
}

fn view(host: &RegionHost, _cx: &mut Cx<RegionHost>) -> El {
    let p = pal();
    let t = typo();
    col().w_full().h_full().fill(p.background).child(design_canvas_region_view(
        host,
        DesignCanvasRegionHooks {
            state: |h: &RegionHost| &h.region,
            on_add_note: |h: &mut RegionHost, _tx: &mut Tx| {
                h.region.add_note();
                let chat_id = h.region.chat_id.clone();
                let ws = h.region.shown_workspace().to_owned();
                h.saves.push((chat_id.clone(), ws.clone()));
                let outcome = if h.move_chat_1_from_ws1 && chat_id == "chat-1" && ws == "workspace-1" {
                    CanvasSaveOutcome::Moved { workspace_id: "workspace-2".to_owned() }
                } else {
                    h.revision += 1;
                    CanvasSaveOutcome::Saved { revision: h.revision }
                };
                if let Some(moved_ws) = h.region.apply_save_outcome(outcome) {
                    h.get_calls.push(moved_ws);
                    let mut doc = empty_design_canvas();
                    doc.revision = h.revision;
                    h.region.doc = doc;
                }
            },
        },
        &p,
        &t,
    ))
}

/// ts: while the canvas chunk loads, the region shows a neutral loading state, not the empty canvas
#[test]
fn while_canvas_chunk_loads_shows_neutral_loading_state_not_empty_canvas() {
    let host = RegionHost::new("chat-1", "workspace-1", false);
    let mut h = Harness::mount(host, view, (800.0, 600.0), false);

    assert!(h.by_role("status", "Loading canvas").is_some());
    assert!(h.by_label(DESIGN_CANVAS_EMPTY_COPY).is_none(), "no empty-state copy while loading");
    assert!(subtree_texts(&h, CANVAS_LOADING_KEY).is_empty(), "the skeleton draws no words");

    h.update(|s, _| s.region.finish_chunk_load(empty_design_canvas()));
    assert!(h.by_label(DESIGN_CANVAS_EMPTY_COPY).is_some());
    assert!(h.by_role("status", "Loading canvas").is_none());
    assert!(h.by_role("region", "Design canvas").is_some());
}

/// ts: a save answered moved reopens the canvas on the chat's new workspace before its metadata says so, and the next edit saves there
#[test]
fn save_answered_moved_reopens_on_new_workspace_and_next_edit_saves_there() {
    let host = RegionHost::new("chat-1", "workspace-1", true);
    let mut h = Harness::mount(host, view, (800.0, 600.0), false);

    let note = h.by_role("button", "Note").expect("Note button");
    h.click_node(&note);
    assert_eq!(h.state().saves.iter().map(|(_, ws)| ws.as_str()).collect::<Vec<_>>(), vec!["workspace-1"]);
    assert_eq!(h.state().get_calls.len(), 2, "canvas of workspace-2 loads in its place");
    assert_eq!(h.state().region.shown_workspace(), "workspace-2");

    let note = h.by_role("button", "Note").expect("Note button");
    h.click_node(&note);
    assert_eq!(
        h.state().saves.iter().map(|(_, ws)| ws.as_str()).collect::<Vec<_>>(),
        vec!["workspace-1", "workspace-2"]
    );
    assert_eq!(h.state().revision, 1, "the edit on the new workspace's canvas is saved");
}

/// ts: a moved answer for one chat does not send another chat of the same workspace to the new workspace
#[test]
fn moved_answer_for_one_chat_does_not_affect_another_chat_of_same_workspace() {
    let host = RegionHost::new("chat-1", "workspace-1", true);
    let mut h = Harness::mount(host, view, (800.0, 600.0), false);

    let note = h.by_role("button", "Note").expect("Note button");
    h.click_node(&note);
    assert_eq!(h.state().saves.len(), 1);

    // Switch to chat-2, which still lives in workspace-1.
    h.update(|s, _| s.region.set_target("chat-2", "workspace-1"));
    assert_eq!(h.state().region.shown_workspace(), "workspace-1");

    let note = h.by_role("button", "Note").expect("Note button");
    h.click_node(&note);
    assert_eq!(h.state().saves.len(), 2);
    assert_eq!(h.state().saves[1], ("chat-2".to_owned(), "workspace-1".to_owned()));
}
