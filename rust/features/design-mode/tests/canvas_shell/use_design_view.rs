//! port-of: renderer/design/use-design-view.test.tsx

use std::collections::BTreeMap;

use aiden_design_core::schema::{DesignCanvas, DesignPage, DesignViewport, empty_design_canvas};
use aiden_design_core::view::{DesignChatView, DesignViewSize};
use aiden_feature_design_mode::canvas_shell::design_view::{
    DESIGN_VIEW_REPORT_DELAY_MS, DesignPane, DesignPaneState, DesignViewFocusUpdate, DesignViewHost, DesignViewReport,
    DesignViewReportPayload, KeptDesignView, design_view_probe,
};
use aiden_rune_test::Harness;

use crate::support::test_theme;

fn three_page_doc() -> DesignCanvas {
    let mut doc = empty_design_canvas();
    doc.pages = vec![
        DesignPage { id: "page-1".into(), name: "Page 1".into(), named_for: None },
        DesignPage { id: "p2".into(), name: "Pricing".into(), named_for: None },
        DesignPage { id: "p3".into(), name: "Ideas".into(), named_for: None },
    ];
    doc
}

fn mount_probe(
    chat_id: &str,
    doc: DesignCanvas,
    pane: DesignPaneState,
    kept: Option<KeptDesignView>,
) -> Harness<DesignViewHost> {
    let host = DesignViewHost::new("ws-1", chat_id, Some(doc), pane, kept);
    Harness::mount(
        host,
        |s, _| {
            let (pal, ty, _) = test_theme(false);
            design_view_probe(s, &pal, &ty)
        },
        (640.0, 480.0),
        false,
    )
}

fn tick(h: &mut Harness<DesignViewHost>, ms: u64) {
    h.update(|s, _| s.tick(ms));
}

fn last_visible(h: &Harness<DesignViewHost>) -> Option<bool> {
    match h.state().reports.last()?.payload {
        DesignViewReportPayload::View { visible, .. } => Some(visible),
        DesignViewReportPayload::Unmounted { .. } => None,
    }
}

/// ts: the canvas opens on the chat's kept page where it was left, and reports that it is open
#[test]
fn opens_on_kept_page_and_reports_open() {
    let vp = DesignViewport { x: 40.0, y: 0.0, zoom: 2.0 };
    let mut viewports = BTreeMap::new();
    viewports.insert("p2".into(), vp);
    let kept = KeptDesignView { page_id: "p2".into(), viewport: vp, focus_id: 3, viewports };
    let mut h = mount_probe("chat-1", three_page_doc(), DesignPaneState::default(), Some(kept));

    assert!(h.state().controller.loaded());
    assert_eq!(h.state().controller.page_id(h.state().doc.as_ref()), "p2");
    assert_eq!(h.state().controller.viewport(h.state().doc.as_ref()), vp);

    tick(&mut h, DESIGN_VIEW_REPORT_DELAY_MS);
    assert_eq!(
        h.state().reports,
        vec![DesignViewReport {
            chat_id: "chat-1".into(),
            payload: DesignViewReportPayload::View {
                workspace_id: "ws-1".into(),
                view: DesignChatView { page_id: "p2".into(), viewport: vp, size: None },
                focus_id: 3,
                visible: true,
            },
        }]
    );
}

/// ts: shows the first page at the fresh viewport when the kept page no longer exists, or main keeps none
#[test]
fn falls_back_to_first_page_at_fresh_viewport() {
    let vp = DesignViewport { x: 40.0, y: 0.0, zoom: 2.0 };
    let mut viewports = BTreeMap::new();
    viewports.insert("deleted".into(), vp);
    let kept = KeptDesignView { page_id: "deleted".into(), viewport: vp, focus_id: 0, viewports };
    let mut first = mount_probe("chat-1", three_page_doc(), DesignPaneState::default(), Some(kept));
    assert_eq!(first.state().controller.page_id(first.state().doc.as_ref()), "page-1");
    assert_eq!(
        first.state().controller.viewport(first.state().doc.as_ref()),
        DesignViewport { x: 0.0, y: 0.0, zoom: 1.0 }
    );
    first.update(|s, _| s.unmount());

    let second = mount_probe("chat-2", three_page_doc(), DesignPaneState::default(), None);
    assert!(second.state().controller.loaded());
    assert_eq!(second.state().controller.page_id(second.state().doc.as_ref()), "page-1");
}

