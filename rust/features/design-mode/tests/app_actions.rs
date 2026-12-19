//! Ported TS parity tests for `aiden-feature-design-mode::app_actions`.

use std::collections::BTreeMap;

use aiden_design_core::schema::DesignCanvas;
use aiden_feature_design_mode::canvas_core::canvas_history::{
    CANVAS_HISTORY_LIMIT, CanvasHistory, HistoryEntryId, TakeInChange, record, take_in, undo,
};

#[path = "app_actions/app_adopt.rs"]
mod app_adopt;
#[path = "app_actions/app_frame_menus.rs"]
mod app_frame_menus;
#[path = "app_actions/app_page_actions.rs"]
mod app_page_actions;
#[path = "app_actions/app_route_picker.rs"]
mod app_route_picker;
#[path = "app_actions/app_text_edits.rs"]
mod app_text_edits;
#[path = "app_actions/page_text_edits.rs"]
mod page_text_edits;

/// Test helper driving canonical [`CanvasHistory`] + `person_steps` across remote and local edits.
pub(crate) struct TestCanvasSession {
    pub(crate) chat_id: String,
    pub(crate) workspace_id: String,
    pub(crate) doc: DesignCanvas,
    pub(crate) stored: DesignCanvas,
    pub(crate) history: CanvasHistory,
    pub(crate) person_steps: BTreeMap<String, HistoryEntryId>,
}

impl TestCanvasSession {
    pub(crate) fn new(chat_id: impl Into<String>, workspace_id: impl Into<String>, initial: DesignCanvas) -> Self {
        Self {
            chat_id: chat_id.into(),
            workspace_id: workspace_id.into(),
            doc: initial.clone(),
            stored: initial,
            history: CanvasHistory::default(),
            person_steps: BTreeMap::new(),
        }
    }

    pub(crate) fn doc(&self) -> &DesignCanvas {
        &self.doc
    }

    pub(crate) fn reset_scope(
        &mut self,
        chat_id: impl Into<String>,
        workspace_id: impl Into<String>,
        initial: DesignCanvas,
    ) {
        self.chat_id = chat_id.into();
        self.workspace_id = workspace_id.into();
        self.doc = initial.clone();
        self.stored = initial;
        self.history = CanvasHistory::default();
        self.person_steps.clear();
    }

    pub(crate) fn change(&mut self, edit: impl FnOnce(&DesignCanvas) -> DesignCanvas) {
        let before = self.doc.clone();
        let next = edit(&self.doc);
        self.history = record(&self.history, before, CANVAS_HISTORY_LIMIT);
        self.doc = next;
    }

    pub(crate) fn undo(&mut self) -> bool {
        let Some(step) = undo(&self.history, self.doc.clone()) else {
            return false;
        };
        self.history = step.history;
        self.doc = step.doc;
        true
    }

    pub(crate) fn apply_remote_update(&mut self, writer_chat_id: &str, incoming: DesignCanvas, step: Option<&str>) {
        let own_step = if writer_chat_id == self.chat_id { step } else { None };
        let turn = own_step.map(|s| format!("person:{s}"));
        let next_history = take_in(
            &self.history,
            TakeInChange { before: &self.doc, from: &self.stored, to: &incoming, aiden_turn: turn.as_deref() },
            CANVAS_HISTORY_LIMIT,
        );
        self.history = next_history;
        if let Some(step_name) = own_step
            && let Some(top_id) = self.history.top_id()
        {
            self.person_steps.insert(step_name.to_owned(), top_id);
        }
        self.doc = incoming.clone();
        self.stored = incoming;
    }
}

