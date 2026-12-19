//! port-of: renderer/design/design-inspect.test.tsx

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::{Deref, DerefMut};
use std::rc::Rc;

use aiden_design_core::app_bridge_messages::{AppBridgeCommand, AppBridgeMessage};
use aiden_design_core::app_frame::AppViewport;
use aiden_design_core::app_scan_messages::{AppScanReply, AppTokensReply};
use aiden_design_core::comments::DesignPageElement;
use aiden_design_core::design_tokens::{AppCssVar, DesignMdTokenWire};
use aiden_design_core::element_chips::{ChipFrameKind, DesignChip, DesignElementChip};
use aiden_design_core::inspect_values::{
    DesignElementBrief, DesignInspectBox, DesignInspectFont, DesignInspectGap, DesignInspectSize, DesignInspectSource,
    DesignInspectValues, DesignInspectedElement, InspectCommand, InspectPxOrNormal, InspectReply, InspectStep,
    InspectSteps, parse_inspected_element,
};
use aiden_design_core::measures::{DesignMeasure, DesignMeasureEnd, DesignMeasureRelation, DesignMeasureState};
use aiden_design_core::schema::{
    DesignAuthor, DesignCanvas, DesignColorScheme, DesignFrame, DesignFrameKind, DesignRect, empty_design_canvas,
};
use aiden_design_core::text_edit::DesignTextChange;
use aiden_feature_design_mode::inspect::{
    BoxRect, COMMENT_DIALOG_KEY, COMMENT_SAVE_KEY, COMMENT_TEXTAREA_KEY, CloseReason, DESIGN_CANVAS_REGION_KEY,
    DesignInspectState, DesignSystemReply, FrameCommand, FrameEditEnd, FrameEditStart, FrameEvent, FrameProbe,
    FrameProbeKind, FrameReply, INSPECT_ASK_KEY, INSPECT_BREADCRUMB_KEY, INSPECT_COMMENT_KEY, INSPECT_COPY_REF_KEY,
    INSPECT_EDIT_TEXT_KEY, INSPECT_KEEP_PARENT_KEY, INSPECT_MEASURE_OVERLAY_KEY, INSPECT_OUTLINE_KEY,
    INSPECT_POPOVER_KEY, INSPECT_REPLY_TIMEOUT_MS, INSPECT_RETRY_KEY, INSPECT_SOURCES_LINE_KEY, INSPECT_SUMMARY_KEY,
    PageGeometry, ProbeRegistrationId, ResolvedSource, ScreenRect, TOOLBAR_COMMENT_KEY, TOOLBAR_INSPECT_KEY,
    TOOLBAR_SELECT_KEY, WindowKeyInput, apply_pending_focus, design_inspect_canvas_view, frame_iframe_key,
    inspect_off_scale_key, inspect_row_value_key, inspect_step_key, segment_x2, segment_y2,
};
use aiden_json::{Object, Value};
use aiden_rune_test::{Harness, Node};
use aiden_theme::Scheme;
use aiden_theme::generated::RADII;
use aiden_ui::layers::LayerKind;
use aiden_ui::{FocusExt, Motion, Pal, Type};
use pretty_assertions::assert_eq;
use rune::{Cx, El, Key, KeyEvent, Tx, col, el};

const COMPOSER_INPUT_KEY: &str = "design-composer-input";
const PNG_DATA_URL: &str = "data:image/png;base64,iVBORw0KGgo=";

fn app_frame() -> DesignFrame {
    let mut f = DesignFrame::new("app-1", DesignFrameKind::App, "Pricing", "page-1");
    f.x = 0.0;
    f.y = 0.0;
    f.w = 640.0;
    f.h = 436.0;
    f.created_by = DesignAuthor::Aiden;
    f.app_root = Some(".".to_owned());
    f.route = Some("/pricing".to_owned());
    f.viewport = Some(AppViewport { width: 1280, height: 800 });
    f.scale = Some(0.5);
    f
}

fn file_frame(id: &str, title: &str) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::File, title, "page-1");
    f.x = 0.0;
    f.y = 0.0;
    f.w = 640.0;
    f.h = 436.0;
    f.path = Some("design/hero.html".to_owned());
    f.design_width = Some(1280);
    f.created_by = DesignAuthor::Aiden;
    f
}

fn canvas_with(frames: Vec<DesignFrame>) -> DesignCanvas {
    let mut doc = empty_design_canvas();
    doc.revision = 1;
    doc.frames = frames;
    doc
}

fn raw_inspect_values_with(overrides: &[(&str, &str)]) -> DesignInspectValues {
    let mut vals = Object::new();
    let defaults = [
        ("fontFamily", "\"Inter\", system-ui, sans-serif"),
        ("fontSize", "16px"),
        ("fontWeight", "600"),
        ("lineHeight", "24px"),
        ("letterSpacing", "normal"),
        ("paddingTop", "24px"),
        ("paddingRight", "16px"),
        ("paddingBottom", "24px"),
        ("paddingLeft", "16px"),
        ("display", "flex"),
        ("rowGap", "12px"),
        ("columnGap", "normal"),
        ("alignItems", "center"),
        ("justifyContent", "space-between"),
        ("radiusTopLeft", "12px"),
        ("radiusTopRight", "12px"),
        ("radiusBottomRight", "12px"),
        ("radiusBottomLeft", "12px"),
        ("color", "rgb(26, 28, 30)"),
        ("backgroundColor", "rgb(255, 255, 255)"),
    ];
    for (k, v) in defaults {
        vals.insert(k, Value::String(v.into()));
    }
    for &(k, v) in overrides {
        vals.insert(k, Value::String(v.into()));
    }
    let mut rect = Object::new();
    rect.insert("x", Value::Number(40.0));
    rect.insert("y", Value::Number(120.0));
    rect.insert("w", Value::Number(320.0));
    rect.insert("h", Value::Number(200.0));
    let mut raw = Object::new();
    raw.insert("selector", Value::String("#main > section:nth-of-type(2)".into()));
    raw.insert("tag", Value::String("section".into()));
    raw.insert("text", Value::String("Pro plan".into()));
    raw.insert("rect", Value::Object(rect));
    raw.insert("values", Value::Object(vals));
    parse_inspected_element(Some(&Value::Object(raw))).expect("valid raw inspected element").values
}

fn raw_inspected() -> DesignInspectedElement {
    DesignInspectedElement {
        selector: "#main > section:nth-of-type(2)".to_owned(),
        tag: "section".to_owned(),
        text: "Pro plan".to_owned(),
        rect: DesignRect { x: 40.0, y: 120.0, w: 320.0, h: 200.0 },
        parent_rect: Some(DesignRect { x: 16.0, y: 96.0, w: 368.0, h: 248.0 }),
        parent: None,
        crumbs: vec!["body".to_owned(), "div#root".to_owned(), "main#main".to_owned(), "section.card".to_owned()],
        values: DesignInspectValues {
            size: DesignInspectSize { width: 320.0, height: 200.0 },
            font: DesignInspectFont {
                family: Some("Inter".to_owned()),
                size: Some(16.0),
                weight: Some(600),
                line_height: Some(InspectPxOrNormal::Px(24.0)),
                tracking: Some(InspectPxOrNormal::Normal),
            },
            box_model: DesignInspectBox {
                padding: [Some(24.0), Some(16.0), Some(24.0), Some(16.0)],
                display: Some("flex".to_owned()),
                gap: DesignInspectGap {
                    row: Some(InspectPxOrNormal::Px(12.0)),
                    column: Some(InspectPxOrNormal::Normal),
                },
                align: Some("center".to_owned()),
                justify: Some("space-between".to_owned()),
            },
            radius: [Some(12.0), Some(12.0), Some(12.0), Some(12.0)],
            color: Some("#1a1c1e".to_owned()),
            background: Some("#ffffff".to_owned()),
            other_space: None,
        },
        source: Some(DesignInspectSource {
            component: Some("PriceCard".to_owned()),
            owners: vec!["Pricing".to_owned(), "App".to_owned()],
            path: Some("src/PriceCard.tsx".to_owned()),
            line: Some(12),
            base: None,
        }),
        steps: Some(InspectSteps { parent: true, child: true, previous: true, next: false }),
        editable: None,
        own_text: false,
    }
}

#[derive(Clone)]
struct PostedEntry {
    frame_id: String,
    kind: FrameProbeKind,
    command: FrameCommand,
}

struct InspectHarness {
    h: Harness<DesignInspectState>,
    posted: Rc<RefCell<Vec<PostedEntry>>>,
    reg_ids: HashMap<String, ProbeRegistrationId>,
    geoms: HashMap<String, Rc<RefCell<PageGeometry>>>,
}

impl Deref for InspectHarness {
    type Target = Harness<DesignInspectState>;

    fn deref(&self) -> &Self::Target {
        &self.h
    }
}

impl DerefMut for InspectHarness {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.h
    }
}

impl InspectHarness {
    fn posted(&self) -> Vec<PostedEntry> {
        self.posted.borrow().clone()
    }

    fn posted_for(&self, frame_id: &str) -> Vec<FrameCommand> {
        self.posted.borrow().iter().filter(|p| p.frame_id == frame_id).map(|p| p.command.clone()).collect()
    }

    fn unregister_probe(&mut self, frame_id: &str) {
        if let Some(reg_id) = self.reg_ids.remove(frame_id) {
            self.h.update(|s, _| s.unregister_probe(frame_id, reg_id));
        }
    }

    fn shift_canvas_rect(&mut self, rect: BoxRect) {
        let old = self.h.state().canvas_rect;
        let dx = rect.left - old.left;
        let dy = rect.top - old.top;
        for geom in self.geoms.values() {
            let mut g = geom.borrow_mut();
            g.body_rect.left += dx;
            g.body_rect.right += dx;
            g.body_rect.top += dy;
            g.body_rect.bottom += dy;
        }
        self.h.update(|s, _| s.set_canvas_rect(rect));
    }
}

fn register_default_probe(
    state: &DesignInspectState,
    posted: &Rc<RefCell<Vec<PostedEntry>>>,
    frame_id: &str,
    kind: FrameProbeKind,
) -> (ProbeRegistrationId, Rc<RefCell<PageGeometry>>) {
    // 1280x800 page mapped to 1000x800 screen box (1.28 page px per screen px).
    let geom = Rc::new(RefCell::new(PageGeometry {
        body_rect: BoxRect::from_xywh(0.0, 0.0, 1000.0, 800.0),
        page_width: 1280.0,
        page_height: Some(800.0),
    }));
    let posted_cb = Rc::clone(posted);
    let fid_post = frame_id.to_owned();
    let fid_scroll = frame_id.to_owned();
    let geom_pt = Rc::clone(&geom);
    let geom_sr = Rc::clone(&geom);
    let probes_scroll = Rc::clone(&state.probes);
    let probe = FrameProbe::new(frame_id, kind, "k1", move |cmd| {
        posted_cb.borrow_mut().push(PostedEntry { frame_id: fid_post.clone(), kind, command: cmd });
    })
    .with_page_point(move |cx, cy| geom_pt.borrow().page_point(cx, cy))
    .with_screen_rect(move |rect| {
        let scroll = probes_scroll.borrow().frame_scroll(&fid_scroll);
        let mapped = geom_sr.borrow().screen_rect(&rect, scroll)?;
        Some(ScreenRect { x: mapped.left, y: mapped.top, width: mapped.width(), height: mapped.height() })
    });
    let reg_id = state.probes.borrow_mut().register_frame_probe(probe);
    (reg_id, geom)
}

fn mount_state(state: DesignInspectState) -> InspectHarness {
    fn view(s: &DesignInspectState, _: &mut Cx<DesignInspectState>) -> El {
        let p = Pal::fallback(Scheme::Light);
        let t = Type::at(14.0, 12.0);
        let m = Motion::new(true);
        design_inspect_canvas_view(s, &p, &t, &m)
    }
    InspectHarness {
        h: Harness::mount(state, view, (1000.0, 800.0), false),
        posted: Rc::new(RefCell::new(Vec::new())),
        reg_ids: HashMap::new(),
        geoms: HashMap::new(),
    }
}

fn mount_state_with_composer(state: DesignInspectState) -> Harness<DesignInspectState> {
    fn view(s: &DesignInspectState, _: &mut Cx<DesignInspectState>) -> El {
        let p = Pal::fallback(Scheme::Light);
        let t = Type::at(14.0, 12.0);
        let m = Motion::new(true);
        col()
            .w_full()
            .h_full()
            .fill(p.window_base)
            .child(
                el().key(COMPOSER_INPUT_KEY)
                    .role("textbox")
                    .label("Composer")
                    .focusable(true)
                    .h(36.0)
                    .px(12.0)
                    .radius(RADII.control)
                    .fill(p.input)
                    .focus_text_entry(p.control)
                    .on_press_tx(|_s: &mut DesignInspectState, tx: &mut Tx| {
                        tx.focus(COMPOSER_INPUT_KEY, false);
                    })
                    .on_key(|s: &mut DesignInspectState, ev: &KeyEvent, tx: &mut Tx| {
                        if ev.key == Key::Escape && s.inspector.is_some() {
                            s.close_inspector(CloseReason::Plain);
                            apply_pending_focus(s, tx);
                            return true;
                        }
                        false
                    }),
            )
            .child(design_inspect_canvas_view(s, &p, &t, &m))
    }
    Harness::mount(state, view, (1000.0, 800.0), false)
}

