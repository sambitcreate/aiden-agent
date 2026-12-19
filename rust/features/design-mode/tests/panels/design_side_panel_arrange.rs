//! port-of: renderer/design/design-side-panel-arrange.test.tsx

use std::cell::RefCell;
use std::rc::Rc;

use aiden_design_core::app_frame::AppViewport;
use aiden_design_core::ready_for_dev::create_ready_for_dev;
use aiden_design_core::schema::{DesignAuthor, DesignCanvas, DesignFrame, DesignFrameKind, empty_design_canvas};
use aiden_feature_design_mode::panels::side_panel::{
    BoardSaveGenerationStore, DesignPanelTab, DesignSidePanelHooks, DesignSidePanelState, FrameSourceState,
    SIDE_PANEL_ARRANGE_KEY, SIDE_PANEL_CODE_KEY, SIDE_PANEL_HANDOFF_KEY, SIDE_PANEL_KEY, SidePanelCapabilities,
    design_side_panel_view,
};
use aiden_rune_test::Harness;
use pretty_assertions::assert_eq;
use rune::{Cx, El, col};

use super::{motion, pal, subtree_texts, typo};

fn note(id: &str) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::Note, id, "page-1");
    f.w = 200.0;
    f.h = 120.0;
    f.text = Some(id.to_owned());
    f
}

struct ArrangeHost {
    panel: DesignSidePanelState,
    pressed: Vec<String>,
    handoff_actions: Vec<String>,
}

impl ArrangeHost {
    fn new(doc: DesignCanvas, selection: &[&str], tab: DesignPanelTab, caps: SidePanelCapabilities) -> Self {
        let mut panel = DesignSidePanelState::new(doc, "page-1", tab);
        panel.capabilities = caps;
        panel.set_selection(selection.iter().map(|s| (*s).to_owned()));
        Self { panel, pressed: Vec::new(), handoff_actions: Vec::new() }
    }
}

fn view(host: &ArrangeHost, _cx: &mut Cx<ArrangeHost>) -> El {
    let p = pal();
    let t = typo();
    col().w_full().h_full().fill(p.background).child(design_side_panel_view(
        host,
        DesignSidePanelHooks {
            state: |h: &ArrangeHost| &h.panel,
            state_mut: |h: &mut ArrangeHost| &mut h.panel,
            on_tab: |h: &mut ArrangeHost, tab| h.panel.tab = tab,
            on_tidy: |h: &mut ArrangeHost| h.pressed.push("tidy".to_owned()),
            on_copy_image: |h: &mut ArrangeHost| h.pressed.push("copy".to_owned()),
            on_remove_measure: |_, _, _| {},
            on_toggle_ready: |h: &mut ArrangeHost, id| h.handoff_actions.push(format!("toggle:{id}")),
            on_reconfirm_ready: |h: &mut ArrangeHost, id| h.handoff_actions.push(format!("reconfirm:{id}")),
            on_handoff_pr: |h: &mut ArrangeHost, id| h.handoff_actions.push(format!("pr:{id}")),
            on_select: |_, _| {},
            on_item: |_, _, _| {},
            on_reorder: |_, _, _, _| {},
            on_step: |_, _, _| {},
            checks: None,
            tweaks: None,
        },
        &motion(),
        &p,
        &t,
    ))
}

/// ts: 4c: the Arrange section offers Tidy up and Copy as image with any selection count
#[test]
fn arrange_section_offers_tidy_up_and_copy_as_image_with_any_selection() {
    let selections: [&[&str]; 3] = [&[], &["One"], &["One", "Two"]];
    for selection in selections {
        let mut doc = empty_design_canvas();
        doc.frames = vec![note("One"), note("Two")];
        let caps = SidePanelCapabilities {
            design_live: true,
            arrange_enabled: true,
            copy_image_enabled: true,
            ..SidePanelCapabilities::default()
        };
        let mut h = Harness::mount(
            ArrangeHost::new(doc, selection, DesignPanelTab::Properties, caps),
            view,
            (400.0, 800.0),
            false,
        );
        assert!(h.by_role("region", "Arrange").is_some());
        assert!(h.by_key(SIDE_PANEL_ARRANGE_KEY).is_some());
        let tidy = h.by_role("button", "Tidy up").expect("Tidy up");
        h.click_node(&tidy);
        let copy = h.by_role("button", "Copy as image").expect("Copy as image");
        h.click_node(&copy);
        assert_eq!(h.state().pressed, vec!["tidy", "copy"], "selection={selection:?}");
    }
}

