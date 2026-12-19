//! port-of: renderer/design/app-frame-menus.test.tsx

use std::collections::VecDeque;

use aiden_design_core::app_devices::AppDevice;
use aiden_design_core::app_frame::AppViewport;
use aiden_design_core::element_chips::{ChipFrameKind, DesignChip, DesignElementChip};
use aiden_design_core::schema::{
    DesignAuthor, DesignCanvas, DesignColorScheme, DesignFrame, DesignFrameKind, empty_design_canvas,
};
use aiden_feature_design_mode::app_actions::app_adopt::{
    ADOPT_STILL_FINISHING, AdoptConfirmOpId, AdoptOpenOpId, AdoptPlanFrame, AdoptPlanTrashed, AppAdoptController,
    DesignAdoptPlan, DesignAdoptPlanReply, DesignAdoptRefusal, DesignAdoptRefusalAt, DesignAdoptResult,
    DesignAdoptSuccess, OpenAdoptOutcome, adopt_message, toast_adopt_locked,
};
use aiden_feature_design_mode::app_actions::app_frame_menus::{
    AppDeviceMenuState, AppMoreAction, AppMoreActionOutcome, AppMoreMenuState, AppMoreOptions, app_device_menu,
    app_more_menu, direction_info_of,
};
use aiden_feature_design_mode::app_actions::app_page_actions::AppViewSize;
use aiden_feature_design_mode::app_actions::support::{
    AppToastStackExt, ElementChipStore, FrameFeedbackStore, NamedToastStack,
};
use aiden_keymap::KeyboardPlatform;
use aiden_rune_test::Harness;
use aiden_theme::{AppearanceConfig, SystemAppearance, apply};
use aiden_ui::components::toast_view::toaster;
use aiden_ui::motion::Motion;
use aiden_ui::pal::Pal;
use aiden_ui::toast::ToastId;
use aiden_ui::typo::Type;
use pretty_assertions::assert_eq;
use rune::{Cx, El, TextEdit, Tx, col, el, row, text_input};

use crate::TestCanvasSession;

fn app_frame(id: &str, title: &str, route: &str) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::App, title, "page-1");
    f.w = 640.0;
    f.h = 436.0;
    f.created_by = DesignAuthor::Aiden;
    f.app_root = Some(".".to_owned());
    f.route = Some(route.to_owned());
    f.viewport = Some(AppViewport { width: 1180, height: 800 });
    f.scale = Some(0.5);
    f
}

fn default_app() -> DesignFrame {
    app_frame("app-1", "Pricing", "/pricing")
}

fn directions_canvas() -> DesignCanvas {
    let mut doc = empty_design_canvas();
    doc.revision = 4;
    let o = app_frame("o", "Pricing", "/pricing");
    let mut v2 = app_frame("v2", "Pricing v2", "/pricing-v2");
    v2.variant_of = Some("o".to_owned());
    v2.x = 700.0;
    let mut v3 = app_frame("v3", "Pricing v3", "/pricing-v3");
    v3.variant_of = Some("o".to_owned());
    v3.x = 1400.0;
    doc.frames = vec![o, v2, v3];
    doc
}

fn adopt_plan() -> DesignAdoptPlan {
    DesignAdoptPlan {
        n: 2,
        original: AdoptPlanFrame {
            frame_id: "o".to_owned(),
            route: "/pricing".to_owned(),
            file: "src/routes/pricing.tsx".to_owned(),
        },
        direction: AdoptPlanFrame {
            frame_id: "v2".to_owned(),
            route: "/pricing-v2".to_owned(),
            file: "src/routes/pricing-v2.tsx".to_owned(),
        },
        trashed: vec![
            AdoptPlanTrashed { route: "/pricing-v2".to_owned(), file: "src/routes/pricing-v2.tsx".to_owned() },
            AdoptPlanTrashed { route: "/pricing-v3".to_owned(), file: "src/routes/pricing-v3.tsx".to_owned() },
        ],
        frames: 2,
        views: 1,
    }
}

fn a11y_find<'a>(node: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
    if node.get("key").and_then(serde_json::Value::as_str) == Some(key) {
        return Some(node);
    }
    for child in node.get("children").and_then(serde_json::Value::as_array).into_iter().flatten() {
        if let Some(found) = a11y_find(child, key) {
            return Some(found);
        }
    }
    None
}

fn a11y_has_state(node: &serde_json::Value, state: &str) -> bool {
    node.get("states")
        .and_then(serde_json::Value::as_array)
        .is_some_and(|arr| arr.iter().any(|s| s.as_str() == Some(state)))
}

fn collect_live_nodes<'a>(node: &'a serde_json::Value, out: &mut Vec<&'a serde_json::Value>) {
    let is_live = a11y_has_state(node, "live-polite")
        || a11y_has_state(node, "live-assertive")
        || matches!(node.get("role").and_then(serde_json::Value::as_str), Some("status" | "alert" | "log"));
    if is_live {
        out.push(node);
    }
    for child in node.get("children").and_then(serde_json::Value::as_array).into_iter().flatten() {
        collect_live_nodes(child, out);
    }
}

fn collect_text(node: &serde_json::Value, out: &mut String) {
    if let Some(name) = node.get("name").and_then(serde_json::Value::as_str) {
        out.push_str(name);
    }
    for child in node.get("children").and_then(serde_json::Value::as_array).into_iter().flatten() {
        collect_text(child, out);
    }
}

// ── Device menu harness ──────────────────────────────────────────────────────

struct DeviceState {
    frame: DesignFrame,
    compact: bool,
    menu: AppDeviceMenuState,
    chosen: Vec<AppViewport>,
}

fn device_view(s: &DeviceState, _cx: &mut Cx<DeviceState>) -> El {
    let applied = apply(&AppearanceConfig::default(), SystemAppearance::default());
    let p = Pal::new(&applied);
    let t = Type::of(&applied);
    let m = Motion::new(true);
    col().w_full().h_full().fill(p.window_base).padding(20.0).child(app_device_menu(
        "dev",
        &s.frame,
        s.compact,
        &s.menu,
        |st: &mut DeviceState| &mut st.menu,
        |st, vp, _| st.chosen.push(vp),
        &m,
        &p,
        &t,
    ))
}

fn mount_device(frame: DesignFrame, compact: bool) -> Harness<DeviceState> {
    Harness::mount(
        DeviceState { frame, compact, menu: AppDeviceMenuState::new(), chosen: Vec::new() },
        device_view,
        (800.0, 600.0),
        false,
    )
}