fn mount_app_with(doc: DesignCanvas, composer: bool, design_live: bool) -> InspectHarness {
    let mut state = DesignInspectState::new("chat-1", "workspace-1", doc);
    state.design_live = design_live;
    let posted = Rc::new(RefCell::new(Vec::new()));
    let mut reg_ids = HashMap::new();
    let mut geoms = HashMap::new();
    let ids: Vec<(String, DesignFrameKind)> = state.doc.frames.iter().map(|f| (f.id.clone(), f.kind)).collect();
    for (id, kind) in ids {
        if matches!(kind, DesignFrameKind::App | DesignFrameKind::Component) {
            state.live.insert(id.clone());
            let (reg_id, geom) = register_default_probe(&state, &posted, &id, FrameProbeKind::App);
            reg_ids.insert(id.clone(), reg_id);
            geoms.insert(id, geom);
        } else if kind == DesignFrameKind::File {
            state.live.insert(id.clone());
            let (reg_id, geom) = register_default_probe(&state, &posted, &id, FrameProbeKind::File);
            reg_ids.insert(id.clone(), reg_id);
            geoms.insert(id, geom);
        }
    }
    let h = if composer {
        mount_state_with_composer(state)
    } else {
        fn view(s: &DesignInspectState, _: &mut Cx<DesignInspectState>) -> El {
            let p = Pal::fallback(Scheme::Light);
            let t = Type::at(14.0, 12.0);
            let m = Motion::new(true);
            design_inspect_canvas_view(s, &p, &t, &m)
        }
        Harness::mount(state, view, (1000.0, 800.0), false)
    };
    InspectHarness { h, posted, reg_ids, geoms }
}

fn mount_app() -> InspectHarness {
    mount_app_with(canvas_with(vec![app_frame()]), false, true)
}

fn inspector_dialog(h: &Harness<DesignInspectState>) -> Option<Node> {
    h.all_by_role("dialog").into_iter().find(|n| n.name().is_some_and(|name| name.starts_with("Inspector, ")))
}

fn status_text(h: &Harness<DesignInspectState>) -> String {
    h.all_by_role("status").into_iter().filter_map(|n| n.info.text).collect::<Vec<_>>().join(" | ")
}

fn button_pressed(h: &Harness<DesignInspectState>, key: &str) -> bool {
    let a11y = h.a11y();
    fn find(v: &serde_json::Value, key: &str) -> Option<bool> {
        if v.get("key").and_then(serde_json::Value::as_str) == Some(key) {
            let states = v.get("states").and_then(serde_json::Value::as_array);
            return Some(states.is_some_and(|s| s.iter().any(|x| x.as_str() == Some("checked"))));
        }
        for c in v.get("children").and_then(serde_json::Value::as_array).into_iter().flatten() {
            if let Some(found) = find(c, key) {
                return Some(found);
            }
        }
        None
    }
    find(&a11y, key).unwrap_or(false)
}

fn node_disabled(h: &Harness<DesignInspectState>, key: &str) -> bool {
    let a11y = h.a11y();
    fn find(v: &serde_json::Value, key: &str) -> Option<bool> {
        if v.get("key").and_then(serde_json::Value::as_str) == Some(key) {
            let states = v.get("states").and_then(serde_json::Value::as_array);
            return Some(states.is_some_and(|s| s.iter().any(|x| x.as_str() == Some("disabled"))));
        }
        for c in v.get("children").and_then(serde_json::Value::as_array).into_iter().flatten() {
            if let Some(found) = find(c, key) {
                return Some(found);
            }
        }
        None
    }
    find(&a11y, key).unwrap_or(false)
}

fn subtree_text(h: &Harness<DesignInspectState>, key: &str) -> String {
    let Some(node) = h.by_key(key) else {
        return String::new();
    };
    let root_path = node.info.path;
    let prefix = format!("{root_path}/");
    h.elements()
        .into_iter()
        .filter(|e| e.path == root_path || e.path.starts_with(&prefix))
        .filter_map(|e| e.text)
        .collect::<Vec<_>>()
        .join(" ")
}

fn latest_inspect_request_id(h: &InspectHarness, frame_id: &str) -> Option<String> {
    h.posted_for(frame_id).into_iter().rev().find_map(|cmd| match cmd {
        FrameCommand::Inspect(
            InspectCommand::InspectAt { request_id, .. }
            | InspectCommand::InspectRoot { request_id }
            | InspectCommand::InspectStep { request_id, .. },
        ) => Some(request_id),
        _ => None,
    })
}

fn latest_measure_request_id(h: &InspectHarness, frame_id: &str) -> Option<String> {
    h.posted_for(frame_id).into_iter().rev().find_map(|cmd| match cmd {
        FrameCommand::Inspect(InspectCommand::MeasureAt { request_id, .. }) => Some(request_id),
        _ => None,
    })
}

fn answer_latest_inspect(h: &mut InspectHarness, frame_id: &str, element: Option<DesignInspectedElement>) {
    let req_id = latest_inspect_request_id(h, frame_id).expect("inspect request");
    let page_key =
        h.state().probes.borrow().frame_probe(frame_id).map_or_else(|| "k1".to_owned(), |p| p.page_key.clone());
    h.update(|s, tx| {
        s.deliver_reply(
            frame_id,
            &page_key,
            FrameReply::Inspect(InspectReply::Inspected { request_id: req_id, element: element.map(Box::new) }),
        );
        apply_pending_focus(s, tx);
    });
}

fn resolve_all_sources_default(h: &mut InspectHarness) {
    let pending: Vec<(u64, String, Option<i64>)> =
        h.state().element_source_calls.iter().map(|c| (c.id, c.path.clone(), c.line)).collect();
    for (id, path, line) in pending {
        h.update(|s, _| {
            s.resolve_element_source(id, Some(ResolvedSource { path: format!("web/{path}"), line }));
        });
    }
}

fn resolve_all_captures_default(h: &mut InspectHarness) {
    let ids: Vec<u64> = h.state().capture_calls.iter().map(|c| c.id).collect();
    for id in ids {
        h.update(|s, _| s.resolve_capture(id, Some(PNG_DATA_URL)));
    }
}

fn click_and_inspect(h: &mut InspectHarness, frame_id: &str, x: f64, y: f64, element: DesignInspectedElement) {
    h.update(|s, tx| {
        let _ = s.on_node_click(frame_id, x, y, false);
        apply_pending_focus(s, tx);
    });
    answer_latest_inspect(h, frame_id, Some(element));
    resolve_all_sources_default(h);
}

fn point_uses(h: &Harness<DesignInspectState>) -> Vec<(String, String)> {
    h.state().point_used_calls.iter().map(|c| (c.chat_id.clone(), c.action.clone())).collect()
}

fn measure_labels(h: &Harness<DesignInspectState>) -> Vec<String> {
    let mut out: Vec<String> = h
        .elements()
        .into_iter()
        .filter(|e| e.key.as_deref().is_some_and(|k| k.starts_with("design-measure-label-")))
        .filter_map(|e| e.text)
        .collect();
    out.sort();
    out
}

fn design_md_default() -> DesignSystemReply {
    DesignSystemReply::Ok {
        app_root: ".".to_owned(),
        path: "DESIGN.md".to_owned(),
        hash: "h1".to_owned(),
        tokens: vec![
            DesignMdTokenWire {
                path: "colors.primary".to_owned(),
                kind: "color".to_owned(),
                value: "#1B1C1E".to_owned(),
                parts: None,
            },
            DesignMdTokenWire {
                path: "spacing.md".to_owned(),
                kind: "dimension".to_owned(),
                value: "16px".to_owned(),
                parts: None,
            },
        ],
    }
}

fn answer_tokens_and_scan(h: &mut InspectHarness, frame_id: &str, vars: Vec<AppCssVar>) {
    let page_key =
        h.state().probes.borrow().frame_probe(frame_id).map_or_else(|| "k1".to_owned(), |p| p.page_key.clone());
    let cmds = h.posted_for(frame_id);
    for cmd in cmds {
        match cmd {
            FrameCommand::App(AppBridgeCommand::TokensRead { request_id }) => {
                let vars_clone = vars.clone();
                let pk = page_key.clone();
                h.update(|s, _| {
                    s.deliver_reply(
                        frame_id,
                        &pk,
                        FrameReply::App(AppBridgeMessage::Tokens(AppTokensReply {
                            request_id,
                            root_font_size: 16.0,
                            vars: vars_clone,
                            truncated: false,
                        })),
                    );
                });
            }
            FrameCommand::App(AppBridgeCommand::Scan { request_id }) => {
                let pk = page_key.clone();
                h.update(|s, _| {
                    s.deliver_reply(
                        frame_id,
                        &pk,
                        FrameReply::App(AppBridgeMessage::Scanned(AppScanReply {
                            request_id,
                            groups: Vec::new(),
                            elements: 0,
                            truncated: false,
                        })),
                    );
                });
            }
            _ => {}
        }
    }
}

// ── The tool (1–29) ──

/// ts: X turns Inspect on and Comment off; C turns it back off, and V, H, a draw tool and a second Esc each leave it
#[test]
fn x_turns_inspect_on_and_other_tools_leave_it() {
    let mut h = mount_app();
    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("c");
    assert!(button_pressed(&h, TOOLBAR_COMMENT_KEY));
    h.press("x");
    assert!(button_pressed(&h, TOOLBAR_INSPECT_KEY));
    assert!(!button_pressed(&h, TOOLBAR_COMMENT_KEY), "Comment is off");
    assert!(!button_pressed(&h, TOOLBAR_SELECT_KEY), "while inspecting, Select doesn't show as pressed");
    h.press("c");
    assert!(!button_pressed(&h, TOOLBAR_INSPECT_KEY));
    assert!(button_pressed(&h, TOOLBAR_COMMENT_KEY));
    for key_chord in ["v", "h", "r", "Escape"] {
        h.press("x");
        assert!(button_pressed(&h, TOOLBAR_INSPECT_KEY), "on before {key_chord}");
        h.press(key_chord);
        assert!(!button_pressed(&h, TOOLBAR_INSPECT_KEY), "{key_chord} leaves Inspect");
        h.press("Escape");
    }
}

/// ts: flag off: no Inspect button, and X does nothing
#[test]
fn flag_off_hides_inspect_button_and_x_does_nothing() {
    let mut h = mount_app_with(canvas_with(vec![app_frame()]), false, false);
    assert!(h.by_role("button", "Inspect").is_none());
    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("x");
    h.update(|s, tx| {
        let _ = s.on_node_click("app-1", 300.0, 200.0, false);
        apply_pending_focus(s, tx);
    });
    assert!(inspector_dialog(&h).is_none());
}

/// ts: hover posts hover-at once a frame; a click opens the popover with the parsed values, the component and the resolved file:line
#[test]
fn hover_coalesces_per_frame_and_click_opens_popover_with_values_and_source() {
    let mut h = mount_app();
    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("x");

    h.update(|s, _| {
        s.on_node_mouse_move("app-1", 100.0, 100.0, false);
        s.on_node_mouse_move("app-1", 110.0, 100.0, false);
        s.flush_animation_frame();
    });
    let hovers: Vec<(f64, f64)> = h
        .posted_for("app-1")
        .into_iter()
        .filter_map(|cmd| match cmd {
            FrameCommand::App(AppBridgeCommand::HoverAt { x, y, .. }) => Some((x, y)),
            _ => None,
        })
        .collect();
    assert_eq!(hovers.len(), 1, "one hover-at per animation frame");
    assert_eq!(hovers[0], (110.0 * 1.28, 100.0 * 1.28), "in page pixels");

    click_and_inspect(&mut h, "app-1", 300.0, 200.0, raw_inspected());

    let at = h
        .posted_for("app-1")
        .into_iter()
        .find_map(|cmd| match cmd {
            FrameCommand::Inspect(InspectCommand::InspectAt { x, y, .. }) => Some((x, y)),
            _ => None,
        })
        .expect("inspect-at posted");
    assert_eq!(at, (300.0 * 1.28, 200.0 * 1.28));

    let dialog = inspector_dialog(&h).expect("inspector dialog");
    assert_eq!(dialog.name(), Some("Inspector, PriceCard"));
    assert!(h.by_role("button", "web/src/PriceCard.tsx:12").is_some());
    assert_eq!(h.state().element_source_calls.len(), 1);
    assert_eq!(h.state().element_source_calls[0].chat_id, "chat-1");
    assert_eq!(h.state().element_source_calls[0].frame_id, "app-1");
    assert_eq!(h.state().element_source_calls[0].path, "src/PriceCard.tsx");
    assert_eq!(h.state().element_source_calls[0].line, Some(12));

    let text = subtree_text(&h, INSPECT_POPOVER_KEY);
    for expected in [
        "320 × 200",
        "Inter",
        "16px · 600",
        "24px",
        "24 16 24 16",
        "flex",
        "12px normal",
        "center · space-between",
        "12px",
        "#1a1c1e",
        "#ffffff",
        "in Pricing › App",
    ] {
        assert!(text.contains(expected), "expected `{expected}` in `{text}`");
    }

    assert!(h.by_key(INSPECT_BREADCRUMB_KEY).is_some());
    let crumbs: Vec<String> =
        h.all_by_role("listitem").into_iter().filter_map(|n| n.name().map(str::to_owned)).collect();
    assert_eq!(crumbs, vec!["body", "div#root", "main#main", "section.card"]);
    assert!(status_text(&h).contains("Inspecting PriceCard"));
}

