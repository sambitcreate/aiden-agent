//! port-of: renderer/design/app-text-edits.test.tsx

use aiden_design_core::app_frame::AppViewport;
use aiden_design_core::comments::DesignPageElement;
use aiden_design_core::element_chips::{ChipFrameKind, DesignChip, DesignElementChip};
use aiden_design_core::schema::{DesignColorScheme, DesignRect};
use aiden_design_core::text_edit::DesignTextChange;
use aiden_feature_design_mode::app_actions::app_text_edits::{
    APP_TEXT_EDIT_ENTER_MS, AppTextEditEvent, AppTextEditManager, AppTextEditStart, TEXT_EDIT_ADDED, TEXT_EDIT_TOO_LONG,
};
use aiden_feature_design_mode::app_actions::support::{
    DesignChipCrop, DesignCropMime, ElementChipStore, NamedToastStack,
};
use aiden_rune_test::Harness;
use aiden_theme::{AppearanceConfig, SystemAppearance, apply};
use aiden_ui::components::toast_view::toaster;
use aiden_ui::motion::Motion;
use aiden_ui::pal::Pal;
use aiden_ui::toast::ToastId;
use aiden_ui::typo::Type;
use pretty_assertions::assert_eq;
use rune::{Cx, El, col, text};

fn pending_app_text_edit_indicator(key: &str, frame_id: &str, manager: &AppTextEditManager, p: &Pal, t: &Type) -> El {
    let label = if manager.has_pending(frame_id) { "pending" } else { "idle" };
    text(label).key(key.to_owned()).font(t.small).color(p.text2)
}

fn inspected_element() -> DesignElementChip {
    DesignElementChip {
        id: "inspected".to_owned(),
        frame_id: "app-1".to_owned(),
        frame_title: "Home".to_owned(),
        frame_kind: ChipFrameKind::App,
        route: Some("/".to_owned()),
        component_file: None,
        export_name: None,
        file: None,
        viewport: Some(AppViewport { width: 1280, height: 800 }),
        design_width: None,
        look: DesignColorScheme::Light,
        component: Some("Tagline".to_owned()),
        owners: vec!["Home".to_owned()],
        source: Some("src/Home.tsx:8".to_owned()),
        selector: "#tagline".to_owned(),
        tag: "p".to_owned(),
        text: "Ship faster".to_owned(),
    }
}

fn forged_page_element() -> DesignPageElement {
    DesignPageElement {
        selector: "#forged".to_owned(),
        text: "Forged".to_owned(),
        tag: "h1".to_owned(),
        rect: DesignRect { x: 0.0, y: 0.0, w: 10.0, h: 10.0 },
        source_path: None,
        comment_id: None,
        html: None,
    }
}

struct EditEnv {
    manager: AppTextEditManager,
    chips: ElementChipStore,
    toasts: NamedToastStack,
    now_ms: f64,
}

impl EditEnv {
    fn new() -> Self {
        Self {
            manager: AppTextEditManager::new(),
            chips: ElementChipStore::new(),
            toasts: NamedToastStack::new(),
            now_ms: 100.0,
        }
    }

    fn peek_chips(&self, chat_id: &str) -> Vec<DesignChip> {
        self.chips.peek(chat_id).map(|p| p.chips).unwrap_or_default()
    }

    fn peek_crop(&self, chat_id: &str, chip_id: &str) -> Option<DesignChipCrop> {
        self.chips.peek(chat_id).and_then(|mut p| p.crops.remove(chip_id))
    }

    fn start_and_take(&mut self, frame_id: &str, page_key: &str) -> String {
        let ticket = self.chips.ticket("chat-1");
        self.manager.start(
            AppTextEditStart {
                frame_id: frame_id.to_owned(),
                page_key: page_key.to_owned(),
                chat_id: "chat-1".to_owned(),
                workspace_id: "ws-1".to_owned(),
                ticket,
                element: Some(inspected_element()),
                crop_data_url: Some("data:image/png;base64,CROP".to_owned()),
            },
            self.now_ms,
        );
        let Some(req) = self.manager.take_pending(frame_id, page_key, self.now_ms) else {
            panic!("pending request id missing");
        };
        req
    }

    fn edit_start(&mut self, request_id: &str, frame_id: &str, page_key: &str) {
        let _ = self.manager.deliver_event(
            frame_id,
            AppTextEditEvent::EditStart {
                page_key: page_key.to_owned(),
                request_id: request_id.to_owned(),
                element: Some(forged_page_element()),
            },
            &self.chips,
            &mut self.toasts,
            self.now_ms,
        );
    }