/// ts: the button names the matching device, or the size
#[test]
fn button_names_matching_device_or_size() {
    let mut h = mount_device(default_app(), false);
    let btn = h.by_role("button", "Viewport, 1180 by 800").expect("button");
    assert_eq!(btn.info.text.as_deref().unwrap_or(""), "");
    assert!(h.by_label("1180 × 800").is_some());

    h.update(|s, _| s.frame.viewport = Some(AppViewport { width: 768, height: 1024 }));
    assert!(h.by_role("button", "Viewport, iPad, 768 by 1024").is_some());
    assert!(h.by_label("iPad").is_some());
}

/// ts: choosing a device asks for its size, and the matching one is checked
#[test]
fn choosing_device_asks_for_its_size_and_matching_one_is_checked() {
    let mut f = default_app();
    f.viewport = Some(AppViewport { width: 390, height: 844 });
    let mut h = mount_device(f, false);
    let trigger = h.by_key("dev-trigger").expect("trigger");
    h.click_node(&trigger);

    let items = h.all_by_role("menuitemradio");
    let a11y = h.a11y();
    let summary: Vec<(String, bool)> = items
        .iter()
        .map(|node| {
            let name = node.name().unwrap_or("").to_owned();
            let checked = a11y_find(&a11y, node.key()).is_some_and(|n| a11y_has_state(n, "checked"));
            (name, checked)
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            ("iPhone".to_owned(), true),
            ("iPad".to_owned(), false),
            ("Laptop".to_owned(), false),
            ("Desktop".to_owned(), false),
        ]
    );
    assert!(h.by_label("390 × 844").is_some());
    assert!(h.by_label("768 × 1024").is_some());
    assert!(h.by_label("1280 × 800").is_some());
    assert!(h.by_label("1440 × 900").is_some());

    let ipad = h.by_role("menuitemradio", "iPad").expect("iPad");
    h.click_node(&ipad);
    assert_eq!(h.state().chosen, vec![AppViewport { width: 768, height: 1024 }]);
}

/// ts: Custom… opens with focus in Width, applies whole numbers in range and refuses others
#[test]
fn custom_opens_with_focus_in_width_applies_in_range_and_refuses_others() {
    let mut h = mount_device(default_app(), false);
    assert!(h.click("dev-trigger"));
    let custom = h.by_role("menuitem", "Custom…").expect("Custom");
    h.click_node(&custom);

    assert!(h.by_role("dialog", "Custom viewport").is_some());
    assert_eq!(h.focused().as_deref(), Some("dev-custom-width"));
    assert_eq!(h.state().menu.custom.as_ref().map(|c| c.width.text.as_str()), Some("1180"));
    assert_eq!(h.state().menu.custom.as_ref().map(|c| c.height.text.as_str()), Some("800"));

    for bad in ["150", "4001", "12.5", "abc", ""] {
        h.update(|s, _| {
            if let Some(c) = s.menu.custom.as_mut() {
                c.width = TextEdit::new(bad);
            }
        });
        let a11y = h.a11y();
        let apply = a11y_find(&a11y, "dev-custom-submit").expect("Apply");
        assert!(a11y_has_state(apply, "disabled"), "{bad}");
    }

    h.update(|s, _| {
        if let Some(c) = s.menu.custom.as_mut() {
            c.width = TextEdit::new("150");
        }
    });
    assert!(h.by_label("200–4000").is_some());
    let a11y = h.a11y();
    let width_node = a11y_find(&a11y, "dev-custom-width").expect("Width");
    assert!(a11y_has_state(width_node, "invalid"));

    h.update(|s, _| {
        if let Some(c) = s.menu.custom.as_mut() {
            c.width = TextEdit::new("500");
            c.height = TextEdit::new("900");
        }
    });
    let a11y = h.a11y();
    let apply_node = a11y_find(&a11y, "dev-custom-submit").expect("Apply");
    assert!(!a11y_has_state(apply_node, "disabled"));
    assert!(h.click("dev-custom-submit"));
    assert_eq!(h.state().chosen, vec![AppViewport { width: 500, height: 900 }]);
    assert!(h.by_role("dialog", "Custom viewport").is_none());
}

/// ts: closing Custom returns focus to the device button
#[test]
fn closing_custom_returns_focus_to_device_button() {
    let mut h = mount_device(default_app(), false);
    assert!(h.click("dev-trigger"));
    let custom = h.by_role("menuitem", "Custom…").expect("Custom");
    h.click_node(&custom);
    assert!(h.by_role("dialog", "Custom viewport").is_some());
    assert!(h.click("dev-custom-cancel"));
    assert!(h.by_role("dialog", "Custom viewport").is_none());
    assert_eq!(h.focused().as_deref(), Some("dev-trigger"));
    assert!(h.state().chosen.is_empty());

    // Escape does the same.
    assert!(h.click("dev-trigger"));
    let custom = h.by_role("menuitem", "Custom…").expect("Custom");
    h.click_node(&custom);
    assert_eq!(h.focused().as_deref(), Some("dev-custom-width"));
    h.press("Escape");
    assert!(h.by_role("dialog", "Custom viewport").is_none());
    assert_eq!(h.focused().as_deref(), Some("dev-trigger"));
}

/// ts: a narrow frame's device button is an icon with its name, and a locked frame's is off
#[test]
fn narrow_frames_device_button_is_icon_and_locked_frames_is_off() {
    let mut h = mount_device(default_app(), true);
    let btn = h.by_role("button", "Viewport, 1180 by 800").expect("button");
    assert_eq!(btn.info.text.as_deref().unwrap_or(""), "");
    assert!(h.by_label("1180 × 800").is_none());

    h.update(|s, _| {
        s.compact = false;
        s.frame.locked = Some(true);
    });
    let a11y = h.a11y();
    let trigger = a11y_find(&a11y, "dev-trigger").expect("trigger");
    assert!(a11y_has_state(trigger, "disabled"));
}

// ── More menu & Adopt harness ────────────────────────────────────────────────