/// ts: an unresolved source shows the component and 'Source not found in the app's files.'
#[test]
fn unresolved_source_shows_component_and_not_found_message() {
    let mut h = mount_app();
    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("x");
    h.update(|s, tx| {
        let _ = s.on_node_click("app-1", 300.0, 200.0, false);
        apply_pending_focus(s, tx);
    });
    answer_latest_inspect(&mut h, "app-1", Some(raw_inspected()));
    let call_id = h.state().element_source_calls[0].id;
    h.update(|s, _| s.resolve_element_source(call_id, None));

    let dialog = inspector_dialog(&h).expect("inspector dialog");
    assert_eq!(dialog.name(), Some("Inspector, PriceCard"));
    let text = subtree_text(&h, INSPECT_POPOVER_KEY);
    assert!(text.contains("Source not found in the app's files."));
    assert!(!text.contains("src/PriceCard.tsx"), "a path main didn't resolve is never shown");
}

/// ts: the popover is a labelled dialog, focus lands on its element summary, Esc closes it and returns focus to the canvas, a second Esc leaves Inspect
#[test]
fn popover_focuses_summary_esc_returns_to_canvas_second_esc_leaves_inspect() {
    let mut h = mount_app();
    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("x");
    click_and_inspect(&mut h, "app-1", 300.0, 200.0, raw_inspected());

    assert!(inspector_dialog(&h).is_some());
    assert_eq!(h.focused().as_deref(), Some(INSPECT_SUMMARY_KEY));

    h.press("Escape");
    assert!(inspector_dialog(&h).is_none());
    assert_eq!(h.focused().as_deref(), Some(DESIGN_CANVAS_REGION_KEY), "focus is back on the canvas");
    assert!(button_pressed(&h, TOOLBAR_INSPECT_KEY), "Inspect stays on");

    h.press("Escape");
    assert!(!button_pressed(&h, TOOLBAR_INSPECT_KEY));
}

/// ts: arrow keys step from anywhere in the popover; at an end the button is aria-disabled, keeps focus and announces
#[test]
fn arrow_keys_step_and_disabled_end_keeps_focus_and_announces() {
    let mut h = mount_app();
    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("x");
    click_and_inspect(&mut h, "app-1", 300.0, 200.0, raw_inspected());

    h.focus(INSPECT_SUMMARY_KEY);
    h.press("ArrowUp");
    let steps: Vec<InspectStep> = h
        .posted_for("app-1")
        .into_iter()
        .filter_map(|c| match c {
            FrameCommand::Inspect(InspectCommand::InspectStep { step, .. }) => Some(step),
            _ => None,
        })
        .collect();
    assert_eq!(steps, vec![InspectStep::Parent]);

    // Fixture has next == false.
    let next_key = inspect_step_key(InspectStep::Next);
    let next_btn = h.by_role("button", "Next element").expect("Next element button");
    assert_eq!(next_btn.key(), next_key);
    assert!(node_disabled(&h, next_key));

    h.focus(next_key);
    assert_eq!(h.focused().as_deref(), Some(next_key), "focusable despite aria-disabled");
    h.press("ArrowRight");
    assert_eq!(h.focused().as_deref(), Some(next_key));
    assert!(status_text(&h).contains("No next element"));
    let total_steps = h
        .posted_for("app-1")
        .into_iter()
        .filter(|c| matches!(c, FrameCommand::Inspect(InspectCommand::InspectStep { .. })))
        .count();
    assert_eq!(total_steps, 1, "nothing was asked");
}

/// ts: select a frame, press X, press Enter: the selection survives X and Enter inspects its first element; Enter never enters a frame
#[test]
fn select_frame_press_x_press_enter_inspects_root_never_enters() {
    let mut h = mount_app();
    h.update(|s, tx| {
        let _ = s.on_node_click("app-1", 300.0, 200.0, false);
        apply_pending_focus(s, tx);
    });
    assert_eq!(h.state().selected_frame_id.as_deref(), Some("app-1"));

    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("x");
    assert_eq!(h.state().selected_frame_id.as_deref(), Some("app-1"), "X keeps the selection");

    h.press("Enter");
    assert!(
        h.posted_for("app-1")
            .into_iter()
            .any(|c| matches!(c, FrameCommand::Inspect(InspectCommand::InspectRoot { .. })))
    );
    answer_latest_inspect(&mut h, "app-1", Some(raw_inspected()));
    assert_eq!(inspector_dialog(&h).and_then(|d| d.name().map(str::to_owned)), Some("Inspector, PriceCard".to_owned()));
    assert!(h.state().iframe_is_inert("app-1"), "the frame wasn't entered");
}

/// ts: Enter on a frame that isn't live opens the not-live state; a stopped app's frame says Start the app
#[test]
fn enter_on_not_live_and_stopped_app_shows_appropriate_messages() {
    let mut far = app_frame();
    far.id = "app-far".to_owned();
    far.title = "Far".to_owned();
    far.x = 40_000.0;
    far.y = 40_000.0;
    let mut state = DesignInspectState::new("chat-1", "workspace-1", canvas_with(vec![far, app_frame()]));
    // Pricing is in the live set but has no probe (stopped app); Far is outside the live set.
    state.live.insert("app-1".to_owned());
    let mut h = mount_state(state);

    h.update(|s, _| s.selected_frame_id = Some("app-1".to_owned()));
    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("x");
    h.press("Enter");
    assert!(subtree_text(&h, INSPECT_POPOVER_KEY).contains("Start the app to inspect this frame."));

    h.press("Escape");
    assert!(inspector_dialog(&h).is_none());

    h.update(|s, tx| {
        let _ = s.on_node_click("app-far", 300.0, 200.0, false);
        apply_pending_focus(s, tx);
    });
    assert!(
        subtree_text(&h, INSPECT_POPOVER_KEY)
            .contains("This frame isn't live. Zoom in to 25% or more, or bring it into view.")
    );
}

/// ts: Ask Aiden adds one chip and announces; again announces Already in your message
#[test]
fn ask_aiden_adds_one_chip_and_duplicate_announces_already() {
    let mut h = mount_app();
    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("x");
    click_and_inspect(&mut h, "app-1", 300.0, 200.0, raw_inspected());

    h.click(INSPECT_ASK_KEY);
    resolve_all_captures_default(&mut h);
    assert!(status_text(&h).contains("Added PriceCard on /pricing to your message"));
    let peek = h.state().chips.peek("chat-1").expect("chips present");
    assert_eq!(peek.chips.len(), 1);
    match &peek.chips[0] {
        DesignChip::Element(el) => {
            assert_eq!(el.source.as_deref(), Some("web/src/PriceCard.tsx:12"));
            assert_eq!(el.route.as_deref(), Some("/pricing"));
            assert!(peek.crops.contains_key(&el.id), "with a picture of the element");
        }
        other => panic!("expected Element chip, got {other:?}"),
    }
    assert_eq!(h.state().capture_calls.len(), 1);
    assert!(inspector_dialog(&h).is_some(), "the popover stays open");

    h.click(INSPECT_ASK_KEY);
    assert!(status_text(&h).contains("Already in your message"));
    assert_eq!(h.state().chips.peek("chat-1").expect("chips").chips.len(), 1);
}

/// ts: ⇧-click adds a chip without opening the popover
#[test]
fn shift_click_adds_chip_without_opening_popover() {
    let mut h = mount_app();
    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("x");
    h.update(|s, tx| {
        let _ = s.on_node_click("app-1", 300.0, 200.0, true);
        apply_pending_focus(s, tx);
    });
    answer_latest_inspect(&mut h, "app-1", Some(raw_inspected()));
    resolve_all_captures_default(&mut h);

    assert_eq!(h.state().chips.peek("chat-1").map(|c| c.chips.len()), Some(1));
    assert!(inspector_dialog(&h).is_none());
    assert!(status_text(&h).contains("Added PriceCard on /pricing to your message"));
}

/// ts: ⇧-click whose page answers after design mode is confirmed off adds nothing, and says and counts nothing
#[test]
fn shift_click_reply_after_design_mode_off_adds_says_counts_nothing() {
    let mut h = mount_app();
    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("x");
    h.update(|s, _| {
        let _ = s.on_node_click("app-1", 300.0, 200.0, true);
    });
    assert!(latest_inspect_request_id(&h, "app-1").is_some(), "the page was asked");
    // Design mode confirmed off -> chips cleared (ticket generation bumped).
    h.update(|s, _| s.clear_chips());

    answer_latest_inspect(&mut h, "app-1", Some(raw_inspected()));
    assert!(h.state().chips.peek("chat-1").is_none());
    assert!(!status_text(&h).contains("to your message"));
    assert_eq!(point_uses(&h).iter().filter(|(_, a)| a == "ask").count(), 0);
}

/// ts: Copy reference writes the one-line reference
#[test]
fn copy_reference_writes_one_line_reference() {
    let mut h = mount_app();
    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("x");
    click_and_inspect(&mut h, "app-1", 300.0, 200.0, raw_inspected());

    h.click(INSPECT_COPY_REF_KEY);
    assert_eq!(
        h.state().clipboard,
        vec!["PriceCard · web/src/PriceCard.tsx:12 · #main > section:nth-of-type(2) · /pricing at 1280×800"]
    );
}

/// ts: the page reloads under the popover: the late reply is dropped and the popover closes, focus back on the canvas
#[test]
fn page_reload_under_popover_drops_reply_closes_and_returns_focus() {
    let mut h = mount_app();
    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("x");
    click_and_inspect(&mut h, "app-1", 300.0, 200.0, raw_inspected());

    h.focus(INSPECT_SUMMARY_KEY);
    h.press("ArrowUp");
    h.update(|s, tx| {
        s.deliver_event("app-1", FrameEvent::Ready { page_key: "k2".to_owned() });
        apply_pending_focus(s, tx);
    });
    assert!(inspector_dialog(&h).is_none());
    assert_eq!(h.focused().as_deref(), Some(DESIGN_CANVAS_REGION_KEY));
}

/// ts: the frame is removed while the popover is open: it closes without throwing
#[test]
fn frame_removed_while_popover_open_closes_cleanly() {
    let mut h = mount_app();
    h.update(|s, _| s.selected_frame_id = Some("app-1".to_owned()));
    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("x");
    click_and_inspect(&mut h, "app-1", 300.0, 200.0, raw_inspected());
    assert!(inspector_dialog(&h).is_some());

    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("Delete");
    assert!(inspector_dialog(&h).is_none());
}

/// ts: no reply in 2 s to a step: the popover stays on the current element, says 'The page didn't answer.' and Try again retries
#[test]
fn step_timeout_keeps_element_shows_error_and_try_again_retries() {
    let mut h = mount_app();
    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("x");
    click_and_inspect(&mut h, "app-1", 300.0, 200.0, raw_inspected());
    assert_eq!(inspector_dialog(&h).and_then(|d| d.name().map(str::to_owned)), Some("Inspector, PriceCard".to_owned()));

    h.click(inspect_step_key(InspectStep::Parent));
    h.update(|s, _| s.advance_ms(INSPECT_REPLY_TIMEOUT_MS + 100.0));

    assert!(subtree_text(&h, INSPECT_POPOVER_KEY).contains("The page didn't answer."));
    assert_eq!(
        inspector_dialog(&h).and_then(|d| d.name().map(str::to_owned)),
        Some("Inspector, PriceCard".to_owned()),
        "still on the element"
    );
    assert!(status_text(&h).contains("The page didn't answer."));

    h.click(INSPECT_RETRY_KEY);
    let mut next_el = raw_inspected();
    next_el.source = Some(DesignInspectSource {
        component: Some("PricingSection".to_owned()),
        owners: Vec::new(),
        path: None,
        line: None,
        base: None,
    });
    answer_latest_inspect(&mut h, "app-1", Some(next_el));
    assert_eq!(
        inspector_dialog(&h).and_then(|d| d.name().map(str::to_owned)),
        Some("Inspector, PricingSection".to_owned())
    );
    let step_count = h
        .posted_for("app-1")
        .into_iter()
        .filter(|c| matches!(c, FrameCommand::Inspect(InspectCommand::InspectStep { .. })))
        .count();
    assert_eq!(step_count, 2);
}

/// ts: no reply in 2 s to the first inspect: the heading names the frame, not 'Inspecting…', above the page didn't answer
#[test]
fn first_inspect_timeout_heading_names_frame_not_inspecting() {
    let mut h = mount_app();
    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("x");
    h.update(|s, tx| {
        let _ = s.on_node_click("app-1", 300.0, 200.0, false);
        apply_pending_focus(s, tx);
    });
    assert!(subtree_text(&h, INSPECT_POPOVER_KEY).contains("Inspecting…"), "while it waits");

    h.update(|s, _| s.advance_ms(INSPECT_REPLY_TIMEOUT_MS + 100.0));
    let heading = h.by_key(INSPECT_SUMMARY_KEY).expect("heading");
    assert_eq!(heading.name(), Some("Pricing"));
    assert!(subtree_text(&h, INSPECT_POPOVER_KEY).contains("The page didn't answer."));
}