    #[allow(clippy::too_many_arguments, reason = "test helper mirrors EditEnd event fields")]
    fn edit_end(
        &mut self,
        request_id: &str,
        frame_id: &str,
        page_key: &str,
        cancelled: bool,
        plain: bool,
        changes: Vec<DesignTextChange>,
        text: Option<String>,
    ) -> aiden_feature_design_mode::app_actions::app_text_edits::AppTextEditOutcome {
        self.manager.deliver_event(
            frame_id,
            AppTextEditEvent::EditEnd {
                page_key: page_key.to_owned(),
                request_id: request_id.to_owned(),
                cancelled,
                plain,
                changes,
                text,
                element: Some(forged_page_element()),
            },
            &self.chips,
            &mut self.toasts,
            self.now_ms,
        )
    }
}

fn default_change() -> Vec<DesignTextChange> {
    vec![DesignTextChange { before: "Ship faster".to_owned(), after: "Ship sooner".to_owned() }]
}

fn env_view(s: &EditEnv, _cx: &mut Cx<EditEnv>) -> El {
    let applied = apply(&AppearanceConfig::default(), SystemAppearance::default());
    let p = Pal::new(&applied);
    let t = Type::of(&applied);
    let m = Motion::new(true);
    col()
        .w_full()
        .h_full()
        .fill(p.window_base)
        .child(pending_app_text_edit_indicator("pending", "app-1", &s.manager, &p, &t))
        .child(toaster(
            s.toasts.stack(),
            800.0,
            std::rc::Rc::new(|st: &mut EditEnv, id: ToastId, _a: &str, _| {
                st.toasts.dismiss(id, st.now_ms);
            }),
            &m,
            &p,
            &t,
        ))
}

/// ts: a plain edit-end adds a text-edit chip with its changes and the inspected element's fields, leaves once, and announces
#[test]
fn plain_edit_end_adds_text_edit_chip_with_inspected_fields_leaves_once_and_announces() {
    let mut env = EditEnv::new();
    let req = env.start_and_take("app-1", "page#1");
    env.edit_start(&req, "app-1", "page#1");
    let out = env.edit_end(&req, "app-1", "page#1", false, true, default_change(), None);

    let chips = env.peek_chips("chat-1");
    assert_eq!(chips.len(), 1);
    match &chips[0] {
        DesignChip::TextEdit(chip) => {
            let mut expected = inspected_element();
            expected.id = chip.element.id.clone();
            assert_eq!(chip.element, expected);
            assert_eq!(chip.changes, Some(default_change()));
            assert_eq!(chip.after, None);
            assert_eq!(
                env.peek_crop("chat-1", &chip.element.id),
                Some(DesignChipCrop { mime_type: DesignCropMime::Png, data: "CROP".to_owned() })
            );
        }
        other => panic!("expected TextEdit chip, got {other:?}"),
    }
    assert!(out.left);
    assert!(out.point_used);
    assert_eq!(out.announced, vec![TEXT_EDIT_ADDED]);
}

/// ts: an edit-end with another request id, from another frame or page load, before edit-start, or with no session, adds nothing
#[test]
fn edit_end_with_wrong_request_frame_page_or_before_start_adds_nothing() {
    let mut env = EditEnv::new();
    let req = env.start_and_take("app-1", "page#1");

    // edit-end before edit-start
    let _ = env.edit_end(&req, "app-1", "page#1", false, true, default_change(), None);
    assert!(env.peek_chips("chat-1").is_empty());

    env.edit_start("another", "app-1", "page#1");
    env.edit_start(&req, "app-2", "page#1");
    env.edit_start(&req, "app-1", "page#2");
    env.edit_start(&req, "app-1", "page#1");

    let o1 = env.edit_end("another", "app-1", "page#1", false, true, default_change(), None);
    let o2 = env.edit_end(&req, "app-2", "page#1", false, true, default_change(), None);
    let o3 = env.edit_end(&req, "app-1", "page#2", false, true, default_change(), None);
    assert!(env.peek_chips("chat-1").is_empty());
    assert!(!o1.left && !o2.left && !o3.left);

    let _ = env.edit_end(&req, "app-1", "page#1", false, true, default_change(), None);
    assert_eq!(env.peek_chips("chat-1").len(), 1);

    // Session is over: repeating adds nothing.
    env.edit_start(&req, "app-1", "page#1");
    let _ = env.edit_end(
        &req,
        "app-1",
        "page#1",
        false,
        true,
        vec![DesignTextChange { before: "Ship faster".to_owned(), after: "Again".to_owned() }],
        None,
    );
    assert_eq!(env.peek_chips("chat-1").len(), 1);
    match &env.peek_chips("chat-1")[0] {
        DesignChip::TextEdit(c) => assert_eq!(c.changes, Some(default_change())),
        other => panic!("unexpected {other:?}"),
    }
}