mod fix_regressions {
    use aiden_design_core::app_devices::AppDevice;
    use aiden_design_core::app_frame::AppViewport;
    use aiden_design_core::schema::{DesignAuthor, DesignCanvas, DesignFrame, DesignFrameKind, empty_design_canvas};
    use aiden_feature_design_mode::app_actions::app_adopt::{
        AdoptPlanFrame, AdoptPlanTrashed, AppAdoptController, DesignAdoptPlan, DesignAdoptPlanReply, OpenAdoptOutcome,
    };
    use aiden_feature_design_mode::app_actions::app_frame_menus::{
        AppDeviceMenuState, AppMoreAction, AppMoreActionOutcome, AppMoreFolded, AppMoreMenuState, AppMoreOptions,
        app_device_menu, app_more_menu, direction_info_of,
    };
    use aiden_feature_design_mode::app_actions::app_page_actions::{
        AppPageActionsController, AppViewSize, DuplicateAppPageReply, PageActionEffect, PageActionError,
    };
    use aiden_feature_design_mode::app_actions::support::{AppToastStackExt, FrameFeedbackStore, NamedToastStack};
    use aiden_keymap::KeyboardPlatform;
    use aiden_rune_test::Harness;
    use aiden_theme::{AppearanceConfig, SystemAppearance, apply};
    use aiden_ui::motion::Motion;
    use aiden_ui::pal::Pal;
    use aiden_ui::typo::Type;
    use pretty_assertions::assert_eq;
    use rune::{Cx, El, Tx, col, row};

    fn make_app_frame(id: &str, route: &str, variant_of: Option<&str>) -> DesignFrame {
        let mut f = DesignFrame::new(id, DesignFrameKind::App, id, "page-1");
        f.w = 640.0;
        f.h = 436.0;
        f.created_by = DesignAuthor::Aiden;
        f.app_root = Some(".".to_owned());
        f.route = Some(route.to_owned());
        f.viewport = Some(AppViewport { width: 1280, height: 800 });
        f.scale = Some(0.5);
        f.variant_of = variant_of.map(str::to_owned);
        f
    }

    #[test]
    fn device_menu_keyboard_navigation_arrow_home_end_typeahead_enter_escape() {
        struct State {
            frame: DesignFrame,
            menu: AppDeviceMenuState,
            picked: Vec<AppViewport>,
        }

        fn view(s: &State, _cx: &mut Cx<State>) -> El {
            let applied = apply(&AppearanceConfig::default(), SystemAppearance::default());
            let p = Pal::new(&applied);
            let t = Type::of(&applied);
            let m = Motion::new(true);
            col().w_full().h_full().fill(p.window_base).padding(20.0).child(app_device_menu(
                "dev",
                &s.frame,
                false,
                &s.menu,
                |st: &mut State| &mut st.menu,
                |st: &mut State, vp, _| {
                    st.picked.push(vp);
                    st.frame.viewport = Some(vp);
                },
                &m,
                &p,
                &t,
            ))
        }

        let mut h = Harness::mount(
            State { frame: make_app_frame("app-1", "/pricing", None), menu: AppDeviceMenuState::new(), picked: vec![] },
            view,
            (800.0, 600.0),
            false,
        );

        h.focus("dev-trigger");
        h.press("ArrowDown");
        assert!(h.by_key("dev-menu").is_some());
        assert_eq!(h.focused().as_deref(), Some("dev-menu-phone"));

        h.press("ArrowDown");
        assert_eq!(h.focused().as_deref(), Some("dev-menu-tablet"));

        h.press("End");
        assert_eq!(h.focused().as_deref(), Some("dev-menu-custom"));

        h.press("Home");
        assert_eq!(h.focused().as_deref(), Some("dev-menu-phone"));

        h.type_text("d");
        assert_eq!(h.focused().as_deref(), Some("dev-menu-desktop"));

        h.press("Enter");
        assert!(h.by_key("dev-menu").is_none());
        let desktop = AppDevice::Desktop.preset();
        assert_eq!(h.state().picked, vec![AppViewport { width: desktop.width, height: desktop.height }]);
        assert_eq!(h.focused().as_deref(), Some("dev-trigger"));

        h.press("ArrowDown");
        assert!(h.by_key("dev-menu").is_some());
        h.press("Escape");
        assert!(h.by_key("dev-menu").is_none());
        assert_eq!(h.focused().as_deref(), Some("dev-trigger"));
    }

