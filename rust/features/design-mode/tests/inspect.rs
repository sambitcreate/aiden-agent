//! Parity test harness entry point for Design Inspect and Kept Measures.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod inspect {
    pub mod design_inspect;
    pub mod kept_measures;
}

mod focus_regression {
    use std::cell::RefCell;
    use std::rc::Rc;

    use aiden_design_core::app_frame::AppViewport;
    use aiden_design_core::inspect_values::{
        DesignGaps, DesignInspectBox, DesignInspectFont, DesignInspectGap, DesignInspectSize, DesignInspectSource,
        DesignInspectValues, DesignInspectedElement, InspectCommand, InspectPxOrNormal, InspectReply, InspectSteps,
    };
    use aiden_design_core::measures::{DesignMeasure, DesignMeasureEnd, DesignMeasureRelation, DesignMeasureState};
    use aiden_design_core::schema::{
        DesignAuthor, DesignColorScheme, DesignFrame, DesignFrameKind, DesignRect, empty_design_canvas,
    };
    use aiden_feature_design_mode::canvas_core::element_chip_store::ElementChipStore;
    use aiden_feature_design_mode::inspect::{
        BoxRect, CloseReason, DESIGN_CANVAS_REGION_KEY, DesignInspectState, FocusTarget, FrameCommand, FrameProbe,
        FrameProbeKind, FrameReply, INSPECT_ASK_KEY, INSPECT_COPY_REF_KEY, INSPECT_POPOVER_KEY,
        INSPECT_SOURCE_COPY_KEY, InspectViewHooks, KEPT_MEASURE_POPOVER_KEY, KEPT_MEASURE_REMOVE_KEY,
        KeptMeasuresState, KeptMeasuresViewHooks, PageGeometry, ResolvedSource, ScreenRect, apply_pending_focus,
        design_inspect_canvas_view, inspect_popover_view_for, kept_measure_label_key, kept_measures_view_for,
    };
    use aiden_rune_test::Harness;
    use aiden_theme::Scheme;
    use aiden_ui::{Motion, Pal, Type};
    use rune::{Cx, El, Key, KeyEvent, Tx, col, el, text};

    const EXTERNAL_SIDEBAR_BUTTON_KEY: &str = "external-sidebar-unlisted-button";

    fn sample_inspected_element() -> DesignInspectedElement {
        DesignInspectedElement {
            selector: "main > section".to_owned(),
            tag: "section".to_owned(),
            text: "Pro plan".to_owned(),
            rect: DesignRect { x: 100.0, y: 120.0, w: 300.0, h: 200.0 },
            parent_rect: None,
            parent: None,
            crumbs: vec!["body".to_owned(), "main".to_owned(), "section".to_owned()],
            values: DesignInspectValues {
                size: DesignInspectSize { width: 300.0, height: 200.0 },
                font: DesignInspectFont {
                    family: Some("Inter".to_owned()),
                    size: Some(16.0),
                    weight: Some(500),
                    line_height: Some(InspectPxOrNormal::Px(24.0)),
                    tracking: Some(InspectPxOrNormal::Normal),
                },
                box_model: DesignInspectBox {
                    padding: [Some(16.0); 4],
                    display: Some("flex".to_owned()),
                    gap: DesignInspectGap {
                        row: Some(InspectPxOrNormal::Px(8.0)),
                        column: Some(InspectPxOrNormal::Normal),
                    },
                    align: None,
                    justify: None,
                },
                radius: [Some(8.0); 4],
                color: Some("#111111".to_owned()),
                background: Some("#ffffff".to_owned()),
                other_space: None,
            },
            source: Some(DesignInspectSource {
                component: Some("PriceCard".to_owned()),
                owners: vec!["Pricing".to_owned()],
                path: Some("src/PriceCard.tsx".to_owned()),
                line: Some(12),
                base: None,
            }),
            steps: Some(InspectSteps { parent: false, child: false, previous: false, next: false }),
            editable: None,
            own_text: false,
        }
    }