/// ts: 4c: flag off: no Arrange section
#[test]
fn flag_off_no_arrange_section() {
    let mut doc = empty_design_canvas();
    doc.frames = vec![note("One"), note("Two")];
    let caps = SidePanelCapabilities { design_live: false, arrange_enabled: false, ..SidePanelCapabilities::default() };
    let h = Harness::mount(ArrangeHost::new(doc, &[], DesignPanelTab::Properties, caps), view, (400.0, 800.0), false);
    assert!(h.by_role("region", "Arrange").is_none());
    assert!(h.by_role("button", "Tidy up").is_none());
}

/// ts: 6a (m11): selecting a component card shows its Properties and loads its *.canvas.tsx file in Code
#[test]
fn selecting_component_card_shows_properties_and_loads_canvas_tsx_in_code() {
    let mut card = DesignFrame::new("card-1", DesignFrameKind::Component, "Primary", "page-1");
    card.x = 40.0;
    card.y = 80.0;
    card.w = 200.0;
    card.h = 176.0;
    card.app_root = Some(".".to_owned());
    card.component_file = Some("src/components/Button.canvas.tsx".to_owned());
    card.export_name = Some("Primary".to_owned());
    card.viewport = Some(AppViewport { width: 400, height: 280 });
    card.scale = Some(0.5);

    let mut doc = empty_design_canvas();
    doc.frames = vec![card];
    let caps = SidePanelCapabilities { design_live: true, ..SidePanelCapabilities::default() };

    let h = Harness::mount(
        ArrangeHost::new(doc.clone(), &["card-1"], DesignPanelTab::Properties, caps),
        view,
        (400.0, 800.0),
        false,
    );
    let panel_texts = subtree_texts(&h, SIDE_PANEL_KEY);
    assert!(panel_texts.iter().any(|t| t == "Primary"));
    assert!(panel_texts.iter().any(|t| t == "Component"));
    assert_eq!(h.state().panel.w_draft.text, "200");

    let mut host_code = ArrangeHost::new(doc, &["card-1"], DesignPanelTab::Code, caps);
    host_code.panel.code_read_ids.push("card-1".to_owned());
    host_code.panel.code_source = FrameSourceState::Loaded {
        text: "export function Primary() { return <button>Go</button>; }".to_owned(),
        truncated: false,
    };
    let h_code = Harness::mount(host_code, view, (400.0, 800.0), false);
    assert_eq!(h_code.state().panel.code_read_ids, vec!["card-1"]);
    assert!(subtree_texts(&h_code, SIDE_PANEL_KEY).iter().any(|t| t.contains("src/components/Button.canvas.tsx")));
    assert!(h_code.by_role("region", "Code").is_some());
    assert!(subtree_texts(&h_code, SIDE_PANEL_CODE_KEY).join(" ").contains("export function Primary"));
}