    #[test]
    fn more_menu_add_view_submenu_keyboard_nav_and_right_placement() {
        struct State {
            frame: DesignFrame,
            options: AppMoreOptions,
            menu: AppMoreMenuState,
            actions: Vec<AppMoreAction>,
        }

        fn view(s: &State, _cx: &mut Cx<State>) -> El {
            let applied = apply(&AppearanceConfig::default(), SystemAppearance::default());
            let p = Pal::new(&applied);
            let t = Type::of(&applied);
            let m = Motion::new(true);
            col().w_full().h_full().fill(p.window_base).padding(20.0).child(app_more_menu(
                "more",
                &s.frame,
                &s.options,
                &s.menu,
                None,
                |st: &mut State| &mut st.menu,
                |st: &mut State, act, _| {
                    st.actions.push(act);
                    AppMoreActionOutcome::default()
                },
                &m,
                &p,
                &t,
            ))
        }

        let mut h = Harness::mount(
            State {
                frame: make_app_frame("app-1", "/pricing", None),
                options: AppMoreOptions { platform: KeyboardPlatform::Darwin, ..Default::default() },
                menu: AppMoreMenuState::new(),
                actions: vec![],
            },
            view,
            (900.0, 600.0),
            false,
        );

        assert!(h.click("more-trigger"));
        h.focus("more-menu-add-view");
        h.update(|s, _| s.menu.menu.highlighted = Some(0));
        h.press("ArrowRight");
        assert!(h.by_key("more-sub").is_some());
        assert_eq!(h.focused().as_deref(), Some("more-sub-phone"));

        // Submenu anchors to the right of its parent sub-trigger.
        let trigger_rect = h.by_key("more-menu-add-view").expect("sub-trigger").info.rect;
        let sub_rect = h.by_key("more-sub").expect("submenu").info.rect;
        assert!(
            sub_rect[0] >= trigger_rect[0] + trigger_rect[2] - 1.0,
            "expected submenu x ({}) to sit to the right of trigger right edge ({})",
            sub_rect[0],
            trigger_rect[0] + trigger_rect[2],
        );

        h.press("ArrowDown");
        assert_eq!(h.focused().as_deref(), Some("more-sub-tablet"));

        // Left arrow closes submenu back to parent sub-trigger.
        h.press("ArrowLeft");
        assert!(h.by_key("more-sub").is_none());
        assert_eq!(h.focused().as_deref(), Some("more-menu-add-view"));

        // Escape inside submenu also closes back to parent sub-trigger.
        h.press("ArrowRight");
        assert!(h.by_key("more-sub").is_some());
        h.press("Escape");
        assert!(h.by_key("more-sub").is_none());
        assert_eq!(h.focused().as_deref(), Some("more-menu-add-view"));

        // Re-open, select Tablet with Enter -> dispatches AddView(Tablet) and returns focus to More trigger.
        h.press("ArrowRight");
        h.press("ArrowDown");
        h.press("Enter");
        assert!(h.by_key("more-menu").is_none());
        assert_eq!(h.state().actions, vec![AppMoreAction::AddView(AppViewSize::Device(AppDevice::Tablet))]);
        assert_eq!(h.focused().as_deref(), Some("more-trigger"));
    }