struct MoreState {
    doc: DesignCanvas,
    frame_id: String,
    options: AppMoreOptions,
    menu: AppMoreMenuState,
    adopt: AppAdoptController,
    session: TestCanvasSession,
    writes: FrameFeedbackStore,
    chips: ElementChipStore,
    toasts: NamedToastStack,
    composer_edit: TextEdit,
    has_composer: bool,
    calls: Vec<AppMoreAction>,
    plan_replies: VecDeque<Option<DesignAdoptPlanReply>>,
    adopt_replies: VecDeque<Option<DesignAdoptResult>>,
    pending_plan_ops: VecDeque<AdoptOpenOpId>,
    pending_adopt_ops: VecDeque<AdoptConfirmOpId>,
    plan_count: usize,
    explore_returns: bool,
    now_ms: f64,
}

impl MoreState {
    fn new_basic(frame: DesignFrame) -> Self {
        let mut doc = empty_design_canvas();
        doc.revision = 1;
        let frame_id = frame.id.clone();
        doc.frames = vec![frame];
        let session = TestCanvasSession::new("chat-1", "workspace-1", doc.clone());
        Self {
            doc,
            frame_id,
            options: AppMoreOptions { platform: KeyboardPlatform::Darwin, ..Default::default() },
            menu: AppMoreMenuState::new(),
            adopt: AppAdoptController::new("chat-1", "workspace-1", KeyboardPlatform::Darwin),
            session,
            writes: FrameFeedbackStore::new(),
            chips: ElementChipStore::new(),
            toasts: NamedToastStack::new(),
            composer_edit: TextEdit::new(""),
            has_composer: false,
            calls: Vec::new(),
            plan_replies: VecDeque::new(),
            adopt_replies: VecDeque::new(),
            pending_plan_ops: VecDeque::new(),
            pending_adopt_ops: VecDeque::new(),
            plan_count: 0,
            explore_returns: false,
            now_ms: 100.0,
        }
    }

    fn new_adopt(doc: DesignCanvas, frame_id: &str, compact: bool) -> Self {
        let dir = direction_info_of(&doc, frame_id);
        let session = TestCanvasSession::new("chat-1", "workspace-1", doc.clone());
        Self {
            doc,
            frame_id: frame_id.to_owned(),
            options: AppMoreOptions {
                platform: KeyboardPlatform::Darwin,
                compact,
                has_explore: true,
                has_adopt: true,
                direction: dir,
                composer_input_key: Some("composer-input".to_owned()),
                ..Default::default()
            },
            menu: AppMoreMenuState::new(),
            adopt: AppAdoptController::new("chat-1", "workspace-1", KeyboardPlatform::Darwin),
            session,
            writes: FrameFeedbackStore::new(),
            chips: ElementChipStore::new(),
            toasts: NamedToastStack::new(),
            composer_edit: TextEdit::new(""),
            has_composer: true,
            calls: Vec::new(),
            plan_replies: VecDeque::new(),
            adopt_replies: VecDeque::new(),
            pending_plan_ops: VecDeque::new(),
            pending_adopt_ops: VecDeque::new(),
            plan_count: 0,
            explore_returns: false,
            now_ms: 100.0,
        }
    }

    fn resolve_next_plan(&mut self, reply: DesignAdoptPlanReply, tx: &mut Tx) {
        if let Some(op) = self.pending_plan_ops.pop_front() {
            self.adopt.resolve_plan_reply(op, reply, self.session.doc());
            let header_connected = self.options.direction.is_some() && !self.options.compact;
            self.menu.sync_adopt("more", &self.frame_id, self.adopt.state(), header_connected, false, tx);
        }
    }

    fn resolve_next_adopt(&mut self, reply: DesignAdoptResult, tx: &mut Tx) {
        if let Some(op) = self.pending_adopt_ops.pop_front() {
            let fx = self.adopt.resolve_adopt_reply(
                op,
                reply,
                &self.session.doc,
                &self.session.history,
                &self.session.person_steps,
                &mut self.writes,
                &mut self.toasts,
                self.now_ms,
            );
            let header_connected = self.options.direction.is_some() && !self.options.compact;
            self.menu.apply_adopt_effects(
                "more",
                &self.frame_id,
                &fx,
                self.adopt.state(),
                header_connected,
                Some("canvas-region"),
                tx,
            );
        }
    }
}

fn handle_more_action(s: &mut MoreState, action: AppMoreAction, tx: &mut Tx) -> AppMoreActionOutcome {
    s.calls.push(action.clone());
    match action {
        AppMoreAction::Explore => AppMoreActionOutcome { opened: false, to_composer: s.explore_returns },
        AppMoreAction::AdoptLocked { frame_id } => {
            toast_adopt_locked(&mut s.toasts, &frame_id, s.now_ms);
            AppMoreActionOutcome::default()
        }
        AppMoreAction::OpenAdopt { opener } => {
            let out = s.adopt.open_adopt(&s.frame_id, opener, s.session.doc(), &mut s.toasts, s.now_ms);
            match out {
                OpenAdoptOutcome::Opened(op) => {
                    let req = s.adopt.resolve_open_flush(op, true, &mut s.toasts, s.now_ms);
                    if req.is_some() {
                        s.plan_count += 1;
                        match s.plan_replies.pop_front() {
                            Some(None) => {
                                // Deferred plan reply: test resolves explicitly.
                                s.pending_plan_ops.push_back(op);
                            }
                            Some(Some(reply)) => {
                                s.adopt.resolve_plan_reply(op, reply, s.session.doc());
                            }
                            None => {
                                s.adopt.resolve_plan_reply(
                                    op,
                                    DesignAdoptPlanReply::Plan(adopt_plan()),
                                    s.session.doc(),
                                );
                            }
                        }
                    }
                    let header_connected = s.options.direction.is_some() && !s.options.compact;
                    s.menu.sync_adopt("more", &s.frame_id, s.adopt.state(), header_connected, false, tx);
                    AppMoreActionOutcome { opened: true, to_composer: false }
                }
                OpenAdoptOutcome::FocusedExisting => {
                    let header_connected = s.options.direction.is_some() && !s.options.compact;
                    s.menu.sync_adopt("more", &s.frame_id, s.adopt.state(), header_connected, false, tx);
                    AppMoreActionOutcome { opened: true, to_composer: false }
                }
                OpenAdoptOutcome::NotOpened => AppMoreActionOutcome { opened: false, to_composer: false },
            }
        }
        AppMoreAction::ConfirmAdopt => {
            if let Some(op) = s.adopt.confirm_adopt(s.session.doc(), &mut s.writes, s.now_ms)
                && s.adopt.resolve_confirm_flush(op, true, &mut s.writes, &mut s.toasts, s.now_ms).is_some()
            {
                match s.adopt_replies.pop_front() {
                    Some(None) => {
                        s.pending_adopt_ops.push_back(op);
                    }
                    Some(Some(reply)) => {
                        s.pending_adopt_ops.push_back(op);
                        s.resolve_next_adopt(reply, tx);
                    }
                    None => {
                        s.pending_adopt_ops.push_back(op);
                        s.resolve_next_adopt(
                            DesignAdoptResult::Adopted(DesignAdoptSuccess {
                                original: "src/routes/pricing.tsx".to_owned(),
                                trashed: vec!["a".to_owned(), "b".to_owned()],
                                original_frame_id: "o".to_owned(),
                                removed: vec!["v2".to_owned(), "v3".to_owned()],
                                revision: 5,
                                n: 2,
                            }),
                            tx,
                        );
                    }
                }
            }
            AppMoreActionOutcome::default()
        }
        AppMoreAction::AskAidenToAdopt => {
            let moved = s.adopt.ask_aiden_to_adopt(s.session.doc(), &s.chips, &mut |_| {}, &mut s.toasts, s.now_ms);
            AppMoreActionOutcome { opened: false, to_composer: moved }
        }
        AppMoreAction::CloseAdopt => {
            s.adopt.close_adopt();
            AppMoreActionOutcome::default()
        }
        _ => AppMoreActionOutcome::default(),
    }
}