/// ts: page switches, pans and size changes are reported once, 250 ms after the last, and never save the canvas
#[test]
fn debounces_page_switches_pans_and_size_changes_without_saving() {
    let p3_vp = DesignViewport { x: -300.0, y: 10.0, zoom: 0.5 };
    let mut viewports = BTreeMap::new();
    viewports.insert("p3".into(), p3_vp);
    let kept = KeptDesignView {
        page_id: "page-1".into(),
        viewport: DesignViewport { x: 0.0, y: 0.0, zoom: 1.0 },
        focus_id: 0,
        viewports,
    };
    let mut h = mount_probe("chat-1", three_page_doc(), DesignPaneState::default(), Some(kept));
    tick(&mut h, DESIGN_VIEW_REPORT_DELAY_MS);
    let opened = h.state().reports.len();

    h.update(|s, _| s.moved(DesignViewport { x: 5.0, y: 5.0, zoom: 1.0 }));
    h.update(|s, _| s.show_page("p3"));
    assert_eq!(h.state().controller.viewport(h.state().doc.as_ref()), p3_vp);

    let moved_p3 = DesignViewport { x: -320.0, y: 10.0, zoom: 0.5 };
    h.update(|s, _| s.moved(moved_p3));
    h.update(|s, _| s.set_size(900.0, 600.0));

    tick(&mut h, DESIGN_VIEW_REPORT_DELAY_MS - 1);
    assert_eq!(h.state().reports.len(), opened, "still inside the debounce");

    tick(&mut h, 1);
    assert_eq!(
        &h.state().reports[opened..],
        &[DesignViewReport {
            chat_id: "chat-1".into(),
            payload: DesignViewReportPayload::View {
                workspace_id: "ws-1".into(),
                view: DesignChatView {
                    page_id: "p3".into(),
                    viewport: moved_p3,
                    size: Some(DesignViewSize { w: 900.0, h: 600.0 }),
                },
                focus_id: 0,
                visible: true,
            },
        }]
    );

    h.update(|s, _| s.show_page("page-1"));
    assert_eq!(h.state().controller.viewport(h.state().doc.as_ref()), DesignViewport { x: 5.0, y: 5.0, zoom: 1.0 });
    assert_eq!(h.state().save_calls, 0, "a view change is not a document change");
}

/// ts: leaving within 250 ms sends the last change first, then says the canvas closed
#[test]
fn leaving_within_debounce_flushes_pending_then_reports_unmounted() {
    let kept = KeptDesignView {
        page_id: "page-1".into(),
        viewport: DesignViewport { x: 0.0, y: 0.0, zoom: 1.0 },
        focus_id: 0,
        viewports: BTreeMap::new(),
    };
    let mut h = mount_probe("chat-1", three_page_doc(), DesignPaneState::default(), Some(kept));
    tick(&mut h, DESIGN_VIEW_REPORT_DELAY_MS);
    let opened = h.state().reports.len();

    h.update(|s, _| s.show_page("p2"));
    h.update(|s, _| s.unmount());

    assert_eq!(
        &h.state().reports[opened..],
        &[
            DesignViewReport {
                chat_id: "chat-1".into(),
                payload: DesignViewReportPayload::View {
                    workspace_id: "ws-1".into(),
                    view: DesignChatView {
                        page_id: "p2".into(),
                        viewport: DesignViewport { x: 0.0, y: 0.0, zoom: 1.0 },
                        size: None,
                    },
                    focus_id: 0,
                    visible: true,
                },
            },
            DesignViewReport {
                chat_id: "chat-1".into(),
                payload: DesignViewReportPayload::Unmounted { mounted: false },
            },
        ]
    );
}

/// ts: Aiden's page change is applied and its focusId echoed; an older one is ignored
#[test]
fn applies_newer_focus_and_ignores_older() {
    let kept = KeptDesignView {
        page_id: "p2".into(),
        viewport: DesignViewport { x: 0.0, y: 0.0, zoom: 1.0 },
        focus_id: 3,
        viewports: BTreeMap::new(),
    };
    let mut h = mount_probe("chat-1", three_page_doc(), DesignPaneState::default(), Some(kept));
    h.update(|s, _| s.apply_focus(DesignViewFocusUpdate { page_id: Some("p3".into()), focus_id: Some(4) }));
    assert_eq!(h.state().controller.page_id(h.state().doc.as_ref()), "p3");

    tick(&mut h, DESIGN_VIEW_REPORT_DELAY_MS);
    assert_eq!(
        h.state().reports.last(),
        Some(&DesignViewReport {
            chat_id: "chat-1".into(),
            payload: DesignViewReportPayload::View {
                workspace_id: "ws-1".into(),
                view: DesignChatView {
                    page_id: "p3".into(),
                    viewport: DesignViewport { x: 0.0, y: 0.0, zoom: 1.0 },
                    size: None,
                },
                focus_id: 4,
                visible: true,
            },
        })
    );

    h.update(|s, _| s.apply_focus(DesignViewFocusUpdate { page_id: Some("p2".into()), focus_id: Some(2) }));
    assert_eq!(h.state().controller.page_id(h.state().doc.as_ref()), "p3");

    h.update(|s, _| s.apply_focus(DesignViewFocusUpdate { page_id: Some("page-1".into()), focus_id: None }));
    assert_eq!(h.state().controller.page_id(h.state().doc.as_ref()), "page-1");
    tick(&mut h, DESIGN_VIEW_REPORT_DELAY_MS);
    match &h.state().reports.last().unwrap().payload {
        DesignViewReportPayload::View { focus_id, .. } => assert_eq!(*focus_id, 4),
        DesignViewReportPayload::Unmounted { .. } => panic!("expected view report"),
    }
}