    fn make_app_frame(page_id: &str) -> DesignFrame {
        let mut frame = DesignFrame::new("app-1", DesignFrameKind::App, "Pricing", page_id);
        frame.w = 1000.0;
        frame.h = 800.0;
        frame.created_by = DesignAuthor::Aiden;
        frame.app_root = Some(".".to_owned());
        frame.route = Some("/pricing".to_owned());
        frame.viewport = Some(AppViewport { width: 1280, height: 800 });
        frame.scale = Some(1.0);
        frame.color_scheme = Some(DesignColorScheme::Light);
        frame
    }

    #[test]
    fn tab_to_unlisted_external_element_does_not_steal_focus_back_to_canvas_on_popover_close() {
        let mut doc = empty_design_canvas();
        let page_id = doc.pages[0].id.clone();
        doc.frames.push(make_app_frame(&page_id));
        let shared_chips = ElementChipStore::new();
        let mut state = DesignInspectState::with_chip_store("chat-1", "ws-1", doc, shared_chips);
        state.live.insert("app-1".to_owned());

        let posted = Rc::new(RefCell::new(Vec::<FrameCommand>::new()));
        let posted_cb = Rc::clone(&posted);
        let geom = PageGeometry {
            body_rect: BoxRect::from_xywh(0.0, 0.0, 1000.0, 800.0),
            page_width: 1280.0,
            page_height: Some(800.0),
        };
        let probes_for_scroll = Rc::clone(&state.probes);
        let probe = FrameProbe::new("app-1", FrameProbeKind::App, "k1", move |cmd| {
            posted_cb.borrow_mut().push(cmd);
        })
        .with_page_point(move |cx, cy| geom.page_point(cx, cy))
        .with_screen_rect(move |rect| {
            let scroll = probes_for_scroll.borrow().frame_scroll("app-1");
            let mapped = geom.screen_rect(&rect, scroll)?;
            Some(ScreenRect { x: mapped.left, y: mapped.top, width: mapped.width(), height: mapped.height() })
        });
        let _ = state.probes.borrow_mut().register_frame_probe(probe);

        fn parent_view(s: &DesignInspectState, _: &mut Cx<DesignInspectState>) -> El {
            let p = Pal::fallback(Scheme::Light);
            let t = Type::at(14.0, 12.0);
            let m = Motion::new(true);
            col()
                .w_full()
                .h_full()
                .child(
                    el().key(EXTERNAL_SIDEBAR_BUTTON_KEY)
                        .role("button")
                        .label("Sidebar item")
                        .focusable(true)
                        .h(28.0)
                        .on_key(|s: &mut DesignInspectState, ev: &KeyEvent, tx: &mut Tx| {
                            if ev.key == Key::Escape && s.inspector.is_some() {
                                s.close_inspector(CloseReason::Plain);
                                apply_pending_focus(s, tx);
                                return true;
                            }
                            false
                        })
                        .child(text("Sidebar item").font(t.small).color(p.text)),
                )
                .child(design_inspect_canvas_view(s, &p, &t, &m))
        }

        let mut h = Harness::mount(state, parent_view, (1000.0, 800.0), false);
        h.focus(DESIGN_CANVAS_REGION_KEY);
        h.press("x");
        h.update(|s, tx| {
            let _ = s.on_node_click("app-1", 300.0, 200.0, false);
            apply_pending_focus(s, tx);
        });
        let req_id = posted
            .borrow()
            .iter()
            .rev()
            .find_map(|c| match c {
                FrameCommand::Inspect(InspectCommand::InspectAt { request_id, .. }) => Some(request_id.clone()),
                _ => None,
            })
            .expect("inspect-at request");
        h.update(|s, tx| {
            s.deliver_reply(
                "app-1",
                "k1",
                FrameReply::Inspect(InspectReply::Inspected {
                    request_id: req_id,
                    element: Some(Box::new(sample_inspected_element())),
                }),
            );
            apply_pending_focus(s, tx);
        });
        assert!(h.by_key(INSPECT_POPOVER_KEY).is_some(), "inspect popover is open");

        // Move focus via Tab until it lands on the unlisted external sidebar button.
        let mut landed = false;
        for _ in 0..24 {
            h.press("Tab");
            if h.focused().as_deref() == Some(EXTERNAL_SIDEBAR_BUTTON_KEY) {
                landed = true;
                break;
            }
        }
        assert!(landed, "Tab must reach the unlisted external sidebar button");

        // Closing the popover must leave focus on the unlisted sidebar button rather than stealing it to canvas.
        h.press("Escape");
        assert!(h.by_key(INSPECT_POPOVER_KEY).is_none(), "popover closed");
        assert_eq!(h.focused().as_deref(), Some(EXTERNAL_SIDEBAR_BUTTON_KEY));
    }