    #[test]
    fn more_menu_folded_prop_renders_dark_checkbox_and_download_submenu() {
        struct State {
            frame: DesignFrame,
            options: AppMoreOptions,
            menu: AppMoreMenuState,
            actions: Vec<AppMoreAction>,
        }

        fn view(s: &State, _cx: &mut Cx<State>) -> El {
            let applied = apply(&AppearanceConfig::default(), SystemAppearance::default());
            let p = Pal::new(&applied);
            let t = Type::of(&applied);
            let m = Motion::new(true);
            col().w_full().h_full().fill(p.window_base).padding(20.0).child(app_more_menu(
                "more",
                &s.frame,
                &s.options,
                &s.menu,
                None,
                |st: &mut State| &mut st.menu,
                |st: &mut State, act, _| {
                    st.actions.push(act);
                    AppMoreActionOutcome::default()
                },
                &m,
                &p,
                &t,
            ))
        }

        let mut h = Harness::mount(
            State {
                frame: make_app_frame("app-1", "/pricing", None),
                options: AppMoreOptions {
                    platform: KeyboardPlatform::Darwin,
                    folded: Some(AppMoreFolded {
                        dark: true,
                        download_formats: vec![
                            ("png".to_owned(), "PNG".to_owned()),
                            ("svg".to_owned(), "SVG".to_owned()),
                        ],
                    }),
                    ..Default::default()
                },
                menu: AppMoreMenuState::new(),
                actions: vec![],
            },
            view,
            (900.0, 600.0),
            false,
        );

        assert!(h.click("more-trigger"));
        let dark = h.by_role("menuitemcheckbox", "Dark").expect("Dark checkbox");
        assert!(h.by_role("menuitem", "Download").is_some());
        h.click_node(&dark);
        assert_eq!(h.state().actions, vec![AppMoreAction::ToggleDark]);
        assert_eq!(h.focused().as_deref(), Some("more-trigger"));

        assert!(h.click("more-trigger"));
        h.focus("more-menu-download");
        h.update(|s, _| s.menu.menu.highlighted = Some(1));
        h.press("ArrowRight");
        assert_eq!(h.focused().as_deref(), Some("more-sub-png"));
        h.press("Enter");
        assert_eq!(
            h.state().actions,
            vec![AppMoreAction::ToggleDark, AppMoreAction::Download { format: "png".to_owned() }]
        );
        assert_eq!(h.focused().as_deref(), Some("more-trigger"));
    }

    #[test]
    fn finish_add_app_view_handles_none_with_unavailable_toast() {
        let ctrl = AppPageActionsController::new("chat-1", "ws-1", KeyboardPlatform::Darwin);
        let mut toasts = NamedToastStack::new();
        ctrl.finish_add_app_view(true, None, &mut toasts, 100.0);
        let titles: Vec<String> = toasts.live_toasts().into_iter().map(|(_, s)| s.title.clone()).collect();
        assert_eq!(titles.len(), 1);
        assert_eq!(titles, vec!["This isn't available for this chat right now."]);
    }