fn more_view(s: &MoreState, _cx: &mut Cx<MoreState>) -> El {
    let applied = apply(&AppearanceConfig::default(), SystemAppearance::default());
    let p = Pal::new(&applied);
    let t = Type::of(&applied);
    let m = Motion::new(true);
    let frame = s.doc.frames.iter().find(|f| f.id == s.frame_id).cloned().unwrap_or_else(default_app);
    let mut root = col()
        .w_full()
        .h_full()
        .fill(p.window_base)
        .padding(20.0)
        .gap(12.0)
        .child(el().key("canvas-region").role("region").label("Canvas").focusable(true).size(20.0, 20.0));
    if s.has_composer {
        root = root.child(
            text_input(&s.composer_edit, t.regular)
                .key("composer-input")
                .label("Message")
                .on_edit(|st: &mut MoreState| &mut st.composer_edit),
        );
    }
    root = root.child(row().w_full().justify_end().child(app_more_menu(
        "more",
        &frame,
        &s.options,
        &s.menu,
        s.adopt.state(),
        |st: &mut MoreState| &mut st.menu,
        handle_more_action,
        &m,
        &p,
        &t,
    )));
    root = root.child(toaster(
        s.toasts.stack(),
        900.0,
        std::rc::Rc::new(|st: &mut MoreState, id: ToastId, _a: &str, _| {
            st.toasts.dismiss(id, st.now_ms);
        }),
        &m,
        &p,
        &t,
    ));
    root
}

fn mount_more(state: MoreState) -> Harness<MoreState> {
    Harness::mount(state, more_view, (900.0, 700.0), false)
}

fn open_adopt_from_more(h: &mut Harness<MoreState>) {
    assert!(h.click("more-trigger"));
    let Some(item) = h.by_role("menuitem", "Adopt v2…") else {
        panic!("Adopt v2… menuitem missing");
    };
    h.click_node(&item);
    assert!(h.by_role("alertdialog", "Adopt v2 into /pricing?").is_some());
    assert_eq!(h.focused().as_deref(), Some("more-cancel"));
}

fn open_adopt_from_header(h: &mut Harness<MoreState>) {
    h.focus("more-header-adopt");
    assert!(h.click("more-header-adopt"));
    assert!(h.by_role("alertdialog", "Adopt v2 into /pricing?").is_some());
    assert_eq!(h.focused().as_deref(), Some("more-cancel"));
}

/// ts: More lists the four actions, and Add view at width offers the devices and Custom…
#[test]
fn more_lists_four_actions_and_add_view_offers_devices_and_custom() {
    let mut h = mount_more(MoreState::new_basic(default_app()));
    assert!(h.click("more-trigger"));
    let names: Vec<String> = h.all_by_role("menuitem").iter().filter_map(|n| n.name().map(str::to_owned)).collect();
    assert_eq!(
        names,
        vec!["Add view at width", "Duplicate page as variant", "Move page file to Trash…", "Remove from canvas",]
    );
    let a11y = h.a11y();
    let dup = a11y_find(&a11y, "more-menu-duplicate").expect("duplicate");
    assert_eq!(dup.get("shortcut").and_then(serde_json::Value::as_str), Some("Meta+D"));
    let dup_node = h.by_role("menuitem", "Duplicate page as variant").expect("dup");
    h.click_node(&dup_node);
    assert_eq!(h.state().calls, vec![AppMoreAction::Duplicate]);

    assert!(h.click("more-trigger"));
    h.update(|s, _| s.menu.menu.highlighted = Some(0));
    h.focus("more-menu-add-view");
    h.press("ArrowRight");
    let ipad = h.by_role("menuitem", "iPad").expect("iPad");
    h.click_node(&ipad);
    assert_eq!(
        h.state().calls,
        vec![AppMoreAction::Duplicate, AppMoreAction::AddView(AppViewSize::Device(AppDevice::Tablet))]
    );
}

/// ts: 5a: Check consistency shows in More only when the canvas offers it, and checks this frame
#[test]
fn check_consistency_shows_in_more_only_when_offered() {
    let mut h = mount_more(MoreState::new_basic(default_app()));
    assert!(h.click("more-trigger"));
    assert!(h.by_role("menuitem", "Check consistency").is_none());

    let mut st = MoreState::new_basic(default_app());
    st.options.has_check_consistency = true;
    let mut h2 = mount_more(st);
    assert!(h2.click("more-trigger"));
    let check = h2.by_role("menuitem", "Check consistency").expect("Check consistency");
    h2.click_node(&check);
    assert_eq!(h2.state().calls, vec![AppMoreAction::CheckConsistency]);
}