/// ts: H7 + H8: Properties Handoff section toggles Ready for Dev, detects live-save/config/comment staleness, and fires Implement & open PR
#[test]
fn properties_handoff_section_toggles_ready_detects_staleness_and_fires_pr() {
    let mut base_app = DesignFrame::new("app-1", DesignFrameKind::App, "Pricing", "page-1");
    base_app.w = 640.0;
    base_app.h = 436.0;
    base_app.app_root = Some(".".to_owned());
    base_app.route = Some("/pricing".to_owned());
    base_app.viewport = Some(AppViewport { width: 1280, height: 800 });
    base_app.scale = Some(0.5);
    base_app.created_by = DesignAuthor::Aiden;

    let caps = SidePanelCapabilities { design_live: true, handoff_enabled: true, ..SidePanelCapabilities::default() };

    // Notes do not get a Handoff section.
    let mut note_doc = empty_design_canvas();
    note_doc.frames = vec![note("One")];
    let h_note = Harness::mount(
        ArrangeHost::new(note_doc, &["One"], DesignPanelTab::Properties, caps),
        view,
        (400.0, 800.0),
        false,
    );
    assert!(h_note.by_role("region", "Handoff").is_none());

    // Draft app frame shows Mark ready for dev + Implement & open PR.
    let mut draft_doc = empty_design_canvas();
    draft_doc.frames = vec![base_app.clone()];
    let mut h_draft = Harness::mount(
        ArrangeHost::new(draft_doc, &["app-1"], DesignPanelTab::Properties, caps),
        view,
        (400.0, 800.0),
        false,
    );
    assert!(h_draft.by_role("region", "Handoff").is_some());
    assert!(subtree_texts(&h_draft, SIDE_PANEL_HANDOFF_KEY).iter().any(|t| t == "Draft"));
    let mark = h_draft.by_role("button", "Mark ready for dev").expect("Mark ready");
    h_draft.click_node(&mark);
    let pr = h_draft.by_role("button", "Implement & open PR").expect("Implement & open PR");
    h_draft.click_node(&pr);
    assert_eq!(h_draft.state().handoff_actions, vec!["toggle:app-1", "pr:app-1"]);

    // Clean Ready app frame shows green badge + Clear ready.
    let mut ready_app = base_app;
    ready_app.ready_for_dev = Some(create_ready_for_dev(&ready_app, DesignAuthor::Person, "2026-12-04T12:00:00.000Z"));
    let mut ready_doc = empty_design_canvas();
    ready_doc.frames = vec![ready_app.clone()];
    let h_ready = Harness::mount(
        ArrangeHost::new(ready_doc.clone(), &["app-1"], DesignPanelTab::Properties, caps),
        view,
        (400.0, 800.0),
        false,
    );
    let ready_texts = subtree_texts(&h_ready, SIDE_PANEL_HANDOFF_KEY);
    assert!(ready_texts.iter().any(|t| t == "Ready for dev"));
    assert!(ready_texts.iter().any(|t| t == "Marked by you"));
    assert!(h_ready.by_role("button", "Clear ready").is_some());

    // Live save after approval flips status to Needs re-review with Re-confirm ready button.
    let stale_host = ArrangeHost::new(ready_doc, &["app-1"], DesignPanelTab::Properties, caps);
    // 2026-12-04T12:00:00Z is 1796385600000 ms; mark a save 60s later.
    stale_host.panel.feedback.borrow_mut().mark_frame_updated("app-1", 1_796_385_660_000);
    let mut h_stale = Harness::mount(stale_host, view, (400.0, 800.0), false);
    let stale_texts = subtree_texts(&h_stale, SIDE_PANEL_HANDOFF_KEY).join(" ");
    assert!(stale_texts.contains("Needs re-review"), "got {stale_texts}");
    assert!(stale_texts.contains("code updated since approval"), "got {stale_texts}");
    let reconfirm = h_stale.by_role("button", "Re-confirm ready").expect("Re-confirm ready");
    h_stale.click_node(&reconfirm);
    assert_eq!(h_stale.state().handoff_actions, vec!["reconfirm:app-1"]);
}

/// ts: H7: live app saves occurring while the canvas is unmounted mark a Ready frame stale on remount
#[test]
fn live_app_saves_while_unmounted_mark_ready_frame_stale_on_remount() {
    let approved_iso = "2026-12-04T12:00:00.000Z";
    let approved_ms = aiden_design_core::ready_for_dev::parse_iso_timestamp_ms(approved_iso).expect("iso ms");

    let mut base_app = DesignFrame::new("app-unmount", DesignFrameKind::App, "Pricing", "page-1");
    base_app.w = 640.0;
    base_app.h = 436.0;
    base_app.app_root = Some("web".to_owned());
    base_app.route = Some("/pricing".to_owned());
    base_app.viewport = Some(AppViewport { width: 1280, height: 800 });
    base_app.scale = Some(0.5);
    base_app.created_by = DesignAuthor::Aiden;
    base_app.ready_for_dev = Some(create_ready_for_dev(&base_app, DesignAuthor::Person, approved_iso));

    let mut doc = empty_design_canvas();
    doc.frames = vec![base_app];
    let caps = SidePanelCapabilities { design_live: true, handoff_enabled: true, ..SidePanelCapabilities::default() };

    let shared_saves = Rc::new(RefCell::new(BoardSaveGenerationStore::new()));

    // Initially cleanly Ready.
    let mut first = ArrangeHost::new(doc.clone(), &["app-unmount"], DesignPanelTab::Properties, caps);
    first.panel.workspace_id = "ws-unmount".to_owned();
    first.panel.board_saves = Rc::clone(&shared_saves);
    let h1 = Harness::mount(first, view, (400.0, 800.0), false);
    assert!(subtree_texts(&h1, SIDE_PANEL_HANDOFF_KEY).iter().any(|t| t == "Ready for dev"));
    drop(h1);

    // Unmounted: a save lands in appRoot "web" 60s after approval.
    shared_saves.borrow_mut().record_save("ws-unmount", "web", (approved_ms + 60_000.0) as u64);

    // Remount: frame must show Needs re-review with code-saved reason.
    let mut second = ArrangeHost::new(doc, &["app-unmount"], DesignPanelTab::Properties, caps);
    second.panel.workspace_id = "ws-unmount".to_owned();
    second.panel.board_saves = shared_saves;
    let h2 = Harness::mount(second, view, (400.0, 800.0), false);
    let after = subtree_texts(&h2, SIDE_PANEL_HANDOFF_KEY).join(" ");
    assert!(after.contains("Needs re-review"), "got {after}");
    assert!(after.contains("code updated since approval"), "got {after}");
}
