//! Rust harness tests for `DesignSidePanel` Tweaks tab and Checks slot (Review-I3-Batch-3 P-1).

use aiden_design_core::schema::{DesignCanvas, DesignFrame, DesignFrameKind, empty_design_canvas};
use aiden_feature_design_mode::panels::consistency_panel::{
    CONSISTENCY_PANEL_KEY, DesignConsistencyPanelHooks, DesignConsistencyPanelState, design_consistency_panel_view,
};
use aiden_feature_design_mode::panels::side_panel::{
    DesignPanelTab, DesignSidePanelHooks, DesignSidePanelState, DesignSidePanelTweaksHooks, FrameSourceState,
    SIDE_PANEL_CHECKS_SLOT_KEY, SIDE_PANEL_KEY, SIDE_PANEL_TWEAKS_APPEARANCE_KEY, SIDE_PANEL_TWEAKS_CONTROLS_KEY,
    SidePanelCapabilities, design_side_panel_view,
};
use aiden_feature_design_mode::panels::tweaks_panel::{TWEAKS_DARK_SWITCH_KEY, TWEAKS_SEND_KEY};
use aiden_rune_test::Harness;
use aiden_ui::{Pal, Type};
use rune::{Cx, El, col};

use super::{motion, pal, subtree_texts, typo};

struct SidePanelTabsHost {
    panel: DesignSidePanelState,
    consistency: DesignConsistencyPanelState,
    sent: Vec<(String, String)>,
}

impl SidePanelTabsHost {
    fn new(doc: DesignCanvas, selection: &[&str], tab: DesignPanelTab, checks_enabled: bool) -> Self {
        let mut panel = DesignSidePanelState::new(doc, "page-1", tab);
        panel.capabilities =
            SidePanelCapabilities { design_live: true, checks_enabled, ..SidePanelCapabilities::default() };
        panel.set_selection(selection.iter().map(|s| (*s).to_owned()));
        Self { panel, consistency: DesignConsistencyPanelState::default(), sent: Vec::new() }
    }
}

fn render_checks(host: &SidePanelTabsHost, p: &Pal, t: &Type) -> El {
    design_consistency_panel_view(
        host,
        DesignConsistencyPanelHooks {
            state: |h: &SidePanelTabsHost| &h.consistency,
            title_of: |_, id| id.to_owned(),
            on_check: |_, _| {},
            on_show: |_, _, _, _| {},
            on_drift: |_, _, _, _| {},
            on_fix_all: |_, _| {},
            on_add_group: |_, _, _| {},
        },
        p,
        t,
    )
}

fn view(host: &SidePanelTabsHost, _cx: &mut Cx<SidePanelTabsHost>) -> El {
    let p = pal();
    let t = typo();
    col().w_full().h_full().fill(p.background).child(design_side_panel_view(
        host,
        DesignSidePanelHooks {
            state: |h: &SidePanelTabsHost| &h.panel,
            state_mut: |h: &mut SidePanelTabsHost| &mut h.panel,
            on_tab: |h: &mut SidePanelTabsHost, tab| h.panel.tab = tab,
            on_tidy: |_| {},
            on_copy_image: |_| {},
            on_remove_measure: |_, _, _| {},
            on_toggle_ready: |_, _| {},
            on_reconfirm_ready: |_, _| {},
            on_handoff_pr: |_, _| {},
            on_select: |_, _| {},
            on_item: |_, _, _| {},
            on_reorder: |_, _, _, _| {},
            on_step: |_, _, _| {},
            checks: host
                .panel
                .capabilities
                .checks_enabled
                .then_some(render_checks as fn(&SidePanelTabsHost, &Pal, &Type) -> El),
            tweaks: Some(DesignSidePanelTweaksHooks {
                on_action: |_, _, _| true,
                on_send: |h: &mut SidePanelTabsHost, fid, note| {
                    h.sent.push((fid, note));
                    true
                },
                on_make_default: |_, _| {},
                on_show_all: |_, _| {},
                on_change: |_| {},
            }),
        },
        &motion(),
        &p,
        &t,
    ))
}

#[test]
fn tweaks_tab_with_no_selection_shows_empty_note() {
    let doc = empty_design_canvas();
    let h =
        Harness::mount(SidePanelTabsHost::new(doc, &[], DesignPanelTab::Tweaks, false), view, (400.0, 800.0), false);
    let texts = subtree_texts(&h, SIDE_PANEL_KEY).join(" ");
    assert!(texts.contains("Select a page or an artifact to change how it looks."), "got {texts}");
    assert!(h.by_key(SIDE_PANEL_TWEAKS_APPEARANCE_KEY).is_none());
    assert!(h.by_key(SIDE_PANEL_TWEAKS_CONTROLS_KEY).is_none());
}