/// ts: Add view at width ▸ Custom… adds a view of a typed size
#[test]
fn add_view_at_width_custom_adds_view_of_typed_size() {
    let mut h = mount_more(MoreState::new_basic(default_app()));
    assert!(h.click("more-trigger"));
    h.update(|s, _| s.menu.menu.highlighted = Some(0));
    h.focus("more-menu-add-view");
    h.press("ArrowRight");
    let custom = h.by_role("menuitem", "Custom…").expect("Custom");
    h.click_node(&custom);
    assert!(h.by_role("dialog", "Add view at width").is_some());
    h.update(|s, _| {
        if let Some(aiden_feature_design_mode::app_actions::app_frame_menus::AppMoreLayer::Custom(f)) =
            s.menu.layer.as_mut()
        {
            f.width = TextEdit::new("500");
        }
    });
    assert!(h.click("more-custom-submit"));
    assert_eq!(
        h.state().calls,
        vec![AppMoreAction::AddView(AppViewSize::Custom(AppViewport { width: 500, height: 800 }))]
    );
}

/// ts: Move page file to Trash asks first, with focus on Cancel
#[test]
fn move_page_file_to_trash_asks_first_with_focus_on_cancel() {
    let mut h = mount_more(MoreState::new_basic(default_app()));
    assert!(h.click("more-trigger"));
    let trash = h.by_role("menuitem", "Move page file to Trash…").expect("Trash");
    h.click_node(&trash);
    let dialog = h.by_role("alertdialog", "Move page file to Trash").expect("alertdialog");
    let a11y = h.a11y();
    let dnode = a11y_find(&a11y, dialog.key()).expect("dialog node");
    let mut txt = String::new();
    collect_text(dnode, &mut txt);
    assert!(txt.contains("/pricing"));
    assert!(txt.contains("You can undo this"));
    assert_eq!(h.focused().as_deref(), Some("more-cancel"));

    assert!(h.click("more-cancel"));
    assert!(h.by_role("alertdialog", "Move page file to Trash").is_none());
    assert_eq!(h.focused().as_deref(), Some("more-trigger"));
    assert!(h.state().calls.is_empty());

    assert!(h.click("more-trigger"));
    let trash = h.by_role("menuitem", "Move page file to Trash…").expect("Trash");
    h.click_node(&trash);
    assert!(h.click("more-trash-confirm"));
    assert_eq!(h.state().calls, vec![AppMoreAction::Trash]);
}

/// ts: a locked frame's More actions are off
#[test]
fn locked_frames_more_actions_are_off() {
    let mut f = default_app();
    f.locked = Some(true);
    let mut h = mount_more(MoreState::new_basic(f));
    assert!(h.click("more-trigger"));
    let a11y = h.a11y();
    let items = h.all_by_role("menuitem");
    assert!(!items.is_empty());
    for item in items {
        let node = a11y_find(&a11y, item.key()).expect("item");
        assert!(a11y_has_state(node, "disabled"), "item {}", item.key());
    }
}

/// ts: a direction's More menu has Explore 3 directions and Adopt v2…; the original's has Explore only
#[test]
fn directions_more_menu_has_explore_and_adopt_original_has_explore_only() {
    let mut h = mount_more(MoreState::new_adopt(directions_canvas(), "v2", false));
    assert!(h.click("more-trigger"));
    let items: Vec<String> = h.all_by_role("menuitem").iter().filter_map(|n| n.name().map(str::to_owned)).collect();
    assert_eq!(&items[1..4], &["Explore 3 directions", "Adopt v2…", "Duplicate page as variant"]);

    let mut h_orig = mount_more(MoreState::new_adopt(directions_canvas(), "o", false));
    assert!(h_orig.click("more-trigger"));
    assert!(h_orig.by_role("menuitem", "Explore 3 directions").is_some());
    assert!(h_orig.all_by_role("menuitem").iter().all(|n| !n.name().unwrap_or("").starts_with("Adopt")));
}

/// ts: Adopt v2… opens an alertdialog titled Adopt v2 into /pricing? with Cancel focused, the checking line, then the file list as text
#[test]
fn adopt_v2_opens_alertdialog_with_checking_line_then_file_list() {
    let mut st = MoreState::new_adopt(directions_canvas(), "v2", false);
    st.plan_replies.push_back(None);
    let mut h = mount_more(st);
    open_adopt_from_more(&mut h);

    let dialog = h.by_role("alertdialog", "Adopt v2 into /pricing?").expect("dialog");
    assert!(h.by_role("heading", "Adopt v2 into /pricing?").is_some());
    assert!(h.by_label("Checking the page files…").is_some());

    h.update(|s, tx| s.resolve_next_plan(DesignAdoptPlanReply::Plan(adopt_plan()), tx));
    let a11y = h.a11y();
    let dnode = a11y_find(&a11y, dialog.key()).expect("dialog");
    let mut text = String::new();
    collect_text(dnode, &mut text);
    assert!(text.contains("src/routes/pricing.tsx gets v2's code."));
    assert!(text.contains("To the Trash:"));
    assert!(h.by_role("listitem", "src/routes/pricing-v2.tsx").is_some());
    assert!(h.by_role("listitem", "src/routes/pricing-v3.tsx").is_some());
    assert!(text.contains("2 frames leave the canvas. Views of /pricing stay."));
    assert!(text.contains("You can undo this."));
    assert!(h.by_role("button", "Adopt v2").is_some());
}

