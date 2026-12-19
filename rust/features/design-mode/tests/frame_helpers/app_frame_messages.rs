//! port-of: renderer/design/app-frame-messages.test.tsx

use std::collections::HashMap;
use std::ops::{Deref, DerefMut};

use aiden_design_core::app_bridge_messages::{AppBridgeCommand, AppBridgeMessage};
use aiden_design_core::app_frame::AppViewport;
use aiden_design_core::bridge_messages::{DesignBridgeCommand, DesignBridgeMessage};
use aiden_design_core::comments::{DesignLocateResult, DesignPageElement};
use aiden_design_core::design_app::{
    DesignAppPhase, DesignAppSource, DesignAppStatus, DesignAppsSnapshot, DesignAppsTarget,
};
use aiden_design_core::inspect_values::DesignInspectSource;
use aiden_design_core::schema::{
    DesignAnchorState, DesignAuthor, DesignCanvas, DesignComment, DesignCommentAnchor, DesignCommentState, DesignFrame,
    DesignFrameKind, DesignRect, empty_design_canvas,
};
use aiden_feature_design_mode::frame_helpers::app_frame_messages::{
    APP_HMR_LOCATE_SETTLE_MS, AppFrameCanvasState, CANVAS_PANE_KEY, CANVAS_REGION_KEY, ElementSourceRequest,
    FrameSurfaceRect, GuestPostMessage, NEW_COMMENT_INPUT_KEY, ResolvedElementSource,
};
use aiden_rune_test::Harness;
use aiden_theme::Scheme;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::checkbox;
use aiden_ui::components::field::{Focus, input};
use aiden_ui::pal::Tone;
use aiden_ui::{FocusExt, Pal, Type};
use rune::{Cx, El, Key, KeyEvent, TextEdit, Tx, col, el, row, text};

use crate::{all_texts, states_for_role};

/// Test-only element key for the external composer input used to verify focus preservation on app restart.
const EXTERNAL_COMPOSER_KEY: &str = "external-composer-input";

/// Test-only host state wrapping [`AppFrameCanvasState`] with page-level fixture fields.
struct Host {
    canvas: AppFrameCanvasState,
    canvas_region_focused: bool,
    external_composer: TextEdit,
    external_composer_focused: bool,
    dark_toggled_frames: Vec<String>,
}

impl Host {
    fn new(canvas: AppFrameCanvasState) -> Self {
        Self {
            canvas,
            canvas_region_focused: false,
            external_composer: TextEdit::new(""),
            external_composer_focused: false,
            dark_toggled_frames: Vec::new(),
        }
    }
}

impl Deref for Host {
    type Target = AppFrameCanvasState;

    fn deref(&self) -> &Self::Target {
        &self.canvas
    }
}

impl DerefMut for Host {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.canvas
    }
}