/// ts: a second edit of the same element replaces the chip and sends no second ask
#[test]
fn second_edit_of_same_element_replaces_chip_and_sends_no_second_ask() {
    let mut env = EditEnv::new();
    let first = env.start_and_take("app-1", "page#1");
    env.edit_start(&first, "app-1", "page#1");
    let out1 = env.edit_end(&first, "app-1", "page#1", false, true, default_change(), None);

    let second = env.start_and_take("app-1", "page#1");
    env.edit_start(&second, "app-1", "page#1");
    let next_changes = vec![DesignTextChange { before: "Ship faster".to_owned(), after: "Ship today".to_owned() }];
    let out2 = env.edit_end(&second, "app-1", "page#1", false, true, next_changes.clone(), None);

    assert_eq!(env.peek_chips("chat-1").len(), 1);
    match &env.peek_chips("chat-1")[0] {
        DesignChip::TextEdit(c) => assert_eq!(c.changes, Some(next_changes)),
        other => panic!("unexpected {other:?}"),
    }
    assert!(out1.point_used);
    assert!(!out2.point_used);
}

/// ts: a non-plain edit-end adds a chip with after and no html
#[test]
fn non_plain_edit_end_adds_chip_with_after_and_no_html() {
    let mut env = EditEnv::new();
    let req = env.start_and_take("app-1", "page#1");
    env.edit_start(&req, "app-1", "page#1");
    let _ = env.edit_end(&req, "app-1", "page#1", false, false, Vec::new(), Some("Ship <b>sooner</b>".to_owned()));

    match &env.peek_chips("chat-1")[0] {
        DesignChip::TextEdit(c) => {
            assert_eq!(c.after.as_deref(), Some("Ship <b>sooner</b>"));
            assert_eq!(c.changes, None);
        }
        other => panic!("unexpected {other:?}"),
    }
}

/// ts: a cancelled or unchanged edit adds nothing and leaves the frame
#[test]
fn cancelled_or_unchanged_edit_adds_nothing_and_leaves_frame() {
    let mut env = EditEnv::new();
    let cancelled = env.start_and_take("app-1", "page#1");
    env.edit_start(&cancelled, "app-1", "page#1");
    let out1 = env.edit_end(&cancelled, "app-1", "page#1", true, true, default_change(), None);

    let unchanged = env.start_and_take("app-1", "page#1");
    env.edit_start(&unchanged, "app-1", "page#1");
    let out2 = env.edit_end(
        &unchanged,
        "app-1",
        "page#1",
        false,
        true,
        vec![DesignTextChange { before: "Ship faster".to_owned(), after: "Ship faster".to_owned() }],
        None,
    );

    assert!(env.peek_chips("chat-1").is_empty());
    assert!(out1.left && out2.left);
    assert!(out1.announced.is_empty() && out2.announced.is_empty());
}

/// ts: a 600-character change shows the too-long toast and adds nothing
#[test]
fn six_hundred_character_change_shows_too_long_toast_and_adds_nothing() {
    let mut h = Harness::mount(EditEnv::new(), env_view, (800.0, 600.0), false);
    let mut announced = Vec::new();
    h.update(|s, _| {
        let req = s.start_and_take("app-1", "page#1");
        s.edit_start(&req, "app-1", "page#1");
        let out = s.edit_end(
            &req,
            "app-1",
            "page#1",
            false,
            true,
            vec![DesignTextChange { before: "Ship faster".to_owned(), after: "x".repeat(600) }],
            None,
        );
        announced = out.announced;
    });
    assert!(h.state().peek_chips("chat-1").is_empty());
    assert_eq!(announced, vec![TEXT_EDIT_TOO_LONG]);
    assert!(h.by_label(TEXT_EDIT_TOO_LONG).is_some());
}