/// ts: ⇧-click on empty page space says there's nothing to inspect; on a live frame's header it says nothing and adds nothing
#[test]
fn shift_click_on_empty_space_and_live_header() {
    let mut h = mount_app();
    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("x");

    h.update(|s, _| {
        let _ = s.on_node_click("app-1", 300.0, 200.0, true);
    });
    answer_latest_inspect(&mut h, "app-1", None);
    assert!(status_text(&h).contains("Nothing to inspect there."));
    assert!(!status_text(&h).contains("The page didn't answer."));

    let asked = h
        .posted_for("app-1")
        .into_iter()
        .filter(|c| matches!(c, FrameCommand::Inspect(InspectCommand::InspectAt { .. })))
        .count();

    // Above the page body (y = -6): the frame's header.
    h.update(|s, _| {
        let _ = s.on_node_click("app-1", 300.0, -6.0, true);
    });
    assert!(!status_text(&h).contains("Start the app"), "a live frame isn't called stopped");
    let asked_after = h
        .posted_for("app-1")
        .into_iter()
        .filter(|c| matches!(c, FrameCommand::Inspect(InspectCommand::InspectAt { .. })))
        .count();
    assert_eq!(asked_after, asked, "the page isn't asked");
    assert!(h.state().chips.peek("chat-1").is_none());
}

/// ts: hiding the canvas behind the Chat pane closes the inspector, its outline and its measure, so Esc in Chat isn't taken
#[test]
fn hiding_canvas_closes_inspector_outline_and_measure_keeping_inspect_on() {
    let mut h = mount_app();
    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("x");
    click_and_inspect(&mut h, "app-1", 300.0, 200.0, raw_inspected());
    assert!(h.by_key(INSPECT_OUTLINE_KEY).is_some());

    h.update(|s, _| s.set_hidden(true));
    assert!(inspector_dialog(&h).is_none());
    assert!(h.by_key(INSPECT_OUTLINE_KEY).is_none());

    h.update(|s, _| s.set_hidden(false));
    assert!(button_pressed(&h, TOOLBAR_INSPECT_KEY), "Inspect is still on when the canvas comes back");
    assert!(inspector_dialog(&h).is_none());
}

/// ts: the outline follows the element when the canvas moves without a pan or zoom: a window resize or the divider
#[test]
fn outline_follows_element_when_canvas_moves_without_pan_or_zoom() {
    let mut h = mount_app();
    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("x");
    click_and_inspect(&mut h, "app-1", 300.0, 200.0, raw_inspected());

    let before = h.state().placed_outline().expect("outline").left;
    h.shift_canvas_rect(BoxRect::from_xywh(100.0, 0.0, 1000.0, 800.0));
    let after = h.state().placed_outline().expect("outline").left;
    assert_eq!(after, before + 100.0);
}

/// ts: a source main couldn't name is asked again after a hot update, not served from the cache
#[test]
fn unresolved_source_is_asked_again_after_hmr() {
    let mut h = mount_app();
    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("x");
    h.update(|s, tx| {
        let _ = s.on_node_click("app-1", 300.0, 200.0, false);
        apply_pending_focus(s, tx);
    });
    answer_latest_inspect(&mut h, "app-1", Some(raw_inspected()));
    let first_id = h.state().element_source_calls[0].id;
    h.update(|s, _| s.resolve_element_source(first_id, None));
    assert!(subtree_text(&h, INSPECT_POPOVER_KEY).contains("Source not found in the app's files."));

    // HMR arrives, then inspect again -> main is asked a second time and now resolves it.
    h.update(|s, _| s.deliver_event("app-1", FrameEvent::Hmr));
    h.update(|s, tx| {
        let _ = s.on_node_click("app-1", 300.0, 200.0, false);
        apply_pending_focus(s, tx);
    });
    answer_latest_inspect(&mut h, "app-1", Some(raw_inspected()));
    assert_eq!(h.state().element_source_calls.len(), 2);
    let second_id = h.state().element_source_calls[1].id;
    h.update(|s, _| {
        s.resolve_element_source(
            second_id,
            Some(ResolvedSource { path: "web/src/PriceCard.tsx".to_owned(), line: Some(12) }),
        );
    });
    assert!(h.by_role("button", "web/src/PriceCard.tsx:12").is_some());
}

/// ts: the app stopping under an open inspector closes it, rather than outlining the whole frame
#[test]
fn app_stopping_under_open_inspector_closes_it_and_outline() {
    let mut h = mount_app();
    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("x");
    click_and_inspect(&mut h, "app-1", 300.0, 200.0, raw_inspected());
    assert_eq!(inspector_dialog(&h).and_then(|d| d.name().map(str::to_owned)), Some("Inspector, PriceCard".to_owned()));

    h.unregister_probe("app-1");
    assert!(inspector_dialog(&h).is_none());
    assert!(h.by_key(INSPECT_OUTLINE_KEY).is_none());
}

/// ts: the app stopping while the first inspect is still waiting closes it, rather than leaving a Try again that can't work
#[test]
fn app_stopping_while_first_inspect_waits_closes_it() {
    let mut h = mount_app();
    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("x");
    h.update(|s, tx| {
        let _ = s.on_node_click("app-1", 300.0, 200.0, false);
        apply_pending_focus(s, tx);
    });
    assert!(subtree_text(&h, INSPECT_POPOVER_KEY).contains("Inspecting…"), "waiting for the page");

    h.unregister_probe("app-1");
    assert!(inspector_dialog(&h).is_none());
}

/// ts: on a scrolled page the outline and popover anchor to the element, not the scroll offset; a scroll from before Inspect counts
#[test]
fn scrolled_page_anchors_outline_including_scroll_before_inspect() {
    let mut h = mount_app();
    // Scroll happened before Inspect turned on.
    h.update(|s, _| s.deliver_event("app-1", FrameEvent::Scroll { x: 0.0, y: 100.0 }));
    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("x");
    click_and_inspect(&mut h, "app-1", 300.0, 200.0, raw_inspected());

    // Document y 120 with scroll 100 => 20 page px => 20 * (800/800)? Wait:
    // TS measureAt1000x800 maps 1280x800 page at scale 1000/1280 = 0.78125 on both axes!
    // Let's match exact uniform scale (page_height = 800 * 1.28 = 1024 for 0.78125 y-scale):
    if let Some(geom) = h.geoms.get("app-1") {
        let mut g = geom.borrow_mut();
        g.page_width = 1280.0;
        g.page_height = Some(1024.0);
    }
    let outline = h.state().placed_outline().expect("outline");
    assert_eq!(outline.top, 15.625);
    assert_eq!(outline.left, 31.25);

    h.update(|s, _| s.deliver_event("app-1", FrameEvent::Scroll { x: 0.0, y: 0.0 }));
    let outline_top = h.state().placed_outline().expect("outline").top;
    assert_eq!(outline_top, 93.75);
}

/// ts: a page frame inspects through its own listener
#[test]
fn page_frame_inspects_through_its_own_listener() {
    let mut h = mount_app_with(canvas_with(vec![file_frame("page-1f", "Hero")]), false, true);
    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("x");

    let mut el = raw_inspected();
    el.tag = "h1".to_owned();
    el.source = Some(DesignInspectSource {
        component: None,
        owners: Vec::new(),
        path: Some("design/hero.html".to_owned()),
        line: Some(4),
        base: None,
    });
    h.update(|s, tx| {
        let _ = s.on_node_click("page-1f", 300.0, 200.0, false);
        apply_pending_focus(s, tx);
    });
    assert!(h.posted().iter().any(|p| p.frame_id == "page-1f" && p.kind == FrameProbeKind::File));
    answer_latest_inspect(&mut h, "page-1f", Some(el));
    let id = h.state().element_source_calls[0].id;
    h.update(|s, _| {
        s.resolve_element_source(id, Some(ResolvedSource { path: "design/hero.html".to_owned(), line: None }));
    });
    assert_eq!(inspector_dialog(&h).and_then(|d| d.name().map(str::to_owned)), Some("Inspector, h1".to_owned()));
    assert!(subtree_text(&h, INSPECT_POPOVER_KEY).contains("design/hero.html"));
}

/// ts: closing after the person moved focus to the composer leaves focus there
#[test]
fn closing_after_focus_moved_to_composer_leaves_focus_in_composer() {
    let mut h = mount_app_with(canvas_with(vec![app_frame()]), true, true);
    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("x");
    click_and_inspect(&mut h, "app-1", 300.0, 200.0, raw_inspected());

    h.click(COMPOSER_INPUT_KEY);
    assert_eq!(h.focused().as_deref(), Some(COMPOSER_INPUT_KEY));
    h.press("Escape");
    assert!(inspector_dialog(&h).is_none());
    assert_eq!(h.focused().as_deref(), Some(COMPOSER_INPUT_KEY));
}

/// ts: Comment in the inspector opens the comment box on this element, with focus in its textarea
#[test]
fn comment_in_inspector_opens_comment_box_focused_in_textarea() {
    let mut h = mount_app();
    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("x");
    click_and_inspect(&mut h, "app-1", 300.0, 200.0, raw_inspected());

    h.click(INSPECT_COMMENT_KEY);
    assert!(inspector_dialog(&h).is_none());
    assert!(button_pressed(&h, TOOLBAR_COMMENT_KEY));
    assert!(!button_pressed(&h, TOOLBAR_INSPECT_KEY));
    let dialog = h.by_role("dialog", "New comment").expect("New comment dialog");
    assert_eq!(dialog.key(), COMMENT_DIALOG_KEY);
    assert_eq!(h.focused().as_deref(), Some(COMMENT_TEXTAREA_KEY));
    assert!(subtree_text(&h, COMMENT_DIALOG_KEY).contains("Pricing › section"));
}

/// ts: clicking a toolbar button while the popover is open leaves focus on that button
#[test]
fn clicking_toolbar_button_while_popover_open_leaves_focus_on_button() {
    let mut h = mount_app();
    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("x");
    click_and_inspect(&mut h, "app-1", 300.0, 200.0, raw_inspected());
    assert!(inspector_dialog(&h).is_some());

    h.click(TOOLBAR_SELECT_KEY);
    assert!(inspector_dialog(&h).is_none());
    assert_eq!(h.focused().as_deref(), Some(TOOLBAR_SELECT_KEY));
}

/// ts: frames can't be dragged while inspecting, and can again after
#[test]
fn frames_not_draggable_while_inspecting_and_draggable_after() {
    let mut h = mount_app();
    assert!(h.state().frames_draggable(), "draggable with Select");
    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("x");
    assert!(!h.state().frames_draggable(), "not while inspecting");
    h.press("v");
    assert!(h.state().frames_draggable());
}

/// ts: Comment from the inspector on a phone-width app frame places the pin on the element, with its resolved source
#[test]
fn comment_from_inspector_on_phone_frame_places_pin_with_source() {
    let mut phone = app_frame();
    phone.viewport = Some(AppViewport { width: 390, height: 844 });
    phone.w = 195.0;
    phone.h = 458.0;
    let mut h = mount_app_with(canvas_with(vec![phone.clone()]), false, true);
    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("x");

    let mut el = raw_inspected();
    el.rect = DesignRect { x: 20.0, y: 600.0, w: 350.0, h: 40.0 };
    click_and_inspect(&mut h, "app-1", 100.0, 100.0, el);

    h.click(INSPECT_COMMENT_KEY);
    assert!(h.by_role("dialog", "New comment").is_some());
    h.update(|s, _| s.set_comment_draft_note("Tighter"));
    h.click(COMMENT_SAVE_KEY);

    let saved = h.state().doc.comments.last().expect("saved comment");
    // Element's top centre (195, 600) at scale 0.5, below 36-unit header => (97.5, 336.0).
    assert_eq!((saved.x, saved.y), (97.5, 336.0));
    assert!(saved.x >= 0.0 && saved.x <= phone.w && saved.y >= 0.0 && saved.y <= phone.h);
    let anchor = saved.anchor.as_ref().expect("comment anchor");
    assert_eq!(anchor.source_path.as_deref(), Some("web/src/PriceCard.tsx:12"));
    assert_eq!(anchor.selector, "#main > section:nth-of-type(2)");
}

// ── design_point_used (30–34) ──

/// ts: three clicks in one Inspect activation send one inspect; the next activation sends another
#[test]
fn three_clicks_in_one_activation_send_one_inspect_next_activation_sends_another() {
    let mut h = mount_app();
    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("x");
    for _ in 0..3 {
        click_and_inspect(&mut h, "app-1", 300.0, 200.0, raw_inspected());
    }
    assert_eq!(point_uses(&h), vec![("chat-1".to_owned(), "inspect".to_owned())]);

    h.press("Escape");
    assert!(inspector_dialog(&h).is_none());
    h.press("Escape");
    assert!(!button_pressed(&h, TOOLBAR_INSPECT_KEY));

    h.press("x");
    assert_eq!(point_uses(&h), vec![("chat-1".to_owned(), "inspect".to_owned())], "turning it on is not a use");
    click_and_inspect(&mut h, "app-1", 300.0, 200.0, raw_inspected());
    assert_eq!(
        point_uses(&h),
        vec![("chat-1".to_owned(), "inspect".to_owned()), ("chat-1".to_owned(), "inspect".to_owned())]
    );
}