/// Test-only harness view mounting [`Host`] for message-reducer parity tests.
fn app_frame_canvas_view(state: &Host, p: &Pal, t: &Type) -> El {
    let mut toolbar = row()
        .key("design-canvas-toolbar")
        .gap(8.0)
        .child(
            Button::<Host>::new("canvas-present-btn", "Present this page")
                .variant(Variant::Muted)
                .size(Size::Small)
                .on_press(|s, _| s.start_presentation())
                .build(p, t),
        )
        .child(
            Button::<Host>::new("canvas-comment-btn", "Comment")
                .variant(Variant::Bar)
                .size(Size::Small)
                .pressed(state.comment_mode)
                .on_press(|s, _| s.toggle_comment_mode())
                .build(p, t),
        );

    if let Some(slide) = state.presenting_index {
        let total = state.doc.frames.len();
        toolbar = toolbar.child(
            row()
                .key("presentation-toolbar")
                .role("toolbar")
                .label("Presentation")
                .items_center()
                .gap(6.0)
                .px(8.0)
                .py(4.0)
                .radius(RADII.button)
                .fill(p.popover)
                .child(text(format!("{} of {total}", slide + 1)).font(t.small).color(p.text)),
        );
    }

    let mut frames_col = col().key("canvas-frames").gap(8.0);
    for frame in &state.doc.frames {
        let fid_select = frame.id.clone();
        let fid_dark = frame.id.clone();
        let is_app = matches!(frame.kind, DesignFrameKind::App | DesignFrameKind::Component);
        let is_live = state.guest_windows.contains_key(&frame.id);
        let is_inert = state.is_frame_inert(&frame.id);

        let mut header = row()
            .key(format!("frame-header-{}", frame.id))
            .items_center()
            .justify_between()
            .gap(8.0)
            .child(text(frame.title.clone()).font(t.small_strong).color(p.text));

        if is_app {
            header = header.child(
                Button::<Host>::new(format!("frame-dark-toggle-{}", frame.id), format!("Show {} dark", frame.title))
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .on_press(move |s, _| {
                        s.dark_toggled_frames.push(fid_dark.clone());
                    })
                    .build(p, t)
                    .press_on_return(),
            );
        }

        let mut frame_group = col()
            .key(format!("frame-group-{}", frame.id))
            .gap(4.0)
            .padding(8.0)
            .radius(RADII.card)
            .fill(p.well)
            .on_press(move |s: &mut Host| {
                s.selected_frame_id = Some(fid_select.clone());
            })
            .role("group")
            .label(frame.title.clone())
            .child(header);

        if is_app && is_live {
            let mut surface = el()
                .key(format!("app-iframe-{}", frame.id))
                .role("document")
                .label(format!("{} live surface", frame.title))
                .w(240.0)
                .h(80.0)
                .fill(p.popover);
            if is_inert {
                surface = surface.inert();
            }
            frame_group = frame_group.child(surface);
        }
        frames_col = frames_col.child(frame_group);
    }

    let mut pins = row().key("canvas-comment-pins").gap(4.0);
    for comment in &state.doc.comments {
        let label = if comment.anchor_state == DesignAnchorState::Lost {
            format!("Comment {}, element not found", comment.id)
        } else {
            format!("Comment {}", comment.id)
        };
        pins = pins.child(
            Button::<Host>::new(format!("comment-pin-{}", comment.id), label)
                .variant(Variant::Transparent)
                .size(Size::Small)
                .build(p, t),
        );
    }

    let pane = el().key(CANVAS_PANE_KEY).w_full().h(24.0).fill(p.background).on_press(|s: &mut Host| {
        s.leave_entered_frame(None, false);
    });

    let mut region = col()
        .key(CANVAS_REGION_KEY)
        .role("region")
        .label("Design canvas")
        .focusable(true)
        .focus_default(p)
        .on_focus_change(|s: &mut Host, on: bool, _tx: &mut Tx| {
            s.canvas_region_focused = on;
        })
        .w_full()
        .gap(8.0)
        .padding(8.0)
        .fill(p.background)
        .on_key(|s: &mut Host, e: &KeyEvent, tx: &mut Tx| {
            if s.presenting_index.is_some() {
                match e.key {
                    Key::Right => {
                        s.step_presentation(1);
                        return true;
                    }
                    Key::Left => {
                        s.step_presentation(-1);
                        return true;
                    }
                    _ => {}
                }
            }
            match e.key {
                Key::Enter => {
                    if s.canvas_region_focused
                        && let Some(selected) = s.selected_frame_id.clone()
                    {
                        s.enter_frame(&selected);
                        return true;
                    }
                    false
                }
                Key::Escape => {
                    if s.entered_frame_id.is_some() {
                        s.leave_entered_frame(Some(tx), true);
                        return true;
                    }
                    false
                }
                _ => false,
            }
        })
        .child(toolbar)
        .child(pane)
        .child(frames_col)
        .child(pins);

    if let Some(dialog) = &state.comment_dialog {
        let note_input = input::<Host>(
            NEW_COMMENT_INPUT_KEY,
            "Comment",
            &dialog.note,
            |s| match s.canvas.comment_dialog.as_mut() {
                Some(d) => &mut d.note,
                None => &mut s.external_composer,
            },
            "Add a comment…",
            (false, false),
            Focus {
                focused: dialog.input_focused,
                set: |s, on| {
                    if let Some(d) = s.canvas.comment_dialog.as_mut() {
                        d.input_focused = on;
                    }
                },
            },
            p,
            t,
        );
        let send_box = checkbox::<Host>(
            "new-comment-send-to-aiden",
            "Send to Aiden",
            dialog.send_to_aiden,
            false,
            |s| {
                if let Some(d) = s.canvas.comment_dialog.as_mut() {
                    d.send_to_aiden = !d.send_to_aiden;
                }
            },
            p,
            t,
        );
        let save_btn = Button::<Host>::new("new-comment-save", "Save")
            .variant(Variant::Filled)
            .size(Size::Small)
            .on_press(|s, _| s.save_comment_dialog())
            .build(p, t);

        let dialog_el = col()
            .key("new-comment-dialog")
            .role("dialog")
            .label("New comment")
            .gap(8.0)
            .padding(12.0)
            .radius(RADII.card)
            .fill(p.popover)
            .child(text("New comment").font(t.strong).color(p.text))
            .child(note_input)
            .child(send_box)
            .child(save_btn);
        region = region.child(dialog_el);
    }

    let composer = input::<Host>(
        EXTERNAL_COMPOSER_KEY,
        "Composer",
        &state.external_composer,
        |s| &mut s.external_composer,
        "Message…",
        (false, false),
        Focus { focused: state.external_composer_focused, set: |s, on| s.external_composer_focused = on },
        p,
        t,
    );

    col()
        .key("app-frame-canvas-root")
        .w_full()
        .gap(8.0)
        .fill(p.background)
        .child(region)
        .child(row().key("external-composer-row").fill(p.status(Tone::Accent).surface.alpha(0.0)).child(composer))
}

fn make_anchors_msg(request_id: String, entries: Vec<(&str, DesignLocateResult)>) -> AppBridgeMessage {
    let mut map = serde_json::Map::new();
    for (k, v) in entries {
        map.insert(k.to_owned(), serde_json::to_value(v).expect("serialize locate result"));
    }
    serde_json::from_value(serde_json::json!({
        "type": "anchors",
        "requestId": request_id,
        "results": map,
    }))
    .expect("deserialize anchors message")
}

const ORIGIN: &str = "http://127.0.0.1:5173";

fn app_frame() -> DesignFrame {
    let mut f = DesignFrame::new("a1", DesignFrameKind::App, "Pricing app", "page-1");
    f.w = 640.0;
    f.h = 436.0;
    f.app_root = Some(".".to_owned());
    f.route = Some("/pricing".to_owned());
    f.viewport = Some(AppViewport { width: 1280, height: 800 });
    f.scale = Some(0.5);
    f.created_by = DesignAuthor::Aiden;
    f
}