/// ts: when the page on screen goes (an added page undone), the chat goes back to the page it showed before, not the first
#[test]
fn falls_back_to_earlier_shown_page_when_current_disappears() {
    let p2_vp = DesignViewport { x: 40.0, y: 0.0, zoom: 2.0 };
    let mut viewports = BTreeMap::new();
    viewports.insert("p2".into(), p2_vp);
    let kept = KeptDesignView { page_id: "p2".into(), viewport: p2_vp, focus_id: 0, viewports };

    let mut added = three_page_doc();
    added.pages.push(DesignPage { id: "new".into(), name: "Page 4".into(), named_for: None });
    let mut h = mount_probe("chat-1", added, DesignPaneState::default(), Some(kept));
    h.update(|s, _| s.show_page("p3"));
    h.update(|s, _| s.show_page("new"));
    assert_eq!(h.state().controller.page_id(h.state().doc.as_ref()), "new");

    h.update(|s, _| s.set_doc(Some(three_page_doc())));
    assert_eq!(h.state().controller.page_id(h.state().doc.as_ref()), "p3");

    let mut without_p3 = three_page_doc();
    without_p3.pages.retain(|p| p.id != "p3");
    h.update(|s, _| s.set_doc(Some(without_p3)));
    assert_eq!(h.state().controller.page_id(h.state().doc.as_ref()), "p2");
    assert_eq!(h.state().controller.viewport(h.state().doc.as_ref()), p2_vp);

    tick(&mut h, DESIGN_VIEW_REPORT_DELAY_MS);
    match &h.state().reports.last().unwrap().payload {
        DesignViewReportPayload::View { view, .. } => assert_eq!(view.page_id, "p2"),
        DesignViewReportPayload::Unmounted { .. } => panic!("expected view report"),
    }
}

/// ts: when the view's page is gone, the canvas shows the claim before an earlier page
#[test]
fn shows_chat_claim_before_earlier_page_when_current_disappears() {
    let kept = KeptDesignView {
        page_id: "page-1".into(),
        viewport: DesignViewport { x: 0.0, y: 0.0, zoom: 1.0 },
        focus_id: 0,
        viewports: BTreeMap::new(),
    };
    let mut claimed = three_page_doc();
    claimed.chat_pages.insert("chat-1".into(), "p3".into());
    let mut h = mount_probe("chat-1", claimed.clone(), DesignPaneState::default(), Some(kept));
    h.update(|s, _| s.show_page("p2"));
    assert_eq!(h.state().controller.page_id(h.state().doc.as_ref()), "p2");

    let mut without_p2 = claimed;
    without_p2.pages.retain(|p| p.id != "p2");
    h.update(|s, _| s.set_doc(Some(without_p2)));
    assert_eq!(h.state().controller.page_id(h.state().doc.as_ref()), "p3");
}

/// ts: a canvas with no kept view opens on the claim
#[test]
fn opens_on_claim_with_no_kept_view() {
    let mut claimed = three_page_doc();
    claimed.chat_pages.insert("chat-1".into(), "p3".into());
    claimed.chat_pages.insert("chat-2".into(), "p2".into());
    let h = mount_probe("chat-1", claimed, DesignPaneState::default(), None);
    assert_eq!(h.state().controller.page_id(h.state().doc.as_ref()), "p3");
}

/// ts: a fallback page is reported to main
#[test]
fn reports_fallback_page_to_main() {
    let kept = KeptDesignView {
        page_id: "p2".into(),
        viewport: DesignViewport { x: 0.0, y: 0.0, zoom: 1.0 },
        focus_id: 0,
        viewports: BTreeMap::new(),
    };
    let mut claimed = three_page_doc();
    claimed.chat_pages.insert("chat-1".into(), "p3".into());
    let mut h = mount_probe("chat-1", claimed.clone(), DesignPaneState::default(), Some(kept));
    tick(&mut h, DESIGN_VIEW_REPORT_DELAY_MS);
    let opened = h.state().reports.len();

    let mut without_p2 = claimed;
    without_p2.pages.retain(|p| p.id != "p2");
    h.update(|s, _| s.set_doc(Some(without_p2)));
    tick(&mut h, DESIGN_VIEW_REPORT_DELAY_MS);

    assert_eq!(
        &h.state().reports[opened..],
        &[DesignViewReport {
            chat_id: "chat-1".into(),
            payload: DesignViewReportPayload::View {
                workspace_id: "ws-1".into(),
                view: DesignChatView {
                    page_id: "p3".into(),
                    viewport: DesignViewport { x: 0.0, y: 0.0, zoom: 1.0 },
                    size: None,
                },
                focus_id: 0,
                visible: true,
            },
        }]
    );
}