/// ts: round 1 (m3): one polite live region holds the text from checking to the plan, a changed plan, or a refusal, and no other region announces
#[test]
fn one_polite_live_region_holds_text_across_checking_ready_changed_and_refused() {
    let mut st = MoreState::new_adopt(directions_canvas(), "v2", false);
    st.plan_replies.push_back(None);
    st.plan_replies.push_back(None);
    let mut changed_plan = adopt_plan();
    changed_plan.trashed.truncate(1);
    changed_plan.frames = 1;
    st.adopt_replies.push_back(Some(DesignAdoptResult::Error {
        error: DesignAdoptRefusal::Changed,
        plan: Some(changed_plan),
        at: None,
        unrestored: Vec::new(),
    }));
    let mut h = mount_more(st);

    open_adopt_from_header(&mut h);
    let live_keys = |h: &Harness<MoreState>| -> Vec<(String, String)> {
        let a11y = h.a11y();
        let dnode = a11y_find(&a11y, "more-popover").expect("dialog");
        let mut live = Vec::new();
        collect_live_nodes(dnode, &mut live);
        live.into_iter()
            .map(|n| {
                let k = n.get("key").and_then(serde_json::Value::as_str).unwrap_or("").to_owned();
                let mut t = String::new();
                collect_text(n, &mut t);
                (k, t)
            })
            .collect()
    };

    let checking_live = live_keys(&h);
    assert_eq!(checking_live.len(), 1);
    assert_eq!(checking_live[0].0, "more-live-text");

    h.update(|s, tx| s.resolve_next_plan(DesignAdoptPlanReply::Plan(adopt_plan()), tx));
    let ready_live = live_keys(&h);
    assert_eq!(ready_live.len(), 1);
    assert_eq!(ready_live[0].0, "more-live-text");
    assert!(ready_live[0].1.contains("gets v2's code"));

    let confirm = h.by_role("button", "Adopt v2").expect("Adopt v2");
    h.click_node(&confirm);
    let changed_live = live_keys(&h);
    assert_eq!(changed_live.len(), 1);
    assert_eq!(changed_live[0].0, "more-live-text");
    assert!(changed_live[0].1.starts_with("The page's files changed. Check the list again."));

    h.press("Escape");
    assert!(h.by_role("alertdialog", "Adopt v2 into /pricing?").is_none());

    open_adopt_from_header(&mut h);
    h.update(|s, tx| {
        s.resolve_next_plan(
            DesignAdoptPlanReply::Refused {
                error: DesignAdoptRefusal::NoFile,
                at: Some(DesignAdoptRefusalAt { route: Some("/pricing-v3".to_owned()), file: None }),
            },
            tx,
        );
    });
    let refused_live = live_keys(&h);
    assert_eq!(refused_live.len(), 1);
    assert_eq!(refused_live[0].0, "more-live-text");
    assert_eq!(refused_live[0].1, "No single file in the app makes /pricing-v3.");
}

/// ts: Cancel has focus while checking, and still has it when the plan arrives
#[test]
fn cancel_has_focus_while_checking_and_still_has_it_when_plan_arrives() {
    let mut st = MoreState::new_adopt(directions_canvas(), "v2", false);
    st.plan_replies.push_back(None);
    let mut h = mount_more(st);
    open_adopt_from_header(&mut h);
    assert_eq!(h.focused().as_deref(), Some("more-cancel"));
    h.update(|s, tx| s.resolve_next_plan(DesignAdoptPlanReply::Plan(adopt_plan()), tx));
    assert!(h.by_role("button", "Adopt v2").is_some());
    assert_eq!(h.focused().as_deref(), Some("more-cancel"));
}

/// ts: opened from More, the dialog keeps focus on Cancel after the menu closes
#[test]
fn opened_from_more_dialog_keeps_focus_on_cancel_after_menu_closes() {
    let mut h = mount_more(MoreState::new_adopt(directions_canvas(), "v2", false));
    open_adopt_from_more(&mut h);
    assert!(h.by_role("button", "Adopt v2").is_some());
    assert_eq!(h.focused().as_deref(), Some("more-cancel"));
}

/// ts: a refusal shows its sentence and Ask Aiden to adopt; io shows no Ask Aiden
#[test]
fn refusal_shows_sentence_and_ask_aiden_io_shows_no_ask_aiden() {
    let mut st = MoreState::new_adopt(directions_canvas(), "v2", false);
    st.plan_replies
        .push_back(Some(DesignAdoptPlanReply::Refused { error: DesignAdoptRefusal::RelativeImports, at: None }));
    st.plan_replies.push_back(Some(DesignAdoptPlanReply::Refused { error: DesignAdoptRefusal::Io, at: None }));
    let mut h = mount_more(st);

    open_adopt_from_more(&mut h);
    assert!(h.by_label("This direction imports files beside it, which would break in the page's folder.").is_some());
    assert!(h.by_role("button", "Ask Aiden to adopt").is_some());
    assert!(h.by_role("button", "Adopt v2").is_none());
    assert!(h.click("more-cancel"));
    assert!(h.by_role("alertdialog", "Adopt v2 into /pricing?").is_none());

    open_adopt_from_more(&mut h);
    assert!(h.by_label("The page's files couldn't be changed.").is_some());
    assert!(h.by_role("button", "Ask Aiden to adopt").is_none());
}

/// ts: Esc closes the dialog and returns focus to More; confirming leaves focus with the canvas
#[test]
fn esc_closes_dialog_returns_focus_to_more_confirming_leaves_focus_with_canvas() {
    let mut st = MoreState::new_adopt(directions_canvas(), "v2", false);
    st.adopt_replies.push_back(None);
    let mut h = mount_more(st);

    open_adopt_from_more(&mut h);
    h.press("Escape");
    assert!(h.by_role("alertdialog", "Adopt v2 into /pricing?").is_none());
    assert_eq!(h.focused().as_deref(), Some("more-trigger"));

    open_adopt_from_more(&mut h);
    let confirm = h.by_role("button", "Adopt v2").expect("Adopt v2");
    h.click_node(&confirm);
    let adopting = h.by_role("button", "Adopting…").expect("Adopting…");
    let a11y = h.a11y();
    assert!(a11y_has_state(a11y_find(&a11y, adopting.key()).expect("adopting"), "disabled"));
    assert_eq!(h.focused().as_deref(), Some("more-cancel"));

    h.update(|s, tx| {
        s.resolve_next_adopt(
            DesignAdoptResult::Adopted(DesignAdoptSuccess {
                original: "src/routes/pricing.tsx".to_owned(),
                trashed: vec!["a".to_owned()],
                original_frame_id: "o".to_owned(),
                removed: vec!["v2".to_owned()],
                revision: 5,
                n: 2,
            }),
            tx,
        );
    });
    assert!(h.by_role("alertdialog", "Adopt v2 into /pricing?").is_none());
    assert_eq!(h.focused().as_deref(), Some("canvas-region"));
}