fn page_frame() -> DesignFrame {
    let mut f = DesignFrame::new("f1", DesignFrameKind::File, "Hero", "page-1");
    f.x = 700.0;
    f.w = 640.0;
    f.h = 436.0;
    f.path = Some("design/hero.html".to_owned());
    f.design_width = Some(1280);
    f.created_by = DesignAuthor::Aiden;
    f
}

fn note_frame() -> DesignFrame {
    let mut f = DesignFrame::new("n1", DesignFrameKind::Note, "Sticky", "page-1");
    f.y = 600.0;
    f.w = 240.0;
    f.h = 160.0;
    f.text = Some("hi".to_owned());
    f.created_by = DesignAuthor::Person;
    f
}

fn running_apps(origin: &str, port: u16, revision: u64) -> DesignAppsSnapshot {
    DesignAppsSnapshot {
        workspace_id: "workspace-1".to_owned(),
        target: DesignAppsTarget::Single,
        apps: vec![DesignAppStatus {
            workspace_id: "workspace-1".to_owned(),
            app_root: ".".to_owned(),
            source: DesignAppSource::Started,
            url: None,
            framework: None,
            framework_label: "Vite".to_owned(),
            manager: None,
            script: None,
            phase: DesignAppPhase::Running,
            since: 1,
            origin: Some(origin.to_owned()),
            port: Some(port),
            started_by: None,
            exit_code: None,
            signal: None,
            tail: None,
            problem: None,
            mock: None,
            revision,
        }],
        candidates: Vec::new(),
        chosen: Vec::new(),
    }
}

fn doc_with(frames: Vec<DesignFrame>, comments: Vec<DesignComment>) -> DesignCanvas {
    let mut doc = empty_design_canvas();
    doc.revision = 1;
    doc.frames = frames;
    doc.comments = comments;
    doc
}

fn render_canvas(state: &Host, _cx: &mut Cx<Host>) -> El {
    let p = Pal::fallback(Scheme::Dark);
    let t = Type::at(14.0, 12.0);
    app_frame_canvas_view(state, &p, &t)
}

fn mount_canvas(doc: DesignCanvas, design_live: bool, board_origins: HashMap<String, String>) -> Harness<Host> {
    let state = Host::new(AppFrameCanvasState::new(
        "chat-1",
        doc,
        design_live,
        Some(running_apps(ORIGIN, 5173, 2)),
        board_origins,
    ));
    let mut h = Harness::mount(state, render_canvas, (1000.0, 800.0), true);
    h.settle();
    h
}

fn price_card_element() -> DesignPageElement {
    DesignPageElement {
        selector: "#main > section:nth-of-type(2)".to_owned(),
        text: "Pro plan".to_owned(),
        tag: "section".to_owned(),
        source_path: None,
        rect: DesignRect { x: 40.0, y: 120.0, w: 320.0, h: 200.0 },
        html: None,
        comment_id: None,
    }
}

fn resolves_in_web(req: &ElementSourceRequest) -> Option<ResolvedElementSource> {
    Some(ResolvedElementSource { path: format!("web/{}", req.path), line: req.line })
}

fn anchored_on_app(id: &str, selector: &str, state: DesignCommentState) -> DesignComment {
    DesignComment {
        id: id.to_owned(),
        page_id: "page-1".to_owned(),
        chat_id: Some("chat-1".to_owned()),
        frame_id: Some("a1".to_owned()),
        x: 10.0,
        y: 10.0,
        note: id.to_owned(),
        state,
        anchor_state: DesignAnchorState::Anchored,
        created_at: "2026-11-27T10:00:00.000Z".to_owned(),
        anchor: Some(DesignCommentAnchor {
            comment_id: id.to_owned(),
            selector: selector.to_owned(),
            text: String::new(),
            tag: "section".to_owned(),
            source_path: None,
            rect: Some(DesignRect { x: 0.0, y: 0.0, w: 100.0, h: 40.0 }),
            point: Some([10.0, 10.0]),
            html: None,
        }),
        marks: None,
        queued: None,
        sent_at: None,
        resolved_at: None,
        reply: None,
    }
}

fn found_result(selector: &str) -> DesignLocateResult {
    DesignLocateResult {
        by_id: Some(DesignPageElement {
            selector: selector.to_owned(),
            text: String::new(),
            tag: "section".to_owned(),
            source_path: None,
            rect: DesignRect { x: 0.0, y: 400.0, w: 100.0, h: 40.0 },
            html: None,
            comment_id: None,
        }),
        candidates: Vec::new(),
    }
}

fn answer_last_pick(
    h: &mut Harness<Host>,
    frame_id: &str,
    origin: &str,
    resolve_sync: Option<fn(&ElementSourceRequest) -> Option<ResolvedElementSource>>,
) {
    let instance_id = h.state().guest_window(frame_id).expect("live window").instance_id;
    let (req_id, px, py) = h
        .state()
        .posted_app_commands
        .get(frame_id)
        .and_then(|cmds| {
            cmds.iter().rev().find_map(|cmd| match cmd {
                AppBridgeCommand::PickAt { request_id, x, y, .. } => Some((request_id.clone(), *x, *y)),
                _ => None,
            })
        })
        .expect("pick-at posted");
    let origin_owned = origin.to_owned();
    h.update(move |s, tx| {
        let mut cb = resolve_sync.map(|f| move |req: &ElementSourceRequest| f(req));
        s.handle_guest_message(
            GuestPostMessage::App {
                source_instance: instance_id,
                origin: origin_owned,
                message: AppBridgeMessage::Picked {
                    request_id: req_id,
                    element: Some(price_card_element()),
                    point: [px, py],
                    source: Some(DesignInspectSource {
                        component: Some("PriceCard".to_owned()),
                        owners: Vec::new(),
                        path: Some("src/PriceCard.tsx".to_owned()),
                        line: Some(12),
                        base: None,
                    }),
                },
            },
            Some(tx),
            cb.as_mut().map(|f| f as &mut dyn FnMut(&ElementSourceRequest) -> Option<ResolvedElementSource>),
        );
    });
    h.settle();
}