fn fill_eight_other_chips(h: &mut Harness<DesignInspectState>) {
    h.update(|s, _| {
        s.chips.clear("chat-1");
        for i in 0..8 {
            let chip = DesignChip::Element(DesignElementChip {
                id: format!("c{i}"),
                frame_id: "app-1".to_owned(),
                frame_title: "Pricing".to_owned(),
                frame_kind: ChipFrameKind::App,
                route: Some("/pricing".to_owned()),
                component_file: None,
                export_name: None,
                file: None,
                viewport: None,
                design_width: None,
                look: DesignColorScheme::Light,
                component: None,
                owners: Vec::new(),
                source: None,
                selector: format!("#other-{i}"),
                tag: "div".to_owned(),
                text: String::new(),
            });
            let _ = s.chips.add("chat-1", "workspace-1", chip, None, None);
        }
    });
}

/// ts: each added chip sends ask; an already or full answer doesn't
#[test]
fn each_added_chip_sends_ask_already_or_full_does_not() {
    let mut h = mount_app();
    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("x");
    click_and_inspect(&mut h, "app-1", 300.0, 200.0, raw_inspected());

    h.click(INSPECT_ASK_KEY);
    resolve_all_captures_default(&mut h);
    assert!(status_text(&h).contains("to your message"));

    h.click(INSPECT_ASK_KEY);
    assert!(status_text(&h).contains("Already in your message"));
    assert_eq!(point_uses(&h).iter().filter(|(_, a)| a == "ask").count(), 1);

    fill_eight_other_chips(&mut h);
    h.click(INSPECT_ASK_KEY);
    assert!(status_text(&h).contains("already has 8 elements"));
    assert_eq!(point_uses(&h).iter().filter(|(_, a)| a == "ask").count(), 1);
}

/// ts: a duplicate or a 9th element is refused before any picture is taken, and the 9th says so in a toast
#[test]
fn duplicate_or_ninth_element_refused_before_capture_and_ninth_shows_toast() {
    let mut h = mount_app();
    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("x");
    click_and_inspect(&mut h, "app-1", 300.0, 200.0, raw_inspected());

    h.click(INSPECT_ASK_KEY);
    resolve_all_captures_default(&mut h);
    assert_eq!(h.state().capture_calls.len(), 1);

    h.click(INSPECT_ASK_KEY);
    assert!(status_text(&h).contains("Already in your message"));
    assert_eq!(h.state().capture_calls.len(), 1, "the duplicate took no picture");

    fill_eight_other_chips(&mut h);
    h.click(INSPECT_ASK_KEY);
    let toast_visible = h
        .elements()
        .into_iter()
        .any(|e| e.text.as_deref() == Some("Your message already has 8 elements. Remove one to add another."));
    assert!(toast_visible, "a toast a sighted person sees");
    assert_eq!(h.state().capture_calls.len(), 1, "the 9th took no picture");
}

/// ts: design mode going off while Ask Aiden takes its picture: no chip comes back, and nothing is said or counted
#[test]
fn design_mode_off_during_ask_aiden_capture_discards_silently() {
    let mut h = mount_app();
    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("x");
    click_and_inspect(&mut h, "app-1", 300.0, 200.0, raw_inspected());

    h.click(INSPECT_ASK_KEY);
    assert_eq!(h.state().capture_calls.len(), 1, "the picture is being taken");
    let capture_id = h.state().capture_calls[0].id;

    // Design mode turns off while capture is in flight.
    h.update(|s, _| s.clear_chips());
    h.update(|s, _| s.resolve_capture(capture_id, Some(PNG_DATA_URL)));

    assert!(h.state().chips.peek("chat-1").is_none());
    assert!(!status_text(&h).contains("to your message"));
    assert_eq!(point_uses(&h).iter().filter(|(_, a)| a == "ask").count(), 0);
}

/// ts: a comment saved from the inspector's Comment sends comment; a cancelled draft or one from the C tool doesn't
#[test]
fn comment_saved_from_inspector_sends_comment_cancelled_or_c_tool_does_not() {
    let mut h = mount_app();
    let comments_count = |h: &Harness<DesignInspectState>| point_uses(h).iter().filter(|(_, a)| a == "comment").count();

    // Cancelled inspector comment.
    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("x");
    click_and_inspect(&mut h, "app-1", 300.0, 200.0, raw_inspected());
    h.click(INSPECT_COMMENT_KEY);
    assert!(h.by_role("dialog", "New comment").is_some());
    h.focus(COMMENT_TEXTAREA_KEY);
    h.press("Escape");
    assert!(h.by_role("dialog", "New comment").is_none());
    assert_eq!(comments_count(&h), 0);

    // Saved inspector comment.
    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("x");
    click_and_inspect(&mut h, "app-1", 300.0, 200.0, raw_inspected());
    h.click(INSPECT_COMMENT_KEY);
    h.update(|s, _| s.set_comment_draft_note("Tighter"));
    h.click(COMMENT_SAVE_KEY);
    assert_eq!(comments_count(&h), 1);

    // C tool's own draft.
    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("Escape");
    h.press("c");
    h.update(|s, tx| {
        let _ = s.on_node_click("app-1", 200.0, 300.0, false);
        apply_pending_focus(s, tx);
    });
    assert!(h.by_role("dialog", "New comment").is_some());
    h.update(|s, _| s.set_comment_draft_note("Bigger"));
    h.click(COMMENT_SAVE_KEY);
    assert!(h.by_role("dialog", "New comment").is_none());
    assert_eq!(comments_count(&h), 1);
}

// ── Measure (S121) (35–46) ──

fn open_for_measure_with(doc: DesignCanvas, composer: bool) -> InspectHarness {
    let mut h = mount_app_with(doc, composer, true);
    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("x");
    click_and_inspect(&mut h, "app-1", 300.0, 200.0, raw_inspected());
    assert_eq!(h.focused().as_deref(), Some(INSPECT_SUMMARY_KEY));
    h
}

fn open_for_measure() -> InspectHarness {
    open_for_measure_with(canvas_with(vec![app_frame()]), false)
}

fn send_alt_down(h: &mut InspectHarness, input: WindowKeyInput) -> bool {
    let mut prevented = false;
    h.update(|s, _| {
        prevented = s.on_window_keydown("Alt", WindowKeyInput { alt: true, ..input });
    });
    prevented
}

fn send_alt_up(h: &mut InspectHarness, input: WindowKeyInput) -> bool {
    let mut prevented = false;
    h.update(|s, _| {
        prevented = s.on_window_keyup("Alt", input);
    });
    prevented
}

fn move_and_answer_measure(
    h: &mut InspectHarness,
    frame_id: &str,
    x: f64,
    y: f64,
    target: Option<DesignRect>,
    contains: bool,
) {
    let before = h
        .posted_for(frame_id)
        .into_iter()
        .filter(|c| matches!(c, FrameCommand::Inspect(InspectCommand::MeasureAt { .. })))
        .count();
    h.update(|s, _| {
        s.on_node_mouse_move(frame_id, x, y, true);
        s.flush_animation_frame();
    });
    let after = h
        .posted_for(frame_id)
        .into_iter()
        .filter(|c| matches!(c, FrameCommand::Inspect(InspectCommand::MeasureAt { .. })))
        .count();
    if after > before {
        let req_id = latest_measure_request_id(h, frame_id).expect("measure request");
        let element = target.map(|_| DesignElementBrief {
            selector: "#main > section:nth-of-type(3)".to_owned(),
            tag: "section".to_owned(),
            text: "Team plan".to_owned(),
        });
        h.update(|s, _| {
            s.deliver_reply(
                frame_id,
                "k1",
                FrameReply::Inspect(InspectReply::Measured { request_id: req_id, target, contains, element }),
            );
        });
    }
}

/// ts: holding ⌥ over a sibling draws the horizontal and vertical gaps in page pixels
#[test]
fn holding_alt_over_sibling_draws_gaps_in_page_pixels() {
    let mut h = open_for_measure();
    assert!(send_alt_down(&mut h, WindowKeyInput::default()), "the bare Alt is default-prevented");
    move_and_answer_measure(
        &mut h,
        "app-1",
        400.0,
        300.0,
        Some(DesignRect { x: 410.0, y: 350.0, w: 100.0, h: 100.0 }),
        false,
    );
    let sent: Vec<(f64, f64)> = h
        .posted_for("app-1")
        .into_iter()
        .filter_map(|c| match c {
            FrameCommand::Inspect(InspectCommand::MeasureAt { x, y, .. }) => Some((x, y)),
            _ => None,
        })
        .collect();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0], (400.0 * 1.28, 300.0 * 1.28));
    assert_eq!(measure_labels(&h), vec!["30", "50"]);
    assert!(h.by_key(INSPECT_MEASURE_OVERLAY_KEY).is_some());

    // I-2: rendered measure badge must be centered on its segment midpoint within 1 px.
    let placed = h.state().placed_measure().expect("placed measure");
    assert!(!placed.segments.is_empty());
    for (index, seg) in placed.segments.iter().enumerate() {
        let label_rect = h.by_key(&format!("design-measure-label-{index}")).expect("measure badge").info.rect;
        let mid_x = if seg.vertical { seg.x as f32 + 0.5 } else { seg.x as f32 + (seg.length as f32) * 0.5 };
        let mid_y = if seg.vertical { seg.y as f32 + (seg.length as f32) * 0.5 } else { seg.y as f32 + 0.5 };
        let badge_cx = label_rect[0] + label_rect[2] * 0.5;
        let badge_cy = label_rect[1] + label_rect[3] * 0.5;
        assert!(
            (badge_cx - mid_x).abs() <= 1.0 && (badge_cy - mid_y).abs() <= 1.0,
            "measure badge {index} center ({badge_cx}, {badge_cy}) should match segment midpoint ({mid_x}, {mid_y}); label rect {label_rect:?}"
        );
    }
}

/// ts: a target panned past the canvas's edge is drawn only inside the canvas, never over the Chat pane
#[test]
fn target_past_canvas_edge_is_clipped_inside_canvas() {
    let mut h = open_for_measure();
    assert!(send_alt_down(&mut h, WindowKeyInput::default()));
    move_and_answer_measure(
        &mut h,
        "app-1",
        400.0,
        300.0,
        Some(DesignRect { x: -400.0, y: 350.0, w: 200.0, h: 100.0 }),
        false,
    );
    assert!(!measure_labels(&h).is_empty());
    let placed = h.state().placed_measure().expect("placed measure");
    assert!(!placed.segments.is_empty());
    if let Some(tint) = placed.tint {
        assert!(tint.left >= 0.0 && tint.top >= 0.0 && tint.right <= 1000.0 && tint.bottom <= 800.0);
    }
    for seg in &placed.segments {
        let right = segment_x2(*seg);
        let bottom = segment_y2(*seg);
        assert!(
            seg.x >= 0.0 && seg.y >= 0.0 && right <= 1000.0 && bottom <= 800.0,
            "segment inside canvas: {},{} -> {},{}",
            seg.x,
            seg.y,
            right,
            bottom
        );
    }
}

/// ts: over the parent it draws four edge distances
#[test]
fn alt_over_parent_draws_four_edge_distances() {
    let mut h = open_for_measure();
    assert!(send_alt_down(&mut h, WindowKeyInput::default()));
    move_and_answer_measure(
        &mut h,
        "app-1",
        400.0,
        300.0,
        Some(DesignRect { x: 16.0, y: 96.0, w: 368.0, h: 260.0 }),
        true,
    );
    assert_eq!(measure_labels(&h), vec!["24", "24", "24", "36"]);
}

/// ts: releasing ⌥, leaving the frame or closing the popover clears it
#[test]
fn releasing_alt_leaving_frame_or_closing_popover_clears_measure() {
    let mut h = open_for_measure();
    let target = Some(DesignRect { x: 410.0, y: 350.0, w: 100.0, h: 100.0 });

    assert!(send_alt_down(&mut h, WindowKeyInput::default()));
    move_and_answer_measure(&mut h, "app-1", 400.0, 300.0, target, false);
    assert!(h.by_key(INSPECT_MEASURE_OVERLAY_KEY).is_some());
    assert!(send_alt_up(&mut h, WindowKeyInput::default()), "the bare Alt keyup is default-prevented too");
    assert!(h.by_key(INSPECT_MEASURE_OVERLAY_KEY).is_none(), "released");

    assert!(send_alt_down(&mut h, WindowKeyInput::default()));
    move_and_answer_measure(&mut h, "app-1", 400.0, 300.0, target, false);
    assert!(h.by_key(INSPECT_MEASURE_OVERLAY_KEY).is_some());
    h.update(|s, _| s.on_node_mouse_leave());
    assert!(h.by_key(INSPECT_MEASURE_OVERLAY_KEY).is_none(), "left the frame");

    assert!(send_alt_down(&mut h, WindowKeyInput::default()));
    move_and_answer_measure(&mut h, "app-1", 400.0, 300.0, target, false);
    assert!(h.by_key(INSPECT_MEASURE_OVERLAY_KEY).is_some());
    h.press("Escape");
    assert!(inspector_dialog(&h).is_none());
    assert!(h.by_key(INSPECT_MEASURE_OVERLAY_KEY).is_none(), "closed");
}