    struct WrapperHost {
        inspect: DesignInspectState,
        kept: KeptMeasuresState,
        focus_targets: Vec<FocusTarget>,
    }

    #[test]
    fn inspect_popover_view_for_wrapper_host_handles_copy_ask_and_close_without_state_type_panic() {
        let mut doc = empty_design_canvas();
        let page_id = doc.pages[0].id.clone();
        let mut frame = make_app_frame(&page_id);
        frame.measures = Some(vec![DesignMeasure {
            id: "m1".to_owned(),
            from: DesignMeasureEnd {
                selector: "main > h1".to_owned(),
                tag: "h1".to_owned(),
                text: "Pricing".to_owned(),
                rect: DesignRect { x: 100.0, y: 100.0, w: 400.0, h: 40.0 },
            },
            to: DesignMeasureEnd {
                selector: "main > section".to_owned(),
                tag: "section".to_owned(),
                text: "Pro".to_owned(),
                rect: DesignRect { x: 100.0, y: 164.0, w: 400.0, h: 300.0 },
            },
            relation: DesignMeasureRelation::Apart,
            gaps: DesignGaps::Apart { horizontal: None, vertical: Some(24) },
            state: DesignMeasureState::Ok,
            created_at: "2026-12-17T00:00:00.000Z".to_owned(),
        }]);
        doc.frames.push(frame);

        let shared_chips = ElementChipStore::new();
        let mut inspect = DesignInspectState::with_chip_store("chat-1", "ws-1", doc.clone(), shared_chips.clone());
        inspect.live.insert("app-1".to_owned());

        let posted = Rc::new(RefCell::new(Vec::<FrameCommand>::new()));
        let posted_cb = Rc::clone(&posted);
        let geom = PageGeometry {
            body_rect: BoxRect::from_xywh(0.0, 0.0, 1000.0, 800.0),
            page_width: 1280.0,
            page_height: Some(800.0),
        };
        let probes_for_scroll = Rc::clone(&inspect.probes);
        let probe = FrameProbe::new("app-1", FrameProbeKind::App, "k1", move |cmd| {
            posted_cb.borrow_mut().push(cmd);
        })
        .with_page_point(move |cx, cy| geom.page_point(cx, cy))
        .with_screen_rect(move |rect| {
            let scroll = probes_for_scroll.borrow().frame_scroll("app-1");
            let mapped = geom.screen_rect(&rect, scroll)?;
            Some(ScreenRect { x: mapped.left, y: mapped.top, width: mapped.width(), height: mapped.height() })
        });
        let _ = inspect.probes.borrow_mut().register_frame_probe(probe);

        let kept = KeptMeasuresState::with_probes(doc, page_id, Rc::clone(&inspect.probes));
        let host = WrapperHost { inspect, kept, focus_targets: Vec::new() };

        fn wrapper_view(host: &WrapperHost, _: &mut Cx<WrapperHost>) -> El {
            let p = Pal::fallback(Scheme::Light);
            let t = Type::at(14.0, 12.0);
            let m = Motion::new(true);
            let inspect_hooks = InspectViewHooks::<WrapperHost> {
                state: |h| &h.inspect,
                state_mut: |h| &mut h.inspect,
                on_focus_canvas: Some(|h, target, tx| {
                    h.focus_targets.push(target.clone());
                    if target == FocusTarget::CanvasIfLost {
                        tx.focus(DESIGN_CANVAS_REGION_KEY, true);
                    }
                }),
                on_after_action: None,
            };
            let kept_hooks = KeptMeasuresViewHooks::<WrapperHost> {
                state: |h| &h.kept,
                state_mut: |h| &mut h.kept,
                on_focus_canvas: Some(|h, target, tx| {
                    h.focus_targets.push(target.clone());
                    if target == FocusTarget::CanvasIfLost {
                        tx.focus(DESIGN_CANVAS_REGION_KEY, true);
                    }
                }),
            };
            let mut root = col()
                .key(DESIGN_CANVAS_REGION_KEY)
                .focusable(true)
                .w_full()
                .h_full()
                .child(kept_measures_view_for(host, kept_hooks, &p, &t, &m));
            if host.inspect.popover_open() {
                root = root.child(inspect_popover_view_for(host, inspect_hooks, &p, &t, &m));
            }
            root
        }

        let mut h = Harness::mount(host, wrapper_view, (1000.0, 800.0), false);
        h.update(|s, _| {
            s.inspect.set_inspect_active(true);
            let _ = s.inspect.on_node_click("app-1", 300.0, 200.0, false);
        });
        let req_id = posted
            .borrow()
            .iter()
            .rev()
            .find_map(|c| match c {
                FrameCommand::Inspect(InspectCommand::InspectAt { request_id, .. }) => Some(request_id.clone()),
                _ => None,
            })
            .expect("inspect-at request");
        h.update(|s, _| {
            s.inspect.deliver_reply(
                "app-1",
                "k1",
                FrameReply::Inspect(InspectReply::Inspected {
                    request_id: req_id,
                    element: Some(Box::new(sample_inspected_element())),
                }),
            );
            let src_call = s.inspect.element_source_calls.last().expect("source call").id;
            s.inspect.resolve_element_source(
                src_call,
                Some(ResolvedSource { path: "web/src/PriceCard.tsx".to_owned(), line: Some(12) }),
            );
        });

        assert!(h.by_key(INSPECT_POPOVER_KEY).is_some(), "popover mounted under WrapperHost");

        // Click Copy reference, Copy source, Ask Aiden, and close via Escape — zero Rune state-type panic.
        assert!(h.click(INSPECT_COPY_REF_KEY));
        assert_eq!(h.state().inspect.clipboard.len(), 1);
        assert!(h.state().inspect.clipboard[0].contains("PriceCard"));

        assert!(h.click(INSPECT_SOURCE_COPY_KEY));
        assert_eq!(h.state().inspect.clipboard.len(), 2);
        assert_eq!(h.state().inspect.clipboard[1], "web/src/PriceCard.tsx:12");

        assert!(h.click(INSPECT_ASK_KEY));
        let capture_id = h.state().inspect.capture_calls.last().expect("capture call").id;
        h.update(|s, _| s.inspect.resolve_capture(capture_id, Some("data:image/png;base64,AA==")));
        assert_eq!(shared_chips.peek("chat-1").expect("chips").chips.len(), 1, "Ask Aiden added chip via WrapperHost");

        h.focus(INSPECT_COPY_REF_KEY);
        h.press("Escape");
        assert!(h.by_key(INSPECT_POPOVER_KEY).is_none(), "Escape closed popover under WrapperHost");
        assert!(h.state().focus_targets.contains(&FocusTarget::CanvasIfLost));

        // Exercise kept_measures_view_for::<WrapperHost> click + Remove with zero panic.
        let label_key = kept_measure_label_key("app-1", "m1");
        assert!(h.click(&label_key));
        assert!(h.by_key(KEPT_MEASURE_POPOVER_KEY).is_some(), "kept measure popover opened under WrapperHost");
        assert!(h.click(KEPT_MEASURE_REMOVE_KEY));
        assert_eq!(h.state().kept.removed.len(), 1);
        assert!(h.by_key(KEPT_MEASURE_POPOVER_KEY).is_none());
    }
}