fn fill_and_save_comment(h: &mut Harness<Host>, note: &str, toggle_send: bool) {
    assert!(h.by_role("dialog", "New comment").is_some(), "New comment dialog open");
    let note_owned = note.to_owned();
    h.update(move |s, _| {
        if let Some(d) = s.comment_dialog.as_mut() {
            d.note.text = note_owned;
            d.note.set_caret(d.note.text.len());
        }
    });
    h.settle();
    if toggle_send {
        let cb = h.by_role("checkbox", "Send to Aiden").expect("Send to Aiden checkbox");
        h.click_node(&cb);
        h.settle();
    }
    let save_btn = h.by_role("button", "Save").expect("Save button");
    h.click_node(&save_btn);
    h.settle();
}

/// ts: double-click or Enter enters an app frame; the page's Esc or the canvas's leaves it inert, with keys back on the canvas
#[test]
fn double_click_or_enter_enters_app_frame_and_esc_leaves_inert_with_focus_on_canvas() {
    let mut h = mount_canvas(doc_with(vec![app_frame()], vec![]), true, HashMap::new());
    assert!(h.state().is_frame_inert("a1"));
    assert!(h.by_key("app-iframe-a1").is_none(), "inert surface is excluded from interactive queries");

    // Enter via double-click action on frame.
    h.update(|s, _| s.enter_frame("a1"));
    h.settle();
    assert!(!h.state().is_frame_inert("a1"));
    assert!(h.by_key("app-iframe-a1").is_some());

    // Esc inside entered page reaches canvas through bridge and returns focus to region.
    let instance_id = h.state().guest_window("a1").expect("window").instance_id;
    h.update(move |s, tx| {
        s.handle_guest_message(
            GuestPostMessage::App {
                source_instance: instance_id,
                origin: ORIGIN.to_owned(),
                message: AppBridgeMessage::Escape,
            },
            Some(tx),
            None,
        );
    });
    h.settle();
    assert!(h.state().is_frame_inert("a1"));
    assert_eq!(h.focused().as_deref(), Some(CANVAS_REGION_KEY), "the next key goes to the canvas");

    // Select frame, focus canvas region, press Enter -> enters; press Escape -> leaves inert.
    let group = h.by_role("group", "Pricing app").expect("Pricing app group");
    h.click_node(&group);
    h.settle();
    h.focus(CANVAS_REGION_KEY);
    h.press("Enter");
    h.settle();
    assert!(!h.state().is_frame_inert("a1"));

    h.press("Escape");
    h.settle();
    assert!(h.state().is_frame_inert("a1"));
}

/// ts: while presenting, an app frame stays inert and the arrows still step the presentation
#[test]
fn presenting_keeps_app_frame_inert_and_arrows_step_presentation() {
    let mut h = mount_canvas(doc_with(vec![app_frame(), note_frame()], vec![]), true, HashMap::new());
    let present = h.by_role("button", "Present this page").expect("Present button");
    h.click_node(&present);
    h.settle();

    assert!(h.by_role("toolbar", "Presentation").is_some());
    assert!(h.state().is_frame_inert("a1"), "presenting doesn't enter the app");
    assert!(all_texts(&h).iter().any(|t| t.contains("1 of 2")));

    h.focus(CANVAS_REGION_KEY);
    h.press("ArrowRight");
    h.settle();
    assert!(all_texts(&h).iter().any(|t| t.contains("2 of 2")));
}

/// ts: 4a: C + click on a live app frame anchors the comment on the picked element, with the resolved source
#[test]
fn comment_click_on_live_app_frame_anchors_comment_with_resolved_source() {
    let mut h = mount_canvas(doc_with(vec![app_frame()], vec![]), true, HashMap::new());
    let comment_btn = h.by_role("button", "Comment").expect("Comment button");
    h.click_node(&comment_btn);
    h.settle();

    h.update(|s, _| s.comment_click_frame("a1", 140.0, 150.0, false));
    h.settle();
    answer_last_pick(&mut h, "a1", ORIGIN, Some(resolves_in_web));
    fill_and_save_comment(&mut h, "Bigger price", true);

    let saved = h.state().last_saved_doc().expect("saved doc");
    assert_eq!(saved.comments.len(), 1);
    let comment = &saved.comments[0];
    assert_eq!(comment.frame_id.as_deref(), Some("a1"));

    let cmds = h.state().posted_app_commands.get("a1").expect("commands");
    let pick = cmds
        .iter()
        .find_map(|c| match c {
            AppBridgeCommand::PickAt { x, y, wide, .. } => Some((*x, *y, *wide)),
            _ => None,
        })
        .expect("pick-at");
    assert_eq!(pick, (140.0 * 1.28, 150.0 * 1.28, Some(false)));

    let anchor = comment.anchor.as_ref().expect("element anchor");
    assert_eq!(anchor.selector, "#main > section:nth-of-type(2)");
    assert_eq!(anchor.tag, "section");
    assert_eq!(anchor.source_path.as_deref(), Some("web/src/PriceCard.tsx:12"));
    assert_eq!(anchor.point, Some([140.0 * 1.28, 150.0 * 1.28]));
    assert_eq!(
        h.state().element_source_calls[0],
        ElementSourceRequest {
            chat_id: "chat-1".to_owned(),
            frame_id: "a1".to_owned(),
            path: "src/PriceCard.tsx".to_owned(),
            line: Some(12),
        }
    );
    assert!(
        cmds.iter().any(|c| matches!(c, AppBridgeCommand::Highlight { .. })),
        "the element is outlined while the box is open"
    );
}