/// ts: over another frame nothing is drawn and nothing is posted to it
#[test]
fn alt_over_another_frame_draws_and_posts_nothing() {
    let mut hero = file_frame("page-2", "Hero");
    hero.x = 700.0;
    hero.w = 280.0;
    hero.h = 200.0;
    let mut h = open_for_measure_with(canvas_with(vec![app_frame(), hero]), false);
    assert!(send_alt_down(&mut h, WindowKeyInput::default()));
    move_and_answer_measure(
        &mut h,
        "page-2",
        800.0,
        100.0,
        Some(DesignRect { x: 410.0, y: 350.0, w: 100.0, h: 100.0 }),
        false,
    );
    let hero_measures = h
        .posted_for("page-2")
        .into_iter()
        .filter(|c| matches!(c, FrameCommand::Inspect(InspectCommand::MeasureAt { .. })))
        .count();
    let app_measures = h
        .posted_for("app-1")
        .into_iter()
        .filter(|c| matches!(c, FrameCommand::Inspect(InspectCommand::MeasureAt { .. })))
        .count();
    assert_eq!(hero_measures, 0);
    assert_eq!(app_measures, 0);
    assert!(h.by_key(INSPECT_MEASURE_OVERLAY_KEY).is_none());
}

/// ts: the popover's To parent row reads the four numbers with px; an overflowing child shows a minus; body has no row
#[test]
fn to_parent_row_shows_four_numbers_overflow_minus_and_none_for_body() {
    let mut h = open_for_measure();
    let to_parent_key = inspect_row_value_key("To parent");
    assert_eq!(subtree_text(&h, &to_parent_key), "top 24 px, right 24 px, bottom 24 px, left 24 px");

    h.click(inspect_step_key(InspectStep::Child));
    let mut overflowing = raw_inspected();
    overflowing.rect = DesignRect { x: 0.0, y: 120.0, w: 400.0, h: 200.0 };
    answer_latest_inspect(&mut h, "app-1", Some(overflowing));
    assert_eq!(subtree_text(&h, &to_parent_key), "top 24 px, right \u{2212}16 px, bottom 24 px, left \u{2212}16 px");

    h.click(inspect_step_key(InspectStep::Parent));
    let mut body = raw_inspected();
    body.tag = "body".to_owned();
    body.parent_rect = None;
    body.source = None;
    answer_latest_inspect(&mut h, "app-1", Some(body));
    assert_eq!(inspector_dialog(&h).and_then(|d| d.name().map(str::to_owned)), Some("Inspector, body".to_owned()));
    assert!(h.by_key(&to_parent_key).is_none());
    let step_count = h
        .posted_for("app-1")
        .into_iter()
        .filter(|c| matches!(c, FrameCommand::Inspect(InspectCommand::InspectStep { .. })))
        .count();
    assert_eq!(step_count, 2);
}

/// ts: bare Alt on window is default-prevented only while the popover is open: not before, not after it closes, Inspect turns off or the canvas unmounts
#[test]
fn bare_alt_default_prevented_only_while_popover_open() {
    let mut h = open_for_measure();
    assert!(send_alt_down(&mut h, WindowKeyInput::default()));
    assert!(send_alt_up(&mut h, WindowKeyInput::default()));

    h.press("Escape");
    assert!(inspector_dialog(&h).is_none());
    assert!(!send_alt_down(&mut h, WindowKeyInput::default()), "closed");
    assert!(!send_alt_up(&mut h, WindowKeyInput::default()));

    click_and_inspect(&mut h, "app-1", 300.0, 200.0, raw_inspected());
    assert!(send_alt_down(&mut h, WindowKeyInput::default()), "open again");

    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("v");
    assert!(!button_pressed(&h, TOOLBAR_INSPECT_KEY));
    assert!(!send_alt_down(&mut h, WindowKeyInput::default()), "Inspect is off");

    h.press("x");
    click_and_inspect(&mut h, "app-1", 300.0, 200.0, raw_inspected());
    assert!(send_alt_down(&mut h, WindowKeyInput::default()));

    // Simulating unmount / hidden cleanup:
    h.update(|s, _| s.set_hidden(true));
    assert!(!send_alt_down(&mut h, WindowKeyInput::default()), "unmounted/hidden");
}

/// ts: a bare Alt from the composer textarea is neither default-prevented nor tracked
#[test]
fn bare_alt_from_composer_textarea_ignored() {
    let mut h = open_for_measure_with(canvas_with(vec![app_frame()]), true);
    let editable = WindowKeyInput { editable_target: true, ..WindowKeyInput::default() };
    assert!(!send_alt_down(&mut h, editable));
    move_and_answer_measure(
        &mut h,
        "app-1",
        400.0,
        300.0,
        Some(DesignRect { x: 410.0, y: 350.0, w: 100.0, h: 100.0 }),
        false,
    );
    let measures = h
        .posted_for("app-1")
        .into_iter()
        .filter(|c| matches!(c, FrameCommand::Inspect(InspectCommand::MeasureAt { .. })))
        .count();
    assert_eq!(measures, 0);
    assert!(!send_alt_up(&mut h, editable));
}

/// ts: with the canvas inert behind the stacked Chat pane, a bare Alt is neither default-prevented nor tracked
#[test]
fn bare_alt_with_canvas_inert_ignored() {
    let mut h = open_for_measure();
    h.update(|s, _| s.canvas_inert = true);
    assert!(!send_alt_down(&mut h, WindowKeyInput::default()));
    move_and_answer_measure(
        &mut h,
        "app-1",
        400.0,
        300.0,
        Some(DesignRect { x: 410.0, y: 350.0, w: 100.0, h: 100.0 }),
        false,
    );
    let measures = h
        .posted_for("app-1")
        .into_iter()
        .filter(|c| matches!(c, FrameCommand::Inspect(InspectCommand::MeasureAt { .. })))
        .count();
    assert_eq!(measures, 0);
}

/// ts: with a dialog or menu open, Alt does nothing to measure
#[test]
fn alt_with_modal_or_menu_layer_open_does_nothing() {
    let mut h = open_for_measure();
    for kind in [LayerKind::Modal, LayerKind::Menu] {
        let mut layer_id = None;
        h.update(|s, _| layer_id = Some(s.layers.open(kind, None, false)));
        assert!(!send_alt_down(&mut h, WindowKeyInput::default()));
        move_and_answer_measure(
            &mut h,
            "app-1",
            400.0,
            300.0,
            Some(DesignRect { x: 410.0, y: 350.0, w: 100.0, h: 100.0 }),
            false,
        );
        let measures = h
            .posted_for("app-1")
            .into_iter()
            .filter(|c| matches!(c, FrameCommand::Inspect(InspectCommand::MeasureAt { .. })))
            .count();
        assert_eq!(measures, 0);
        if let Some(id) = layer_id {
            h.update(|s, _| s.layers.close(id));
        }
    }
}

/// ts: Alt with Ctrl, Meta or Shift held isn't default-prevented
#[test]
fn alt_with_other_modifiers_not_default_prevented() {
    let mut h = open_for_measure();
    for input in [
        WindowKeyInput { ctrl: true, ..WindowKeyInput::default() },
        WindowKeyInput { meta: true, ..WindowKeyInput::default() },
        WindowKeyInput { shift: true, ..WindowKeyInput::default() },
    ] {
        assert!(!send_alt_down(&mut h, input));
        assert!(!send_alt_up(&mut h, input));
    }
}

/// ts: ⌥ never sticks: a window blur, or a keyup a guard skipped, clears it
#[test]
fn alt_never_sticks_on_blur_or_guarded_keyup() {
    let mut h = open_for_measure();
    let target = Some(DesignRect { x: 410.0, y: 350.0, w: 100.0, h: 100.0 });

    assert!(send_alt_down(&mut h, WindowKeyInput::default()));
    h.update(|s, _| s.on_window_blur());
    move_and_answer_measure(&mut h, "app-1", 400.0, 300.0, target, false);
    assert_eq!(
        h.posted_for("app-1")
            .into_iter()
            .filter(|c| matches!(c, FrameCommand::Inspect(InspectCommand::MeasureAt { .. })))
            .count(),
        0,
        "blur"
    );

    // Menu opens while Alt is held: keyup isn't prevented, yet still clears Alt.
    assert!(send_alt_down(&mut h, WindowKeyInput::default()));
    let mut menu_id = None;
    h.update(|s, _| menu_id = Some(s.layers.open(LayerKind::Menu, None, false)));
    assert!(!send_alt_up(&mut h, WindowKeyInput::default()));
    if let Some(id) = menu_id {
        h.update(|s, _| s.layers.close(id));
    }
    move_and_answer_measure(&mut h, "app-1", 400.0, 300.0, target, false);
    assert_eq!(
        h.posted_for("app-1")
            .into_iter()
            .filter(|c| matches!(c, FrameCommand::Inspect(InspectCommand::MeasureAt { .. })))
            .count(),
        0,
        "released under a menu"
    );
    assert!(inspector_dialog(&h).is_some(), "the popover stayed open throughout");
}

// ── Phase 4b: Edit text on a live app frame (47–52) ──

fn editable_element() -> DesignInspectedElement {
    let mut el = raw_inspected();
    el.editable = Some(true);
    el.tag = "p".to_owned();
    el.text = "Ship faster".to_owned();
    el.selector = "#tagline".to_owned();
    el
}

fn inspect_editable(composer: bool) -> InspectHarness {
    let mut h = mount_app_with(canvas_with(vec![app_frame()]), composer, true);
    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("x");
    click_and_inspect(&mut h, "app-1", 300.0, 200.0, editable_element());
    h
}

fn start_edit_text_and_confirm_start(h: &mut InspectHarness) -> String {
    h.click(INSPECT_EDIT_TEXT_KEY);
    let req_id = h
        .posted_for("app-1")
        .into_iter()
        .rev()
        .find_map(|c| match c {
            FrameCommand::App(AppBridgeCommand::EditBegin { request_id }) => Some(request_id),
            _ => None,
        })
        .expect("edit-begin posted");
    let req_clone = req_id.clone();
    h.update(|s, _| {
        s.deliver_event(
            "app-1",
            FrameEvent::EditStart {
                page_key: "k1".to_owned(),
                message: FrameEditStart {
                    request_id: req_clone,
                    element: DesignPageElement {
                        selector: "#tagline".to_owned(),
                        text: "Ship faster".to_owned(),
                        tag: "p".to_owned(),
                        rect: DesignRect { x: 0.0, y: 0.0, w: 100.0, h: 20.0 },
                        source_path: None,
                        comment_id: None,
                        html: None,
                    },
                },
            },
        );
    });
    req_id
}

/// ts: 4b: Edit text shows only for an editable element on an app frame; a non-editable one and an editable heading on a file frame show none
#[test]
fn edit_text_shows_only_for_editable_element_on_app_frame() {
    let mut h = inspect_editable(false);
    assert!(h.by_role("button", "Edit text").is_some());

    h.press("ArrowUp");
    answer_latest_inspect(&mut h, "app-1", Some(raw_inspected()));
    assert!(h.by_role("button", "Edit text").is_none());

    // Editable heading on a file frame shows no Edit text.
    let mut fh = mount_app_with(canvas_with(vec![file_frame("page-1f", "Hero")]), false, true);
    fh.focus(DESIGN_CANVAS_REGION_KEY);
    fh.press("x");
    let mut h1 = raw_inspected();
    h1.tag = "h1".to_owned();
    h1.editable = Some(true);
    h1.source = None;
    click_and_inspect(&mut fh, "page-1f", 300.0, 200.0, h1);
    assert_eq!(inspector_dialog(&fh).and_then(|d| d.name().map(str::to_owned)), Some("Inspector, h1".to_owned()));
    assert!(fh.by_role("button", "Edit text").is_none());
}

/// ts: 4b: Edit text closes the popover, turns Inspect off, enters the frame and posts edit-begin once the iframe isn't inert, with no inspect-clear and no canvas refocus
#[test]
fn edit_text_closes_popover_turns_inspect_off_enters_frame_posts_edit_begin() {
    let mut h = inspect_editable(false);
    let clears_before = h
        .posted_for("app-1")
        .into_iter()
        .filter(|c| matches!(c, FrameCommand::Inspect(InspectCommand::InspectClear)))
        .count();

    let _req_id = start_edit_text_and_confirm_start(&mut h);
    assert!(inspector_dialog(&h).is_none());
    assert!(!button_pressed(&h, TOOLBAR_INSPECT_KEY));
    assert!(!h.state().iframe_is_inert("app-1"), "edit-begin waits for the entered frame");
    let clears_after = h
        .posted_for("app-1")
        .into_iter()
        .filter(|c| matches!(c, FrameCommand::Inspect(InspectCommand::InspectClear)))
        .count();
    assert_eq!(clears_after, clears_before, "the page keeps its selection");
    assert_eq!(
        h.focused().as_deref(),
        Some(frame_iframe_key("app-1").as_str()),
        "the frame has the keyboard, not the canvas"
    );
}