/// ts: Cancel while adopting, and closing after an error, return focus to the opener; a confirmed success leaves it on the canvas
#[test]
fn cancel_while_adopting_and_error_return_focus_to_opener() {
    let mut st = MoreState::new_adopt(directions_canvas(), "v2", false);
    st.adopt_replies.push_back(None);
    st.adopt_replies.push_back(Some(DesignAdoptResult::Error {
        error: DesignAdoptRefusal::Locked,
        plan: None,
        at: None,
        unrestored: Vec::new(),
    }));
    let mut h = mount_more(st);

    open_adopt_from_header(&mut h);
    let confirm = h.by_role("button", "Adopt v2").expect("Adopt v2");
    h.click_node(&confirm);
    assert!(h.click("more-cancel"));
    assert!(h.by_role("alertdialog", "Adopt v2 into /pricing?").is_none());
    assert_eq!(h.focused().as_deref(), Some("more-header-adopt"));

    // Late success does not move focus away from header button.
    h.update(|s, tx| {
        s.resolve_next_adopt(
            DesignAdoptResult::Adopted(DesignAdoptSuccess {
                original: "f".to_owned(),
                trashed: vec!["a".to_owned()],
                original_frame_id: "o".to_owned(),
                removed: vec!["v2".to_owned()],
                revision: 5,
                n: 2,
            }),
            tx,
        );
    });
    assert_eq!(h.focused().as_deref(), Some("more-header-adopt"));

    open_adopt_from_more(&mut h);
    let confirm = h.by_role("button", "Adopt v2").expect("Adopt v2");
    h.click_node(&confirm);
    assert!(h.by_role("alertdialog", "Adopt v2 into /pricing?").is_none());
    assert_eq!(h.focused().as_deref(), Some("more-trigger"));
}

/// ts: after a programmatic close (success or error), a second More ▸ Adopt v2… still keeps focus on Cancel
#[test]
fn after_programmatic_close_second_more_adopt_still_keeps_focus_on_cancel() {
    let mut st = MoreState::new_adopt(directions_canvas(), "v2", false);
    st.adopt_replies.push_back(Some(DesignAdoptResult::Error {
        error: DesignAdoptRefusal::Locked,
        plan: None,
        at: None,
        unrestored: Vec::new(),
    }));
    let mut h = mount_more(st);

    open_adopt_from_more(&mut h);
    let confirm = h.by_role("button", "Adopt v2").expect("Adopt v2");
    h.click_node(&confirm);
    assert!(h.by_role("alertdialog", "Adopt v2 into /pricing?").is_none());

    open_adopt_from_more(&mut h);
    assert!(h.by_role("button", "Adopt v2").is_some());
    assert_eq!(h.focused().as_deref(), Some("more-cancel"));

    let confirm2 = h.by_role("button", "Adopt v2").expect("Adopt v2");
    h.click_node(&confirm2);
    assert!(h.by_role("alertdialog", "Adopt v2 into /pricing?").is_none());

    open_adopt_from_more(&mut h);
    assert_eq!(h.focused().as_deref(), Some("more-cancel"));
}

/// ts: Esc and an error on a header-opened dialog return focus to the header button, after adoptState is already null
#[test]
fn esc_and_error_on_header_opened_dialog_return_focus_to_header_button() {
    let mut st = MoreState::new_adopt(directions_canvas(), "v2", false);
    st.adopt_replies.push_back(Some(DesignAdoptResult::Error {
        error: DesignAdoptRefusal::Io,
        plan: None,
        at: None,
        unrestored: Vec::new(),
    }));
    let mut h = mount_more(st);

    open_adopt_from_header(&mut h);
    h.press("Escape");
    assert!(h.by_role("alertdialog", "Adopt v2 into /pricing?").is_none());
    assert_eq!(h.focused().as_deref(), Some("more-header-adopt"));

    open_adopt_from_header(&mut h);
    let confirm = h.by_role("button", "Adopt v2").expect("Adopt v2");
    h.click_node(&confirm);
    assert!(h.by_role("alertdialog", "Adopt v2 into /pricing?").is_none());
    assert_eq!(h.focused().as_deref(), Some("more-header-adopt"));
}

/// ts: a header-opened dialog whose button folded away (compact) anchors to and returns focus to More
#[test]
fn header_opened_dialog_whose_button_folded_away_anchors_and_returns_focus_to_more() {
    let mut h = mount_more(MoreState::new_adopt(directions_canvas(), "v2", false));
    open_adopt_from_header(&mut h);
    let under_header_x = h.by_key("more-popover").expect("popover").info.rect[0];
    h.press("Escape");
    assert!(h.by_role("alertdialog", "Adopt v2 into /pricing?").is_none());

    open_adopt_from_more(&mut h);
    let under_more_x = h.by_key("more-popover").expect("popover").info.rect[0];
    assert!(
        under_more_x > under_header_x,
        "from More ({under_more_x}) sits further right than from header ({under_header_x})"
    );
    h.press("Escape");

    // Open from header, then fold frame to compact.
    open_adopt_from_header(&mut h);
    h.update(|s, _| s.options.compact = true);
    let moved_x = h.by_key("more-popover").expect("popover").info.rect[0];
    assert!(moved_x < under_more_x + 1.0 && moved_x > under_header_x - 1.0);
    h.press("Escape");
    assert!(h.by_role("alertdialog", "Adopt v2 into /pricing?").is_none());
    assert_eq!(h.focused().as_deref(), Some("more-trigger"));
}

/// ts: Ask Aiden to adopt leaves focus in the composer; when the chip store is full, focus returns to the opener
#[test]
fn ask_aiden_to_adopt_leaves_focus_in_composer_or_returns_to_opener_when_full() {
    let mut st = MoreState::new_adopt(directions_canvas(), "v2", false);
    st.plan_replies.push_back(Some(DesignAdoptPlanReply::Refused { error: DesignAdoptRefusal::Layout, at: None }));
    st.plan_replies.push_back(Some(DesignAdoptPlanReply::Refused { error: DesignAdoptRefusal::Layout, at: None }));
    let mut h = mount_more(st);

    open_adopt_from_header(&mut h);
    let ask = h.by_role("button", "Ask Aiden to adopt").expect("Ask Aiden");
    h.click_node(&ask);
    assert!(h.by_role("alertdialog", "Adopt v2 into /pricing?").is_none());
    assert_eq!(h.focused().as_deref(), Some("composer-input"));

    // Fill chip store with 8 element chips.
    h.update(|s, _| {
        s.chips.clear("chat-1");
        for idx in 0..8 {
            let _ = s.chips.add(
                "chat-1",
                "workspace-1",
                DesignChip::Element(DesignElementChip {
                    id: format!("e{idx}"),
                    frame_id: "o".to_owned(),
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
                    selector: format!("#e{idx}"),
                    tag: "section".to_owned(),
                    text: String::new(),
                }),
                None,
                None,
            );
        }
    });
    open_adopt_from_more(&mut h);
    let ask2 = h.by_role("button", "Ask Aiden to adopt").expect("Ask Aiden");
    h.click_node(&ask2);
    assert!(h.by_role("alertdialog", "Adopt v2 into /pricing?").is_none());
    assert_eq!(h.focused().as_deref(), Some("more-trigger"));
}