/// ts: when the view's page comes back after a fallback was reported, main hears the page on screen again
#[test]
fn reports_original_page_again_when_it_comes_back_after_fallback() {
    let kept = KeptDesignView {
        page_id: "p2".into(),
        viewport: DesignViewport { x: 0.0, y: 0.0, zoom: 1.0 },
        focus_id: 0,
        viewports: BTreeMap::new(),
    };
    let mut claimed = three_page_doc();
    claimed.chat_pages.insert("chat-1".into(), "p3".into());
    let mut h = mount_probe("chat-1", claimed.clone(), DesignPaneState::default(), Some(kept));
    tick(&mut h, DESIGN_VIEW_REPORT_DELAY_MS);

    let mut without_p2 = claimed.clone();
    without_p2.pages.retain(|p| p.id != "p2");
    h.update(|s, _| s.set_doc(Some(without_p2)));
    tick(&mut h, DESIGN_VIEW_REPORT_DELAY_MS);
    match &h.state().reports.last().unwrap().payload {
        DesignViewReportPayload::View { view, .. } => assert_eq!(view.page_id, "p3"),
        DesignViewReportPayload::Unmounted { .. } => panic!("expected view report"),
    }

    h.update(|s, _| s.set_doc(Some(claimed)));
    tick(&mut h, DESIGN_VIEW_REPORT_DELAY_MS);
    assert_eq!(h.state().controller.page_id(h.state().doc.as_ref()), "p2");
    match &h.state().reports.last().unwrap().payload {
        DesignViewReportPayload::View { view, .. } => assert_eq!(view.page_id, "p2"),
        DesignViewReportPayload::Unmounted { .. } => panic!("expected view report"),
    }
}

/// ts: the stacked layout reports visible false when the Chat pane is shown and true when the Canvas pane is
#[test]
fn stacked_layout_reports_visibility_on_pane_switches() {
    let kept = KeptDesignView {
        page_id: "page-1".into(),
        viewport: DesignViewport { x: 0.0, y: 0.0, zoom: 1.0 },
        focus_id: 0,
        viewports: BTreeMap::new(),
    };
    let mut h =
        mount_probe("chat-1", three_page_doc(), DesignPaneState { stacked: true, pane: DesignPane::Chat }, Some(kept));
    tick(&mut h, DESIGN_VIEW_REPORT_DELAY_MS);
    assert_eq!(last_visible(&h), Some(false));
    let before = h.state().reports.len();

    h.update(|s, _| s.set_pane(DesignPaneState { stacked: true, pane: DesignPane::Canvas }));
    tick(&mut h, DESIGN_VIEW_REPORT_DELAY_MS);
    assert_eq!(h.state().reports.len(), before + 1, "the pane switch alone is reported");
    assert_eq!(last_visible(&h), Some(true));

    h.update(|s, _| s.set_pane(DesignPaneState { stacked: true, pane: DesignPane::Chat }));
    tick(&mut h, DESIGN_VIEW_REPORT_DELAY_MS);
    assert_eq!(last_visible(&h), Some(false));
}

/// ts: a document the system reports hidden still reports the shown canvas pane as visible: main judges the window
#[test]
fn hidden_document_still_reports_shown_canvas_pane_as_visible() {
    let kept = KeptDesignView {
        page_id: "page-1".into(),
        viewport: DesignViewport { x: 0.0, y: 0.0, zoom: 1.0 },
        focus_id: 0,
        viewports: BTreeMap::new(),
    };
    let mut h = mount_probe("chat-1", three_page_doc(), DesignPaneState::default(), Some(kept));
    h.update(|s, _| s.document_hidden = true);
    tick(&mut h, DESIGN_VIEW_REPORT_DELAY_MS);
    assert_eq!(last_visible(&h), Some(true));

    h.update(|s, _| {
        s.document_hidden = false;
        s.set_pane(DesignPaneState::default());
    });
    tick(&mut h, DESIGN_VIEW_REPORT_DELAY_MS);
    assert_eq!(last_visible(&h), Some(true));
}