/// ts: 4b: a plain edit-end adds a text-edit chip with its changes, leaves the frame, focuses the canvas and announces
#[test]
fn plain_edit_end_adds_text_edit_chip_leaves_frame_focuses_canvas_and_announces() {
    let mut h = inspect_editable(false);
    let request_id = start_edit_text_and_confirm_start(&mut h);

    h.update(|s, tx| {
        s.deliver_event(
            "app-1",
            FrameEvent::EditEnd {
                page_key: "k1".to_owned(),
                message: FrameEditEnd {
                    request_id,
                    cancelled: false,
                    plain: true,
                    changes: vec![DesignTextChange {
                        before: "Ship faster".to_owned(),
                        after: "Ship sooner".to_owned(),
                    }],
                    text: None,
                    element: Some(DesignPageElement {
                        selector: "#forged".to_owned(),
                        text: "Forged".to_owned(),
                        tag: "h1".to_owned(),
                        rect: DesignRect { x: 0.0, y: 0.0, w: 1.0, h: 1.0 },
                        source_path: None,
                        comment_id: None,
                        html: None,
                    }),
                },
            },
        );
        apply_pending_focus(s, tx);
    });
    resolve_all_captures_default(&mut h);

    assert!(status_text(&h).contains("Added a text change to your message"));
    let peek = h.state().chips.peek("chat-1").expect("chips");
    match &peek.chips[0] {
        DesignChip::TextEdit(te) => {
            assert_eq!(
                te.changes.as_deref(),
                Some(&[DesignTextChange { before: "Ship faster".to_owned(), after: "Ship sooner".to_owned() }][..])
            );
            assert_eq!(te.element.selector, "#tagline", "the inspected element's, not the message's");
            assert_eq!(te.element.source.as_deref(), Some("web/src/PriceCard.tsx:12"));
        }
        other => panic!("expected TextEdit chip, got {other:?}"),
    }
    assert!(h.state().iframe_is_inert("app-1"), "left");
    assert_eq!(h.focused().as_deref(), Some(DESIGN_CANVAS_REGION_KEY));
}

/// ts: 4b: an edit committed by clicking the composer leaves focus in the composer
#[test]
fn edit_committed_by_clicking_composer_leaves_focus_in_composer() {
    let mut h = inspect_editable(true);
    let request_id = start_edit_text_and_confirm_start(&mut h);

    h.click(COMPOSER_INPUT_KEY);
    assert_eq!(h.focused().as_deref(), Some(COMPOSER_INPUT_KEY));

    h.update(|s, tx| {
        s.deliver_event(
            "app-1",
            FrameEvent::EditEnd {
                page_key: "k1".to_owned(),
                message: FrameEditEnd {
                    request_id,
                    cancelled: false,
                    plain: true,
                    changes: vec![DesignTextChange { before: "Ship faster".to_owned(), after: "Ship now".to_owned() }],
                    text: None,
                    element: None,
                },
            },
        );
        apply_pending_focus(s, tx);
    });
    resolve_all_captures_default(&mut h);

    assert!(status_text(&h).contains("Added a text change to your message"));
    assert_eq!(h.focused().as_deref(), Some(COMPOSER_INPUT_KEY));
}

/// ts: 4b: leaving the frame while editing posts edit-finish without cancelling, and its edit-end still adds the chip
#[test]
fn leaving_frame_while_editing_posts_edit_finish_and_accepts_edit_end() {
    let mut h = inspect_editable(false);
    let request_id = start_edit_text_and_confirm_start(&mut h);

    h.update(|s, tx| {
        s.on_frame_escape("app-1");
        apply_pending_focus(s, tx);
    });
    assert!(h.state().iframe_is_inert("app-1"), "left");
    assert!(
        h.posted_for("app-1")
            .into_iter()
            .any(|c| matches!(c, FrameCommand::App(AppBridgeCommand::EditFinish { cancel: false })))
    );

    h.update(|s, tx| {
        s.deliver_event(
            "app-1",
            FrameEvent::EditEnd {
                page_key: "k1".to_owned(),
                message: FrameEditEnd {
                    request_id,
                    cancelled: false,
                    plain: true,
                    changes: vec![DesignTextChange {
                        before: "Ship faster".to_owned(),
                        after: "Ship later".to_owned(),
                    }],
                    text: None,
                    element: None,
                },
            },
        );
        apply_pending_focus(s, tx);
    });
    resolve_all_captures_default(&mut h);
    assert_eq!(h.state().chips.peek("chat-1").map(|c| c.chips.len()), Some(1));
}

/// ts: 4b flag off: no Inspect, so no Edit text
#[test]
fn flag_off_has_no_inspect_and_no_edit_text() {
    let h = mount_app_with(canvas_with(vec![app_frame()]), false, false);
    assert!(h.by_role("button", "Edit text").is_none());
    assert!(h.by_role("button", "Inspect").is_none());
}

// ── Phase 4c: keeping a measurement (53–61) ──

fn send_keep_key(h: &mut InspectHarness, extra: WindowKeyInput) -> bool {
    let mut prevented = false;
    h.update(|s, _| {
        prevented = s.on_window_keydown("KeyS", WindowKeyInput { alt: true, ..extra });
    });
    prevented
}

fn measuring_sibling() -> InspectHarness {
    let mut h = open_for_measure();
    assert!(send_alt_down(&mut h, WindowKeyInput::default()));
    move_and_answer_measure(
        &mut h,
        "app-1",
        400.0,
        300.0,
        Some(DesignRect { x: 40.0, y: 344.0, w: 320.0, h: 120.0 }),
        false,
    );
    assert!(!measure_labels(&h).is_empty());
    h
}

fn saved_app_measures(h: &Harness<DesignInspectState>) -> Option<&Vec<DesignMeasure>> {
    h.state().saved_docs.last()?.frames.iter().find(|f| f.id == "app-1")?.measures.as_ref()
}

fn dummy_kept_measure(index: usize) -> DesignMeasure {
    DesignMeasure {
        id: format!("m{index}"),
        from: DesignMeasureEnd {
            selector: format!("#a{index}"),
            tag: "div".to_owned(),
            text: String::new(),
            rect: DesignRect { x: 0.0, y: 0.0, w: 10.0, h: 10.0 },
        },
        to: DesignMeasureEnd {
            selector: format!("#b{index}"),
            tag: "div".to_owned(),
            text: String::new(),
            rect: DesignRect { x: 0.0, y: 20.0, w: 10.0, h: 10.0 },
        },
        relation: DesignMeasureRelation::Apart,
        gaps: aiden_design_core::inspect_values::DesignGaps::Apart { horizontal: None, vertical: Some(10) },
        state: DesignMeasureState::Ok,
        created_at: "2026-11-29T00:00:00.000Z".to_owned(),
    }
}

/// ts: 4c: with ⌥ measuring a sibling, ⌥S keeps it once, announces Kept the measurement, and ⌥S again says it's already kept
#[test]
fn alt_s_keeps_measured_sibling_once_and_second_says_already_kept() {
    let mut h = measuring_sibling();
    assert!(send_keep_key(&mut h, WindowKeyInput::default()), "⌥S is default-prevented");
    assert!(status_text(&h).contains("Kept the measurement"));

    let measures = saved_app_measures(&h).expect("saved measures");
    assert_eq!(measures.len(), 1);
    let kept = &measures[0];
    assert_eq!(kept.from.selector, "#main > section:nth-of-type(2)");
    assert_eq!(kept.to.selector, "#main > section:nth-of-type(3)");
    assert_eq!(kept.to.tag, "section");
    assert_eq!(kept.relation, DesignMeasureRelation::Apart);
    assert_eq!(
        kept.gaps,
        aiden_design_core::inspect_values::DesignGaps::Apart { horizontal: None, vertical: Some(24) }
    );
    assert_eq!(kept.to.rect, DesignRect { x: 40.0, y: 344.0, w: 320.0, h: 120.0 });

    assert!(send_keep_key(&mut h, WindowKeyInput::default()));
    assert!(status_text(&h).contains("That measurement is already kept"));
    assert_eq!(saved_app_measures(&h).expect("saved").len(), 1);
}

/// ts: 4c: two ⌥S presses before the canvas re-renders keep it once, and the second says it's already kept
#[test]
fn two_rapid_alt_s_presses_before_rerender_keep_once() {
    let mut h = measuring_sibling();
    h.update(|s, _| {
        let _ = s.on_window_keydown("KeyS", WindowKeyInput { alt: true, ..WindowKeyInput::default() });
        let _ = s.on_window_keydown("KeyS", WindowKeyInput { alt: true, ..WindowKeyInput::default() });
    });
    assert!(status_text(&h).contains("That measurement is already kept"));
    assert_eq!(saved_app_measures(&h).expect("saved").len(), 1, "one measurement, not two");
}

/// ts: 4c: ⌥S with nothing measured announces the hint, and is default-prevented only while the inspector is open
#[test]
fn alt_s_with_nothing_measured_announces_hint_and_only_prevented_while_open() {
    let mut h = open_for_measure();
    assert!(send_keep_key(&mut h, WindowKeyInput::default()));
    assert!(status_text(&h).contains("Hold ⌥ over another element to measure it first."));

    h.press("Escape");
    assert!(inspector_dialog(&h).is_none());
    assert!(!send_keep_key(&mut h, WindowKeyInput::default()), "closed: ⌥S is the page's");
    assert!(saved_app_measures(&h).is_none());
}

/// ts: 4c: ⌥S from the composer, with a menu open, or with the canvas inert does nothing and isn't default-prevented
#[test]
fn alt_s_guarded_in_composer_menu_or_inert() {
    let mut h = open_for_measure_with(canvas_with(vec![app_frame()]), true);
    assert!(send_alt_down(&mut h, WindowKeyInput::default()));
    move_and_answer_measure(
        &mut h,
        "app-1",
        400.0,
        300.0,
        Some(DesignRect { x: 40.0, y: 344.0, w: 320.0, h: 120.0 }),
        false,
    );

    assert!(!send_keep_key(&mut h, WindowKeyInput { editable_target: true, ..WindowKeyInput::default() }), "composer");

    let mut menu_id = None;
    h.update(|s, _| menu_id = Some(s.layers.open(LayerKind::Menu, None, false)));
    assert!(!send_keep_key(&mut h, WindowKeyInput::default()), "menu");
    if let Some(id) = menu_id {
        h.update(|s, _| s.layers.close(id));
    }

    h.update(|s, _| s.canvas_inert = true);
    assert!(!send_keep_key(&mut h, WindowKeyInput::default()), "inert");
    h.update(|s, _| s.canvas_inert = false);

    assert!(saved_app_measures(&h).is_none());
    assert!(!status_text(&h).contains("Kept the measurement"));
}

/// ts: 4c: ⌥S with ⌘, Ctrl or ⇧, or repeated, does nothing
#[test]
fn alt_s_with_extra_modifiers_or_repeat_does_nothing() {
    let mut h = measuring_sibling();
    for extra in [
        WindowKeyInput { meta: true, ..WindowKeyInput::default() },
        WindowKeyInput { ctrl: true, ..WindowKeyInput::default() },
        WindowKeyInput { shift: true, ..WindowKeyInput::default() },
        WindowKeyInput { repeat: true, ..WindowKeyInput::default() },
    ] {
        assert!(!send_keep_key(&mut h, extra));
    }
    assert!(saved_app_measures(&h).is_none());
}

/// ts: 4c: Keep on the To parent row keeps the inside measurement to the parent, and advertises no shortcut
#[test]
fn keep_on_to_parent_row_keeps_inside_measurement_with_no_shortcut() {
    let mut h = mount_app();
    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("x");
    let mut el = raw_inspected();
    el.parent =
        Some(DesignElementBrief { selector: "#main".to_owned(), tag: "main".to_owned(), text: "Pricing".to_owned() });
    click_and_inspect(&mut h, "app-1", 300.0, 200.0, el);

    let keep = h.by_role("button", "Keep this measurement").expect("Keep button");
    assert_eq!(keep.key(), INSPECT_KEEP_PARENT_KEY);
    assert!(!node_disabled(&h, INSPECT_KEEP_PARENT_KEY));
    h.click_node(&keep);

    assert!(status_text(&h).contains("Kept the measurement"));
    let measures = saved_app_measures(&h).expect("saved measures");
    assert_eq!(measures.len(), 1);
    let kept = &measures[0];
    assert_eq!(kept.relation, DesignMeasureRelation::Inside);
    assert_eq!(kept.to.selector, "#main");
    assert_eq!(kept.to.rect, DesignRect { x: 16.0, y: 96.0, w: 368.0, h: 248.0 });
    assert_eq!(
        kept.gaps,
        aiden_design_core::inspect_values::DesignGaps::Inside { top: 24, right: 24, bottom: 24, left: 24 }
    );
}