/// ts: a second open after Ask Aiden or a confirm doesn't reuse a dirty opener or confirmed flag
#[test]
fn second_open_after_ask_aiden_or_confirm_does_not_reuse_dirty_flags() {
    let mut st = MoreState::new_adopt(directions_canvas(), "v2", false);
    st.plan_replies.push_back(Some(DesignAdoptPlanReply::Refused { error: DesignAdoptRefusal::Layout, at: None }));
    let mut h = mount_more(st);

    open_adopt_from_header(&mut h);
    let ask = h.by_role("button", "Ask Aiden to adopt").expect("Ask Aiden");
    h.click_node(&ask);
    assert!(h.by_role("alertdialog", "Adopt v2 into /pricing?").is_none());

    open_adopt_from_more(&mut h);
    h.press("Escape");
    assert!(h.by_role("alertdialog", "Adopt v2 into /pricing?").is_none());
    assert_eq!(h.focused().as_deref(), Some("more-trigger"));

    open_adopt_from_more(&mut h);
    let confirm = h.by_role("button", "Adopt v2").expect("Adopt v2");
    h.click_node(&confirm);
    assert!(h.by_role("alertdialog", "Adopt v2 into /pricing?").is_none());

    open_adopt_from_more(&mut h);
    h.press("Escape");
    assert!(h.by_role("alertdialog", "Adopt v2 into /pricing?").is_none());
    assert_eq!(h.focused().as_deref(), Some("more-trigger"));
}

/// ts: round 1 (m4): a locked direction's Adopt item stays reachable by the arrow keys, says why, and opens nothing
#[test]
fn locked_directions_adopt_item_stays_reachable_by_arrow_keys_says_why_and_opens_nothing() {
    let mut doc = directions_canvas();
    for frame in &mut doc.frames {
        if frame.id == "v3" {
            frame.locked = Some(true);
        }
    }
    let mut h = mount_more(MoreState::new_adopt(doc, "v2", false));
    assert!(h.click("more-trigger"));
    let item = h.by_key("more-menu-adopt").expect("Adopt item");
    assert!(item.name().unwrap_or("").contains("Unlock the frames first"));
    let a11y = h.a11y();
    let item_a11y = a11y_find(&a11y, "more-menu-adopt").expect("a11y item");
    assert!(a11y_has_state(item_a11y, "disabled"));

    h.focus("more-menu");
    for _ in 0..6 {
        if h.focused().as_deref() == Some("more-menu-adopt") {
            break;
        }
        h.press("ArrowDown");
    }
    assert_eq!(h.focused().as_deref(), Some("more-menu-adopt"));

    h.press("Enter");
    let locked_msg = adopt_message(DesignAdoptRefusal::Locked, &DesignAdoptRefusalAt::default());
    assert!(
        h.elements().iter().any(|e| e.text.as_deref() == Some(locked_msg.as_str())),
        "expected locked toast {locked_msg:?} in rendered toaster"
    );
    assert!(h.by_key("more-menu").is_some(), "menu stays open");

    // Choosing it again replaces that toast rather than stacking another.
    h.press("Enter");
    let locked_count = h.state().toasts.live_toasts().into_iter().filter(|(_, spec)| spec.title == locked_msg).count();
    assert_eq!(locked_count, 1);
    assert!(h.by_role("alertdialog", "Adopt v2 into /pricing?").is_none());
    assert_eq!(h.state().plan_count, 0);
}

/// ts: round 1 (m1): Esc while adopting, then More ▸ Adopt v2… again: no dialog, focus back on More, and a toast says Adopt is still finishing
#[test]
fn esc_while_adopting_then_more_adopt_again_toasts_still_finishing_and_focuses_more() {
    let mut st = MoreState::new_adopt(directions_canvas(), "v2", false);
    st.adopt_replies.push_back(None);
    let mut h = mount_more(st);

    open_adopt_from_more(&mut h);
    let confirm = h.by_role("button", "Adopt v2").expect("Adopt v2");
    h.click_node(&confirm);
    h.press("Escape");
    assert!(h.by_role("alertdialog", "Adopt v2 into /pricing?").is_none());
    assert_eq!(h.focused().as_deref(), Some("more-trigger"));

    assert!(h.click("more-trigger"));
    let adopt_item = h.by_role("menuitem", "Adopt v2…").expect("Adopt v2…");
    h.click_node(&adopt_item);
    assert!(h.by_label(ADOPT_STILL_FINISHING).is_some());
    assert_eq!(h.focused().as_deref(), Some("more-trigger"));
    assert!(h.by_role("alertdialog", "Adopt v2 into /pricing?").is_none());
}

/// ts: round 1 (m2): Explore with no composer on screen leaves focus on More
#[test]
fn explore_with_no_composer_on_screen_leaves_focus_on_more() {
    let mut st = MoreState::new_basic(default_app());
    st.options.has_explore = true;
    st.options.composer_input_key = None;
    st.explore_returns = true;
    let mut h = mount_more(st);

    h.focus("more-trigger");
    assert!(h.click("more-trigger"));
    let explore = h.by_role("menuitem", "Explore 3 directions").expect("Explore");
    h.click_node(&explore);
    assert!(h.by_key("more-menu").is_none());
    assert_eq!(h.focused().as_deref(), Some("more-trigger"));
}

/// ts: round 1 (n6): pressing the header Adopt button while its dialog is open keeps that dialog, its plan and focus on Cancel
#[test]
fn pressing_header_adopt_while_dialog_open_keeps_dialog_plan_and_focus_on_cancel() {
    let mut h = mount_more(MoreState::new_adopt(directions_canvas(), "v2", false));
    open_adopt_from_header(&mut h);
    assert!(h.by_role("button", "Adopt v2").is_some());
    assert_eq!(h.state().plan_count, 1);

    // Clicking the header Adopt button again keeps the dialog, its plan, and Cancel focus, with no second plan.
    h.focus("more-header-adopt");
    assert!(h.click("more-header-adopt"));
    assert!(h.by_role("alertdialog", "Adopt v2 into /pricing?").is_some());
    assert!(h.by_role("button", "Adopt v2").is_some());
    assert_eq!(h.state().plan_count, 1);
    assert_eq!(h.focused().as_deref(), Some("more-cancel"));
}