/// ts: 4a: with the flag off, the Comment tool pins a comment to an app frame with no element anchor
#[test]
fn flag_off_comment_tool_pins_frame_level_comment_without_anchor() {
    let mut h = mount_canvas(doc_with(vec![app_frame()], vec![]), false, HashMap::new());
    let comment_btn = h.by_role("button", "Comment").expect("Comment button");
    h.click_node(&comment_btn);
    h.settle();

    h.update(|s, _| s.comment_click_frame("a1", 140.0, 150.0, false));
    h.settle();
    fill_and_save_comment(&mut h, "Bigger price", true);

    let saved = h.state().last_saved_doc().expect("saved doc");
    assert_eq!(saved.comments.len(), 1);
    assert_eq!(saved.comments[0].frame_id.as_deref(), Some("a1"));
    assert_eq!(saved.comments[0].anchor, None, "a frame-level pin");
}

/// ts: 4a: ⌥ + click picks the parent on an app frame, as on a page
#[test]
fn alt_click_sends_wide_true_pick_on_app_frame() {
    let mut h = mount_canvas(doc_with(vec![app_frame()], vec![]), true, HashMap::new());
    let comment_btn = h.by_role("button", "Comment").expect("Comment button");
    h.click_node(&comment_btn);
    h.settle();

    h.update(|s, _| s.comment_click_frame("a1", 140.0, 150.0, true));
    h.settle();
    let wide = h.state().posted_app_commands.get("a1").and_then(|cmds| {
        cmds.iter().find_map(|c| match c {
            AppBridgeCommand::PickAt { wide, .. } => *wide,
            _ => None,
        })
    });
    assert_eq!(wide, Some(true));
}

/// ts: 4a: a comment whose source doesn't resolve is saved on the element without one
#[test]
fn comment_whose_source_does_not_resolve_saves_without_source_path() {
    fn no_source(_: &ElementSourceRequest) -> Option<ResolvedElementSource> {
        None
    }
    let mut h = mount_canvas(doc_with(vec![app_frame()], vec![]), true, HashMap::new());
    let comment_btn = h.by_role("button", "Comment").expect("Comment button");
    h.click_node(&comment_btn);
    h.settle();

    h.update(|s, _| s.comment_click_frame("a1", 140.0, 150.0, false));
    h.settle();
    answer_last_pick(&mut h, "a1", ORIGIN, Some(no_source));
    fill_and_save_comment(&mut h, "Bigger price", true);

    let saved = h.state().last_saved_doc().expect("saved doc");
    assert_eq!(saved.comments.len(), 1);
    let anchor = saved.comments[0].anchor.as_ref().expect("anchor");
    assert_eq!(anchor.selector, "#main > section:nth-of-type(2)");
    assert_eq!(anchor.source_path, None);
}

/// ts: 4a: leaving Comment before a slow pick answers opens no comment box
#[test]
fn leaving_comment_mode_before_slow_source_resolves_opens_no_dialog() {
    let mut h = mount_canvas(doc_with(vec![app_frame()], vec![]), true, HashMap::new());
    let comment_btn = h.by_role("button", "Comment").expect("Comment button");
    h.click_node(&comment_btn);
    h.settle();

    h.update(|s, _| s.comment_click_frame("a1", 140.0, 150.0, false));
    h.settle();
    // Deliver picked without sync source resolution so lookup stays pending.
    answer_last_pick(&mut h, "a1", ORIGIN, None);
    let ticket = h.state().pending_source_lookups[0].ticket;

    // Leave Comment mode while elementSource is in flight.
    let comment_btn2 = h.by_role("button", "Comment").expect("Comment button");
    h.click_node(&comment_btn2);
    h.settle();
    assert!(!states_for_role(&h, "button", "Comment").contains(&"pressed".to_owned()));

    h.update(move |s, _| {
        s.resolve_element_source(
            ticket,
            Some(ResolvedElementSource { path: "web/src/PriceCard.tsx".to_owned(), line: Some(12) }),
        );
    });
    h.settle();
    assert!(h.by_role("dialog", "New comment").is_none());
}