/// ts: 4c: Keep is aria-disabled, focusable and does nothing when the reply has parentRect but no parent
#[test]
fn keep_button_aria_disabled_and_focusable_when_no_parent_brief() {
    let mut h = open_for_measure();
    let keep = h.by_role("button", "Keep this measurement").expect("Keep button");
    assert!(node_disabled(&h, keep.key()));
    h.focus(keep.key());
    assert_eq!(h.focused().as_deref(), Some(keep.key()));
    h.click_node(&keep);
    assert!(saved_app_measures(&h).is_none());
}

/// ts: 4c: the 21st keep on a frame says the frame is full
#[test]
fn twenty_first_keep_on_frame_says_frame_is_full() {
    let mut full = app_frame();
    full.measures = Some((0..20).map(dummy_kept_measure).collect());
    let mut h = open_for_measure_with(canvas_with(vec![full]), false);
    assert!(send_alt_down(&mut h, WindowKeyInput::default()));
    move_and_answer_measure(
        &mut h,
        "app-1",
        400.0,
        300.0,
        Some(DesignRect { x: 40.0, y: 344.0, w: 320.0, h: 120.0 }),
        false,
    );
    assert!(send_keep_key(&mut h, WindowKeyInput::default()));
    assert!(status_text(&h).contains("This frame has 20 measurements. Remove one first."));
    assert!(h.state().saved_docs.is_empty());
}

/// ts: 4c: a keep is one undo step
#[test]
fn keep_is_one_undo_step() {
    let mut h = measuring_sibling();
    assert!(send_keep_key(&mut h, WindowKeyInput::default()));
    assert_eq!(saved_app_measures(&h).map(Vec::len), Some(1));

    assert!(send_alt_up(&mut h, WindowKeyInput::default()));
    h.press("Escape");
    assert!(inspector_dialog(&h).is_none());

    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("mod+z");
    assert!(saved_app_measures(&h).is_none());
}

// ── Phase 5a: token names and Off scale (62–68) ──

fn inspect_with_tokens(
    overrides: &[(&str, &str)],
    design_system: Option<DesignSystemReply>,
    vars: Vec<AppCssVar>,
) -> InspectHarness {
    let mut h = mount_app();
    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("x");

    let mut el = raw_inspected();
    el.values = raw_inspect_values_with(overrides);
    el.own_text = true;
    click_and_inspect(&mut h, "app-1", 300.0, 200.0, el);

    answer_tokens_and_scan(&mut h, "app-1", vars);
    if let Some(reply) = design_system {
        let call_id = h.state().design_system_calls.last().expect("designSystem call").id;
        h.update(|s, _| s.resolve_design_system(call_id, reply));
    }
    h
}

/// ts: 5a: a padding of 16px on a DESIGN.md spacing.md shows spacing.md
#[test]
fn padding_16px_matches_design_md_spacing_md() {
    let h = inspect_with_tokens(
        &[("paddingTop", "16px"), ("paddingRight", "16px"), ("paddingBottom", "16px"), ("paddingLeft", "16px")],
        Some(design_md_default()),
        Vec::new(),
    );
    let padding = subtree_text(&h, &inspect_row_value_key("Padding"));
    assert!(padding.contains("16px") && padding.contains("· spacing.md"), "got: {padding}");
    assert_eq!(h.state().design_system_calls.len(), 1);
    assert_eq!(h.state().design_system_calls[0].chat_id, "chat-1");
    assert_eq!(h.state().design_system_calls[0].app_root, ".");
}

/// ts: 5a: a padding of 13px is labelled Off scale, and its description names the nearest token and the source
#[test]
fn padding_13px_labelled_off_scale_with_nearest_token_description() {
    let h = inspect_with_tokens(
        &[("paddingTop", "13px"), ("paddingRight", "13px"), ("paddingBottom", "13px"), ("paddingLeft", "13px")],
        Some(design_md_default()),
        Vec::new(),
    );
    let badge = h.by_key(&inspect_off_scale_key("Padding")).expect("Off scale badge");
    assert_eq!(badge.info.text.as_deref(), Some("Off scale"));
    assert_eq!(
        badge.info.description.as_deref(),
        Some("Not on the spacing scale from DESIGN.md. Nearest: spacing.md (16px).")
    );
}

/// ts: 5a: a colour within ΔE00 2 of colors.primary names it; one far from it is off scale
#[test]
fn colour_within_delta_e_names_token_far_colour_is_off_scale() {
    let near = inspect_with_tokens(&[("color", "rgb(26, 28, 30)")], Some(design_md_default()), Vec::new());
    let text = subtree_text(&near, &inspect_row_value_key("Colour"));
    assert!(text.contains("#1a1c1e") && text.contains("· colors.primary"), "got: {text}");

    let far = inspect_with_tokens(&[("color", "rgb(200, 30, 30)")], Some(design_md_default()), Vec::new());
    let text = subtree_text(&far, &inspect_row_value_key("Colour"));
    assert!(text.contains("Off scale"), "got: {text}");
    let badge = far.by_key(&inspect_off_scale_key("Colour")).expect("Colour Off scale badge");
    let desc = badge.info.description.as_deref().unwrap_or_default();
    assert!(desc.contains("colour scale from DESIGN.md. Nearest: colors.primary"), "got: {desc}");
}

/// ts: 5a: rows render without names while the set is loading, then gain them
#[test]
fn rows_render_without_token_names_while_loading_then_gain_them() {
    let mut h = inspect_with_tokens(
        &[("paddingTop", "16px"), ("paddingRight", "16px"), ("paddingBottom", "16px"), ("paddingLeft", "16px")],
        None,
        Vec::new(),
    );
    assert_eq!(subtree_text(&h, &inspect_row_value_key("Padding")), "16px", "no name before the set arrives");

    let call_id = h.state().design_system_calls[0].id;
    h.update(|s, _| s.resolve_design_system(call_id, design_md_default()));
    let after = subtree_text(&h, &inspect_row_value_key("Padding"));
    assert!(after.contains("spacing.md"), "got: {after}");
}

/// ts: 5a: a set that arrives after the selection moved to another frame isn't applied to it
#[test]
fn stale_token_set_from_previous_frame_not_applied_after_move() {
    let mut checkout = app_frame();
    checkout.id = "app-2".to_owned();
    checkout.title = "Checkout".to_owned();
    checkout.x = 700.0;
    checkout.route = Some("/checkout".to_owned());

    let mut h = mount_app_with(canvas_with(vec![app_frame(), checkout]), false, true);
    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("x");

    let mut el = raw_inspected();
    el.values = raw_inspect_values_with(&[
        ("paddingTop", "16px"),
        ("paddingRight", "16px"),
        ("paddingBottom", "16px"),
        ("paddingLeft", "16px"),
    ]);
    el.own_text = true;

    // Click Pricing first (leaves designSystem pending).
    click_and_inspect(&mut h, "app-1", 300.0, 200.0, el.clone());
    answer_tokens_and_scan(&mut h, "app-1", Vec::new());

    // Move selection to Checkout (leaves its designSystem pending).
    click_and_inspect(&mut h, "app-2", 300.0, 200.0, el);
    answer_tokens_and_scan(&mut h, "app-2", Vec::new());
    assert_eq!(h.state().design_system_calls.len(), 2);

    let named = |name: &str| DesignSystemReply::Ok {
        app_root: ".".to_owned(),
        path: "DESIGN.md".to_owned(),
        hash: "h1".to_owned(),
        tokens: vec![DesignMdTokenWire {
            path: name.to_owned(),
            kind: "dimension".to_owned(),
            value: "16px".to_owned(),
            parts: None,
        }],
    };

    // Pricing's reply lands late: Checkout shows none of it.
    let pricing_call = h.state().design_system_calls[0].id;
    h.update(|s, _| s.resolve_design_system(pricing_call, named("spacing.pricing")));
    let padding = subtree_text(&h, &inspect_row_value_key("Padding"));
    assert!(padding.contains("16px"));
    assert!(!padding.contains("spacing.pricing"), "Pricing's set isn't Checkout's");
    assert!(h.by_key(INSPECT_SOURCES_LINE_KEY).is_none(), "no sources line before Checkout's own set");

    // Checkout's own reply lands and names its token.
    let checkout_call = h.state().design_system_calls[1].id;
    h.update(|s, _| s.resolve_design_system(checkout_call, named("spacing.checkout")));
    let padding = subtree_text(&h, &inspect_row_value_key("Padding"));
    assert!(padding.contains("spacing.checkout"), "got: {padding}");
    assert!(h.by_key(INSPECT_SOURCES_LINE_KEY).is_some(), "one sources line, for the frame shown");
}

/// ts: 5a: a file frame shows no token names
#[test]
fn file_frame_shows_no_token_names_and_asks_no_design_system() {
    let mut h = mount_app_with(canvas_with(vec![file_frame("page-1f", "Hero")]), false, true);
    h.focus(DESIGN_CANVAS_REGION_KEY);
    h.press("x");

    let mut el = raw_inspected();
    el.values = raw_inspect_values_with(&[
        ("paddingTop", "13px"),
        ("paddingRight", "13px"),
        ("paddingBottom", "13px"),
        ("paddingLeft", "13px"),
    ]);
    el.own_text = true;
    click_and_inspect(&mut h, "page-1f", 300.0, 200.0, el);

    let padding = subtree_text(&h, &inspect_row_value_key("Padding"));
    assert!(padding.contains("13px"));
    assert!(h.by_key(&inspect_off_scale_key("Padding")).is_none());
    assert!(h.by_key(INSPECT_SOURCES_LINE_KEY).is_none());
    assert!(h.state().design_system_calls.is_empty(), "nothing asked for a file frame");
}

/// ts: 5a: the sources line names DESIGN.md and CSS variables, and a DESIGN.md that can't be read says why
#[test]
fn sources_line_names_design_md_and_css_vars_and_missing_design_md_explains() {
    let vars = vec![AppCssVar { name: "--radius-md".to_owned(), value: "8px".to_owned() }];
    let first = inspect_with_tokens(
        &[("paddingTop", "16px"), ("paddingRight", "16px"), ("paddingBottom", "16px"), ("paddingLeft", "16px")],
        Some(design_md_default()),
        vars.clone(),
    );
    assert_eq!(
        subtree_text(&first, INSPECT_SOURCES_LINE_KEY),
        "Tokens: DESIGN.md (colours, spacing), CSS variables (radii)"
    );

    let missing = inspect_with_tokens(
        &[("paddingTop", "16px"), ("paddingRight", "16px"), ("paddingBottom", "16px"), ("paddingLeft", "16px")],
        Some(DesignSystemReply::Missing { app_root: ".".to_owned() }),
        vars,
    );
    assert_eq!(
        subtree_text(&missing, INSPECT_SOURCES_LINE_KEY),
        "Tokens: CSS variables (radii). This app has no DESIGN.md."
    );
}

#[test]
fn invalidate_design_system_reads_refreshes_open_inspect_popover_tokens_and_sources() {
    let mut h = inspect_with_tokens(
        &[("paddingTop", "13px"), ("paddingRight", "13px"), ("paddingBottom", "13px"), ("paddingLeft", "13px")],
        Some(design_md_default()),
        Vec::new(),
    );
    assert!(h.by_key(&inspect_off_scale_key("Padding")).is_some(), "13px starts Off scale against 16px");
    assert_eq!(subtree_text(&h, INSPECT_SOURCES_LINE_KEY), "Tokens: DESIGN.md (colours, spacing)");
    assert_eq!(h.state().design_system_calls.len(), 1);

    // Canonical cache invalidation (e.g. DESIGN.md edited on disk) while inspect popover is open.
    h.state().token_cache.borrow_mut().invalidate_design_system_reads(".");
    h.update(|s, _| s.poll());

    assert_eq!(
        h.state().design_system_calls.len(),
        2,
        "invalidate_design_system_reads must re-ask designSystem for the open inspect popover"
    );

    // Answer the fresh tokens-read with a CSS radius variable and resolve DESIGN.md with 13px spacing.tight.
    answer_tokens_and_scan(
        &mut h,
        "app-1",
        vec![AppCssVar { name: "--radius-md".to_owned(), value: "8px".to_owned() }],
    );
    let updated_call_id = h.state().design_system_calls.last().expect("second designSystem call").id;
    h.update(|s, _| {
        s.resolve_design_system(
            updated_call_id,
            DesignSystemReply::Ok {
                app_root: ".".to_owned(),
                path: "DESIGN.md".to_owned(),
                hash: "h2".to_owned(),
                tokens: vec![DesignMdTokenWire {
                    path: "spacing.tight".to_owned(),
                    kind: "dimension".to_owned(),
                    value: "13px".to_owned(),
                    parts: None,
                }],
            },
        );
    });

    assert!(h.by_key(&inspect_off_scale_key("Padding")).is_none(), "13px is now on scale after DESIGN.md refresh");
    let padding = subtree_text(&h, &inspect_row_value_key("Padding"));
    assert!(padding.contains("13px") && padding.contains("· spacing.tight"), "got: {padding}");
    assert_eq!(
        subtree_text(&h, INSPECT_SOURCES_LINE_KEY),
        "Tokens: DESIGN.md (spacing), CSS variables (radii)",
        "sources line updates after invalidation"
    );
}