/// ts: leaving the frame while editing asks to commit; the edit-end within 1 s still adds the chip, one after 1 s adds nothing (S187)
#[test]
fn leaving_frame_while_editing_commits_within_1s_and_drops_after_1s() {
    let mut env = EditEnv::new();
    let req = env.start_and_take("app-1", "page#1");
    env.edit_start(&req, "app-1", "page#1");
    assert!(env.manager.leave("app-1", env.now_ms));
    assert!(!env.manager.leave("app-1", env.now_ms));
    env.now_ms += 500.0;
    let out = env.edit_end(&req, "app-1", "page#1", false, true, default_change(), None);
    assert_eq!(env.peek_chips("chat-1").len(), 1);
    assert!(!out.left, "it was already left");

    env.chips.clear("chat-1");
    let late = env.start_and_take("app-1", "page#1");
    env.edit_start(&late, "app-1", "page#1");
    assert!(env.manager.leave("app-1", env.now_ms));
    env.now_ms += 1100.0;
    let _ = env.edit_end(&late, "app-1", "page#1", false, true, default_change(), None);
    assert!(env.peek_chips("chat-1").is_empty());
}

/// ts: a chip clear between Edit text and edit-end makes the add stale (N3)
#[test]
fn chip_clear_between_edit_text_and_edit_end_makes_add_stale() {
    let mut env = EditEnv::new();
    let req = env.start_and_take("app-1", "page#1");
    env.edit_start(&req, "app-1", "page#1");
    env.chips.clear("chat-1");
    let out = env.edit_end(&req, "app-1", "page#1", false, true, default_change(), None);
    assert!(env.peek_chips("chat-1").is_empty());
    assert!(!out.point_used);
    assert!(out.announced.is_empty());
}

/// ts: a pending edit not taken within 1 s, taken on another page load, or outlived by a new page load is dropped
#[test]
fn pending_edit_timeout_wrong_page_load_or_new_page_load_is_dropped() {
    let mut env = EditEnv::new();
    let start_input = |env: &EditEnv| AppTextEditStart {
        frame_id: "app-1".to_owned(),
        page_key: "page#1".to_owned(),
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        ticket: env.chips.ticket("chat-1"),
        element: Some(inspected_element()),
        crop_data_url: None,
    };

    // Timed out after 1 s.
    let s1 = start_input(&env);
    env.manager.start(s1, env.now_ms);
    env.now_ms += APP_TEXT_EDIT_ENTER_MS + 100.0;
    assert_eq!(env.manager.take_pending("app-1", "page#1", env.now_ms), None);

    // Taken on another page load drops the session.
    let s2 = start_input(&env);
    env.manager.start(s2, env.now_ms);
    assert_eq!(env.manager.take_pending("app-1", "page#2", env.now_ms), None);
    assert_eq!(env.manager.take_pending("app-1", "page#1", env.now_ms), None);

    // Taken once, then outlived by a new page load `ready`.
    let s3 = start_input(&env);
    env.manager.start(s3, env.now_ms);
    let req = env.manager.take_pending("app-1", "page#1", env.now_ms).expect("taken once");
    assert_eq!(env.manager.take_pending("app-1", "page#1", env.now_ms), None);
    let _ = env.manager.deliver_event(
        "app-1",
        AppTextEditEvent::Ready { page_key: "page#2".to_owned() },
        &env.chips,
        &mut env.toasts,
        env.now_ms,
    );
    env.edit_start(&req, "app-1", "page#1");
    let _ = env.edit_end(&req, "app-1", "page#1", false, true, default_change(), None);
    assert!(env.peek_chips("chat-1").is_empty());
}

/// ts: a frame showing a pending edit stops showing it once its edit-begin is taken
#[test]
fn frame_showing_pending_edit_stops_showing_it_once_taken() {
    let mut h = Harness::mount(EditEnv::new(), env_view, (800.0, 600.0), false);
    assert_eq!(h.by_key("pending").and_then(|n| n.name().map(str::to_owned)).as_deref(), Some("idle"));
    h.update(|s, _| {
        let ticket = s.chips.ticket("chat-1");
        s.manager.start(
            AppTextEditStart {
                frame_id: "app-1".to_owned(),
                page_key: "page#1".to_owned(),
                chat_id: "chat-1".to_owned(),
                workspace_id: "ws-1".to_owned(),
                ticket,
                element: Some(inspected_element()),
                crop_data_url: None,
            },
            s.now_ms,
        );
    });
    assert_eq!(h.by_key("pending").and_then(|n| n.name().map(str::to_owned)).as_deref(), Some("pending"));
    h.update(|s, _| {
        assert!(s.manager.take_pending("app-1", "page#1", s.now_ms).is_some());
    });
    assert_eq!(h.by_key("pending").and_then(|n| n.name().map(str::to_owned)).as_deref(), Some("idle"));
}