/// ts: 4a: a pick near the bottom of a tall app frame lands on the element under the pointer
#[test]
fn pick_near_bottom_of_tall_app_frame_uses_uniform_width_scale_factor() {
    let mut h = mount_canvas(doc_with(vec![app_frame()], vec![]), true, HashMap::new());
    h.update(|s, _| {
        s.surface_rects
            .insert("a1".to_owned(), FrameSurfaceRect { left: 0.0, top: 36.0, width: 640.0, height: 1000.0 });
    });
    let comment_btn = h.by_role("button", "Comment").expect("Comment button");
    h.click_node(&comment_btn);
    h.settle();

    h.update(|s, _| s.comment_click_frame("a1", 100.0, 36.0 + 900.0, false));
    h.settle();
    let coords = h.state().posted_app_commands.get("a1").and_then(|cmds| {
        cmds.iter().find_map(|c| match c {
            AppBridgeCommand::PickAt { x, y, .. } => Some((*x, *y)),
            _ => None,
        })
    });
    assert_eq!(coords, Some((200.0, 1800.0)), "one factor, the width's, for both axes");
}

/// ts: 4a: after hmr the comments are located again once settled; one found on the retry isn't marked lost, one still lost is
#[test]
fn after_hmr_comments_locate_after_settle_and_retry_marks_still_missing_lost() {
    let doc = doc_with(
        vec![app_frame()],
        vec![
            anchored_on_app("c1", "#late", DesignCommentState::Open),
            anchored_on_app("c2", "#gone", DesignCommentState::Open),
        ],
    );
    let mut h = mount_canvas(doc, true, HashMap::new());
    let instance_id = h.state().guest_window("a1").expect("window").instance_id;

    h.update(move |s, tx| {
        s.handle_guest_message(
            GuestPostMessage::App {
                source_instance: instance_id,
                origin: ORIGIN.to_owned(),
                message: AppBridgeMessage::Hmr,
            },
            Some(tx),
            None,
        );
    });
    // 100 ms: not yet settled, 0 locates.
    h.update(|s, _| s.tick(100));
    let locate_count = |h: &Harness<Host>| {
        h.state()
            .posted_app_commands
            .get("a1")
            .map_or(0, |cmds| cmds.iter().filter(|c| matches!(c, AppBridgeCommand::Locate { .. })).count())
    };
    assert_eq!(locate_count(&h), 0, "not before the page settles");

    // Settle expires -> first locate.
    h.update(|s, _| s.tick(APP_HMR_LOCATE_SETTLE_MS));
    assert_eq!(locate_count(&h), 1);

    // First look finds neither -> nothing marked lost yet.
    let req1 = h
        .state()
        .posted_app_commands
        .get("a1")
        .and_then(|cmds| {
            cmds.iter().rev().find_map(|c| match c {
                AppBridgeCommand::Locate { request_id, .. } => Some(request_id.clone()),
                _ => None,
            })
        })
        .expect("locate 1");
    h.update(move |s, tx| {
        s.handle_guest_message(
            GuestPostMessage::App {
                source_instance: instance_id,
                origin: ORIGIN.to_owned(),
                message: make_anchors_msg(
                    req1,
                    vec![
                        ("c1", DesignLocateResult { by_id: None, candidates: Vec::new() }),
                        ("c2", DesignLocateResult { by_id: None, candidates: Vec::new() }),
                    ],
                ),
            },
            Some(tx),
            None,
        );
    });
    h.settle();
    let lost_pins = |h: &Harness<Host>| {
        h.all_by_role("button")
            .into_iter()
            .filter_map(|n| n.name().map(str::to_owned))
            .filter(|name| name.contains("element not found"))
            .collect::<Vec<_>>()
    };
    assert!(lost_pins(&h).is_empty(), "nothing is marked lost on the first look");

    // Retry must not fire at 499 ms; fires at 500 ms (TS HMR_RETRY_MS = 500).
    h.update(|s, _| s.tick(499));
    assert_eq!(locate_count(&h), 1, "HMR retry must not fire before 500 ms");
    h.update(|s, _| s.tick(1));
    assert_eq!(locate_count(&h), 2);
    let req2 = h
        .state()
        .posted_app_commands
        .get("a1")
        .and_then(|cmds| {
            cmds.iter().rev().find_map(|c| match c {
                AppBridgeCommand::Locate { request_id, .. } => Some(request_id.clone()),
                _ => None,
            })
        })
        .expect("locate 2");
    h.update(move |s, tx| {
        s.handle_guest_message(
            GuestPostMessage::App {
                source_instance: instance_id,
                origin: ORIGIN.to_owned(),
                message: make_anchors_msg(
                    req2,
                    vec![
                        ("c1", found_result("#late")),
                        ("c2", DesignLocateResult { by_id: None, candidates: Vec::new() }),
                    ],
                ),
            },
            Some(tx),
            None,
        );
    });
    h.settle();

    assert_eq!(lost_pins(&h).len(), 1);
    let saved = h.state().last_saved_doc().expect("saved");
    assert_eq!(saved.comments.iter().find(|c| c.id == "c2").expect("c2").anchor_state, DesignAnchorState::Lost);
    let c1 = saved.comments.iter().find(|c| c.id == "c1").expect("c1");
    assert_eq!(c1.anchor_state, DesignAnchorState::Anchored);
    assert_eq!(c1.anchor.as_ref().and_then(|a| a.rect), Some(DesignRect { x: 0.0, y: 400.0, w: 100.0, h: 40.0 }));
}