    #[test]
    fn adopt_popover_dismisses_on_outside_click_but_stays_open_on_header_adopt_click() {
        struct State {
            doc: DesignCanvas,
            options: AppMoreOptions,
            menu: AppMoreMenuState,
            adopt: AppAdoptController,
            toasts: NamedToastStack,
            plan_count: usize,
        }

        fn handle(s: &mut State, act: AppMoreAction, tx: &mut Tx) -> AppMoreActionOutcome {
            match act {
                AppMoreAction::OpenAdopt { opener } => {
                    match s.adopt.open_adopt("v2", opener, &s.doc, &mut s.toasts, 100.0) {
                        OpenAdoptOutcome::Opened(op) => {
                            let _ = s.adopt.resolve_open_flush(op, true, &mut s.toasts, 100.0);
                            s.plan_count += 1;
                            s.adopt.resolve_plan_reply(
                                op,
                                DesignAdoptPlanReply::Plan(DesignAdoptPlan {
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
                                    trashed: vec![AdoptPlanTrashed {
                                        route: "/pricing-v2".to_owned(),
                                        file: "src/routes/pricing-v2.tsx".to_owned(),
                                    }],
                                    frames: 1,
                                    views: 0,
                                }),
                                &s.doc,
                            );
                            s.menu.sync_adopt("more", "v2", s.adopt.state(), true, false, tx);
                            AppMoreActionOutcome { opened: true, to_composer: false }
                        }
                        OpenAdoptOutcome::FocusedExisting => {
                            s.menu.sync_adopt("more", "v2", s.adopt.state(), true, false, tx);
                            AppMoreActionOutcome { opened: true, to_composer: false }
                        }
                        OpenAdoptOutcome::NotOpened => AppMoreActionOutcome::default(),
                    }
                }
                AppMoreAction::CloseAdopt => {
                    s.adopt.close_adopt();
                    AppMoreActionOutcome::default()
                }
                _ => AppMoreActionOutcome::default(),
            }
        }

        fn view(s: &State, _cx: &mut Cx<State>) -> El {
            let applied = apply(&AppearanceConfig::default(), SystemAppearance::default());
            let p = Pal::new(&applied);
            let t = Type::of(&applied);
            let m = Motion::new(true);
            let frame = s
                .doc
                .frames
                .iter()
                .find(|f| f.id == "v2")
                .cloned()
                .unwrap_or_else(|| make_app_frame("v2", "/pricing-v2", Some("o")));
            col().w_full().h_full().fill(p.window_base).padding(20.0).child(row().w_full().justify_end().child(
                app_more_menu(
                    "more",
                    &frame,
                    &s.options,
                    &s.menu,
                    s.adopt.state(),
                    |st: &mut State| &mut st.menu,
                    handle,
                    &m,
                    &p,
                    &t,
                ),
            ))
        }

        let mut doc = empty_design_canvas();
        doc.revision = 1;
        doc.frames = vec![make_app_frame("o", "/pricing", None), make_app_frame("v2", "/pricing-v2", Some("o"))];
        let dir = direction_info_of(&doc, "v2");
        let mut h = Harness::mount(
            State {
                doc,
                options: AppMoreOptions {
                    platform: KeyboardPlatform::Darwin,
                    has_adopt: true,
                    direction: dir,
                    ..Default::default()
                },
                menu: AppMoreMenuState::new(),
                adopt: AppAdoptController::new("chat-1", "ws-1", KeyboardPlatform::Darwin),
                toasts: NamedToastStack::new(),
                plan_count: 0,
            },
            view,
            (900.0, 600.0),
            false,
        );

        assert!(h.click("more-header-adopt"));
        assert!(h.by_role("alertdialog", "Adopt v2 into /pricing?").is_some());
        assert_eq!(h.state().plan_count, 1);

        // Clicking header Adopt keeps dialog open with no second plan.
        assert!(h.click("more-header-adopt"));
        assert!(h.by_role("alertdialog", "Adopt v2 into /pricing?").is_some());
        assert_eq!(h.state().plan_count, 1);
        assert_eq!(h.focused().as_deref(), Some("more-cancel"));

        // Clicking outside on empty canvas dismisses the Adopt popover.
        h.click_at(10.0, 10.0);
        assert!(h.by_role("alertdialog", "Adopt v2 into /pricing?").is_none());
        assert_eq!(h.focused().as_deref(), Some("more-header-adopt"));
    }

    #[test]
    fn ask_aiden_duplicate_note_uses_latest_doc_route_at_click_time() {
        let mut ctrl = AppPageActionsController::new("chat-1", "ws-1", KeyboardPlatform::Darwin);
        let mut writes = FrameFeedbackStore::new();
        let mut toasts = NamedToastStack::new();
        let mut doc = empty_design_canvas();
        doc.revision = 1;
        doc.frames = vec![make_app_frame("app-1", "/pricing", None)];

        let op = ctrl.start_duplicate_app_page("app-1", &doc, &mut writes, 100.0).expect("op");
        assert!(ctrl.resolve_duplicate_flush(op, true, &mut writes, &mut toasts, 100.0));
        ctrl.resolve_duplicate_reply(
            op,
            DuplicateAppPageReply::Error { error: PageActionError::Dynamic, kept: None, empty: None },
            &mut writes,
            &mut toasts,
            100.0,
        );

        let toast_id = toasts.live_toasts().first().map(|(id, _)| *id).expect("ask aiden toast");

        // Route changes before the person clicks Ask Aiden.
        doc.frames[0].route = Some("/billing".to_owned());
        let effect = ctrl.on_toast_action(toast_id, &doc, 2, |_, _| true, &mut toasts, 200.0);
        match effect {
            Some(PageActionEffect::QueueOnFrame { note, .. }) => {
                assert!(note.contains("/billing"), "expected latest route /billing in note: {note}");
                assert!(note.contains("/billing-v2"), "expected latest variant /billing-v2 in note: {note}");
                assert!(!note.contains("/pricing"), "expected stale /pricing not to appear: {note}");
            }
            other => panic!("expected AskAiden effect, got {other:?}"),
        }
    }
}