#[test]
fn tweaks_tab_for_selected_artifact_shows_only_appearance_with_artifact_copy() {
    let mut doc = empty_design_canvas();
    let mut art = DesignFrame::new("art-1", DesignFrameKind::Artifact, "Sparkle", "page-1");
    art.w = 400.0;
    art.h = 300.0;
    doc.frames = vec![art];

    let mut h = Harness::mount(
        SidePanelTabsHost::new(doc, &["art-1"], DesignPanelTab::Tweaks, false),
        view,
        (400.0, 800.0),
        false,
    );
    assert!(h.by_key(SIDE_PANEL_TWEAKS_APPEARANCE_KEY).is_some());
    assert!(h.by_key(SIDE_PANEL_TWEAKS_CONTROLS_KEY).is_none(), "artifact has no file tweaks section");
    let texts = subtree_texts(&h, SIDE_PANEL_TWEAKS_APPEARANCE_KEY).join(" ");
    assert!(texts.contains("Off, it follows Aiden's appearance."), "got {texts}");
    assert!(h.by_key(TWEAKS_DARK_SWITCH_KEY).is_some());

    assert!(h.click(TWEAKS_DARK_SWITCH_KEY));
    assert_eq!(h.state().panel.doc.frames[0].dark, Some(true));
}

#[test]
fn tweaks_tab_for_selected_file_shows_loading_error_empty_and_editor() {
    let mut doc = empty_design_canvas();
    let mut page = DesignFrame::new("file-1", DesignFrameKind::File, "Pricing", "page-1");
    page.path = Some("design/pricing.html".to_owned());
    page.w = 390.0;
    page.h = 800.0;
    doc.frames = vec![page];

    let mut h = Harness::mount(
        SidePanelTabsHost::new(doc, &["file-1"], DesignPanelTab::Tweaks, false),
        view,
        (400.0, 900.0),
        false,
    );
    let app_texts = subtree_texts(&h, SIDE_PANEL_TWEAKS_APPEARANCE_KEY).join(" ");
    assert!(app_texts.contains("Works on pages that style a dark look"), "got {app_texts}");
    assert!(subtree_texts(&h, SIDE_PANEL_TWEAKS_CONTROLS_KEY).iter().any(|t| t == "Loading…"));

    h.update(|s, _| s.panel.set_tweaks_source(FrameSourceState::Error("Could not read file.".to_owned())));
    assert!(subtree_texts(&h, SIDE_PANEL_TWEAKS_CONTROLS_KEY).iter().any(|t| t == "Could not read file."));

    h.update(|s, _| {
        s.panel.set_tweaks_source(FrameSourceState::Loaded {
            text: "<html><body>Plain page</body></html>".to_owned(),
            truncated: false,
        });
    });
    assert!(subtree_texts(&h, SIDE_PANEL_TWEAKS_CONTROLS_KEY).join(" ").contains("This page has no tweaks."));

    let html = r#"<script type="application/aiden-tweaks">{"controls":[{"id":"promo","label":"Promo banner","type":"switch","default":true,"attr":"data-promo"}]}</script>"#;
    h.update(|s, _| {
        s.panel.set_tweaks_source(FrameSourceState::Loaded { text: html.to_owned(), truncated: false });
    });
    assert!(h.by_key("design-tweaks-editor").is_some(), "DesignTweaksEditor renders inside TweaksTab");
    assert!(h.by_role("switch", "Promo banner").is_some());
    let send = h.by_key(TWEAKS_SEND_KEY).expect("Send to Aiden button");
    h.click_node(&send);
    assert_eq!(h.state().sent.len(), 1);
    assert_eq!(h.state().sent[0].0, "file-1");
}

#[test]
fn checks_slot_renders_consistency_panel_inside_side_panel() {
    let doc = empty_design_canvas();
    let h = Harness::mount(
        SidePanelTabsHost::new(doc, &[], DesignPanelTab::Consistency, true),
        view,
        (400.0, 800.0),
        false,
    );
    assert!(h.by_key(SIDE_PANEL_CHECKS_SLOT_KEY).is_some());
    assert!(h.by_key(CONSISTENCY_PANEL_KEY).is_some(), "DesignConsistencyPanel renders in Checks slot");
}