/// ts: 4a: a ready app page is asked where its comments are, and a sent app-frame comment never resolves by itself
#[test]
fn ready_app_page_locates_comments_and_sent_comment_never_auto_resolves() {
    let doc = doc_with(vec![app_frame()], vec![anchored_on_app("c1", "#card", DesignCommentState::Sent)]);
    let mut h = mount_canvas(doc, true, HashMap::new());
    let instance_id = h.state().guest_window("a1").expect("window").instance_id;

    for _ in 0..2 {
        h.update(move |s, tx| {
            s.handle_guest_message(
                GuestPostMessage::App {
                    source_instance: instance_id,
                    origin: ORIGIN.to_owned(),
                    message: AppBridgeMessage::Ready,
                },
                Some(tx),
                None,
            );
        });
        let req_id = h
            .state()
            .posted_app_commands
            .get("a1")
            .and_then(|cmds| {
                cmds.iter().rev().find_map(|c| match c {
                    AppBridgeCommand::Locate { request_id, .. } => Some(request_id.clone()),
                    _ => None,
                })
            })
            .expect("locate");
        h.update(move |s, tx| {
            s.handle_guest_message(
                GuestPostMessage::App {
                    source_instance: instance_id,
                    origin: ORIGIN.to_owned(),
                    message: make_anchors_msg(req_id, vec![("c1", found_result("#card"))]),
                },
                Some(tx),
                None,
            );
        });
    }

    let locates = h
        .state()
        .posted_app_commands
        .get("a1")
        .map_or(0, |cmds| cmds.iter().filter(|c| matches!(c, AppBridgeCommand::Locate { .. })).count());
    assert_eq!(locates, 2);
    let saved = h.state().last_saved_doc().expect("saved");
    assert_eq!(saved.comments[0].anchor.as_ref().and_then(|a| a.rect).map(|r| r.y), Some(400.0));
    assert_eq!(saved.comments[0].state, DesignCommentState::Sent);
}

/// ts: a v1 page message from an app frame's window is never taken as a workspace page's
#[test]
fn v1_page_message_from_app_frame_window_is_ignored_while_file_frame_is_handled() {
    let mut file_comment = anchored_on_app("c1", "h1", DesignCommentState::Open);
    file_comment.frame_id = Some("f1".to_owned());
    let doc = doc_with(vec![app_frame(), page_frame()], vec![file_comment]);
    let mut h = mount_canvas(doc, true, HashMap::new());

    let app_instance = h.state().guest_window("a1").expect("app window").instance_id;
    let file_instance = h.state().guest_window("f1").expect("file window").instance_id;

    // v1 ready from app frame's window -> completely ignored!
    h.update(move |s, tx| {
        s.handle_guest_message(
            GuestPostMessage::Design {
                source_instance: app_instance,
                origin: Some(ORIGIN.to_owned()),
                message: DesignBridgeMessage::Ready { doc_height: 800.0 },
            },
            Some(tx),
            None,
        );
    });
    assert!(!h.state().posted_design_commands.contains_key("a1"));
    assert!(!h.state().posted_design_commands.contains_key("f1"));
    assert!(!h.state().posted_app_commands.contains_key("a1"));

    // Control: v1 ready from workspace file frame's window DOES trigger `aiden-design:locate`.
    h.update(move |s, tx| {
        s.handle_guest_message(
            GuestPostMessage::Design {
                source_instance: file_instance,
                origin: None,
                message: DesignBridgeMessage::Ready { doc_height: 800.0 },
            },
            Some(tx),
            None,
        );
    });
    assert!(
        h.state()
            .posted_design_commands
            .get("f1")
            .is_some_and(|cmds| cmds.iter().any(|c| matches!(c, DesignBridgeCommand::Locate { .. }))),
        "the workspace page is asked to locate (the control)"
    );
    assert!(!h.state().posted_design_commands.contains_key("a1"));
}

/// ts: an app frame entered while presenting is left when the presentation steps on, and the canvas's click leaves it too
#[test]
fn entered_app_frame_during_presentation_leaves_on_step_and_canvas_pane_click() {
    let mut h = mount_canvas(doc_with(vec![app_frame(), note_frame()], vec![]), true, HashMap::new());
    let present = h.by_role("button", "Present this page").expect("Present");
    h.click_node(&present);
    h.settle();

    h.update(|s, _| s.enter_frame("a1"));
    h.settle();
    assert!(!h.state().is_frame_inert("a1"));

    h.focus(CANVAS_REGION_KEY);
    h.press("ArrowRight");
    h.settle();
    assert!(all_texts(&h).iter().any(|t| t.contains("2 of 2")));
    h.press("ArrowLeft");
    h.settle();
    assert!(all_texts(&h).iter().any(|t| t.contains("1 of 2")));
    assert!(h.state().is_frame_inert("a1"), "back on the slide, the app isn't entered");

    h.update(|s, _| s.enter_frame("a1"));
    h.settle();
    assert!(!h.state().is_frame_inert("a1"));
    assert!(h.click(CANVAS_PANE_KEY));
    h.settle();
    assert!(h.state().is_frame_inert("a1"));
}

/// ts: when the app restarts under an entered frame, the frame is left without taking focus from where the person is typing
#[test]
fn app_restart_under_entered_frame_leaves_inert_without_stealing_composer_focus() {
    let mut h = mount_canvas(doc_with(vec![app_frame()], vec![]), true, HashMap::new());
    let first_instance = h.state().guest_window("a1").expect("first window").instance_id;

    h.update(|s, _| s.enter_frame("a1"));
    h.settle();
    assert!(!h.state().is_frame_inert("a1"));

    // Focus the external composer input.
    assert!(h.click(EXTERNAL_COMPOSER_KEY));
    h.settle();
    assert_eq!(h.focused().as_deref(), Some(EXTERNAL_COMPOSER_KEY));

    // App restarts on new origin/port/revision.
    h.update(|s, _| s.on_apps_snapshot(running_apps("http://127.0.0.1:5174", 5174, 9)));
    h.settle();
    let next_instance = h.state().guest_window("a1").expect("restarted window").instance_id;
    assert_ne!(next_instance, first_instance);
    assert!(h.state().is_frame_inert("a1"));
    assert_eq!(h.focused().as_deref(), Some(EXTERNAL_COMPOSER_KEY), "the composer keeps focus");
}

/// ts: Enter or Space on a focused control in a selected frame is the control's, not the canvas's
#[test]
fn enter_or_space_on_focused_control_in_selected_frame_does_not_enter_frame() {
    let mut h = mount_canvas(doc_with(vec![app_frame()], vec![]), true, HashMap::new());
    let group = h.by_role("group", "Pricing app").expect("Pricing app");
    h.click_node(&group);
    h.settle();

    let control = h.by_role("button", "Show Pricing app dark").expect("dark toggle");
    let control_key = control.key().to_owned();
    h.focus(&control_key);
    h.press("Enter");
    h.settle();
    h.press("Space");
    h.settle();

    assert_eq!(h.state().dark_toggled_frames.len(), 2, "Enter and Space activated the control");
    assert!(h.state().is_frame_inert("a1"), "the frame wasn't entered");
}

/// ts: component card: C + click anchors comments with resolved source and HMR re-anchors them
#[test]
fn component_card_comment_click_anchors_with_resolved_source_and_hmr_reanchors() {
    let board_origin = "http://127.0.0.1:5179";
    let mut comp = DesignFrame::new("comp-1", DesignFrameKind::Component, "Primary Button", "page-1");
    comp.w = 400.0;
    comp.h = 336.0;
    comp.app_root = Some(".".to_owned());
    comp.component_file = Some("src/Button.canvas.tsx".to_owned());
    comp.export_name = Some("Primary".to_owned());
    comp.viewport = Some(AppViewport { width: 400, height: 300 });
    comp.scale = Some(1.0);
    comp.created_by = DesignAuthor::Person;

    let mut board_origins = HashMap::new();
    board_origins.insert(".".to_owned(), board_origin.to_owned());
    let mut h = mount_canvas(doc_with(vec![comp], vec![]), true, board_origins);
    h.update(|s, _| {
        s.surface_rects
            .insert("comp-1".to_owned(), FrameSurfaceRect { left: 0.0, top: 0.0, width: 400.0, height: 300.0 });
    });
    let instance_id = h.state().guest_window("comp-1").expect("component window").instance_id;
    assert_eq!(h.state().guest_window("comp-1").and_then(|w| w.origin.as_deref()), Some(board_origin));

    // Component card sends ready, then we comment on an element inside it.
    h.update(move |s, tx| {
        s.handle_guest_message(
            GuestPostMessage::App {
                source_instance: instance_id,
                origin: board_origin.to_owned(),
                message: AppBridgeMessage::Ready,
            },
            Some(tx),
            None,
        );
    });
    let comment_btn = h.by_role("button", "Comment").expect("Comment");
    h.click_node(&comment_btn);
    h.settle();

    h.update(|s, _| s.comment_click_frame("comp-1", 120.0, 80.0, false));
    h.settle();
    answer_last_pick(&mut h, "comp-1", board_origin, Some(resolves_in_web));
    let _ = h.by_key(NEW_COMMENT_INPUT_KEY);
    fill_and_save_comment(&mut h, "Tighten padding", false);

    let saved = h.state().last_saved_doc().expect("saved doc");
    assert_eq!(saved.comments.len(), 1);
    let comment = &saved.comments[0];
    assert_eq!(comment.frame_id.as_deref(), Some("comp-1"));
    assert_eq!(comment.anchor.as_ref().map(|a| a.selector.as_str()), Some("#main > section:nth-of-type(2)"));
    assert_eq!(comment.anchor.as_ref().and_then(|a| a.source_path.as_deref()), Some("web/src/PriceCard.tsx:12"));
    assert_eq!(
        h.state().element_source_calls[0],
        ElementSourceRequest {
            chat_id: "chat-1".to_owned(),
            frame_id: "comp-1".to_owned(),
            path: "src/PriceCard.tsx".to_owned(),
            line: Some(12),
        }
    );

    // Trigger HMR on component card and verify locate runs after settle.
    let locates_before = h
        .state()
        .posted_app_commands
        .get("comp-1")
        .map_or(0, |cmds| cmds.iter().filter(|c| matches!(c, AppBridgeCommand::Locate { .. })).count());
    h.update(move |s, tx| {
        s.handle_guest_message(
            GuestPostMessage::App {
                source_instance: instance_id,
                origin: board_origin.to_owned(),
                message: AppBridgeMessage::Hmr,
            },
            Some(tx),
            None,
        );
    });
    h.update(|s, _| s.tick(APP_HMR_LOCATE_SETTLE_MS));
    let locates_after = h
        .state()
        .posted_app_commands
        .get("comp-1")
        .map_or(0, |cmds| cmds.iter().filter(|c| matches!(c, AppBridgeCommand::Locate { .. })).count());
    assert!(locates_after > locates_before, "HMR re-anchors component card comments");
}
