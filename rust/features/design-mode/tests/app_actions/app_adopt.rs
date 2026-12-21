//! port-of: renderer/design/app-adopt.test.tsx

use std::collections::{BTreeSet, VecDeque};

use crate::TestCanvasSession;
use aiden_design_core::app_frame::AppViewport;
use aiden_design_core::element_chips::DesignChip;
use aiden_design_core::schema::{DesignAuthor, DesignCanvas, DesignFrame, DesignFrameKind, empty_design_canvas};
use aiden_feature_design_mode::app_actions::app_adopt::{
    ADOPT_STILL_FINISHING, AdoptConfirmOpId, AdoptExpect, AdoptOpenOpId, AdoptOpener, AdoptPlanFrame, AdoptPlanTrashed,
    AdoptSideEffects, AdoptState, AdoptStatus, AppAdoptController, DesignAdoptPlan, DesignAdoptPlanReply,
    DesignAdoptRefusal, DesignAdoptRefusalAt, DesignAdoptResult, DesignAdoptSuccess, OpenAdoptOutcome, adopt_message,
};
use aiden_feature_design_mode::app_actions::app_page_actions::{TRASH_UNDO_WAIT_MS, UNSAVED};
use aiden_feature_design_mode::app_actions::support::{
    AppToastStackExt, ElementChipStore, FrameFeedbackStore, NamedToastStack, app_saved_toast_id,
};
use aiden_keymap::KeyboardPlatform;
use aiden_rune_test::Harness;
use aiden_theme::{AppearanceConfig, SystemAppearance, apply};
use aiden_ui::components::toast_view::toaster;
use aiden_ui::motion::Motion;
use aiden_ui::pal::Pal;
use aiden_ui::toast::{ToastId, ToastKind};
use aiden_ui::typo::Type;
use pretty_assertions::assert_eq;
use rune::{Cx, El, TextEdit, Tx, col, el, text_input};

fn app(id: &str, route: &str, variant_of: Option<&str>, x: f64, y: f64) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::App, id, "page-1");
    f.x = x;
    f.y = y;
    f.w = 320.0;
    f.h = 236.0;
    f.created_by = DesignAuthor::Aiden;
    f.app_root = Some(".".to_owned());
    f.route = Some(route.to_owned());
    f.viewport = Some(AppViewport { width: 1280, height: 800 });
    f.scale = Some(0.25);
    f.variant_of = variant_of.map(str::to_owned);
    f
}

fn note(id: &str, x: f64) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::Note, id, "page-1");
    f.x = x;
    f.y = 0.0;
    f.w = 200.0;
    f.h = 120.0;
    f.text = Some(id.to_owned());
    f.created_by = DesignAuthor::Person;
    f
}

fn canvas(revision: u64, frames: Vec<DesignFrame>) -> DesignCanvas {
    let mut doc = empty_design_canvas();
    doc.revision = revision;
    doc.frames = frames;
    doc
}

fn default_set() -> Vec<DesignFrame> {
    vec![
        note("n", 0.0),
        app("o", "/pricing", None, 0.0, 0.0),
        app("v2", "/pricing-v2", Some("o"), 400.0, 0.0),
        app("v3", "/pricing-v3", Some("o"), 800.0, 0.0),
        app("q", "/plans", None, 0.0, 400.0),
        app("q2", "/plans-v2", Some("q"), 400.0, 400.0),
    ]
}

fn ids(doc: &DesignCanvas) -> Vec<String> {
    doc.frames.iter().map(|f| f.id.clone()).collect()
}

fn plan_pricing() -> DesignAdoptPlan {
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
        views: 0,
    }
}

fn plan_plans() -> DesignAdoptPlan {
    DesignAdoptPlan {
        n: 2,
        original: AdoptPlanFrame {
            frame_id: "q".to_owned(),
            route: "/plans".to_owned(),
            file: "src/routes/plans.tsx".to_owned(),
        },
        direction: AdoptPlanFrame {
            frame_id: "q2".to_owned(),
            route: "/plans-v2".to_owned(),
            file: "src/routes/plans-v2.tsx".to_owned(),
        },
        trashed: vec![AdoptPlanTrashed { route: "/plans-v2".to_owned(), file: "src/routes/plans-v2.tsx".to_owned() }],
        frames: 1,
        views: 0,
    }
}

fn adopted(revision: u64) -> DesignAdoptResult {
    DesignAdoptResult::Adopted(DesignAdoptSuccess {
        original: "src/routes/pricing.tsx".to_owned(),
        trashed: vec!["src/routes/pricing-v2.tsx".to_owned(), "src/routes/pricing-v3.tsx".to_owned()],
        original_frame_id: "o".to_owned(),
        removed: vec!["v2".to_owned(), "v3".to_owned()],
        revision,
        n: 2,
    })
}

const ADOPTED_TEXT: &str = "Adopted v2 into src/routes/pricing.tsx. Moved 2 files to the Trash.";
const HINT_TEXT: &str = "Adopted v2 into src/routes/pricing.tsx. Moved 2 files to the Trash. Press ⌘Z to undo.";
const DEAD_TEXT: &str = "Adopted v2 into src/routes/pricing.tsx. Moved 2 files to the Trash.";

struct AdoptHarnessState {
    adopt: AppAdoptController,
    session: TestCanvasSession,
    toasts: NamedToastStack,
    writes: FrameFeedbackStore,
    chips: ElementChipStore,
    composer_edit: TextEdit,
    stored: DesignCanvas,
    flushes: usize,
    plan_calls: Vec<(String, String)>,
    adopt_calls: Vec<(String, String, String, AdoptExpect)>,
    selected: Vec<Vec<String>>,
    focused: Vec<Option<bool>>,
    said: Vec<String>,
    now_ms: f64,
}

impl AdoptHarnessState {
    fn new() -> Self {
        let stored = canvas(4, default_set());
        let session = TestCanvasSession::new("chat-1", "workspace-1", stored.clone());
        Self {
            adopt: AppAdoptController::new("chat-1", "workspace-1", KeyboardPlatform::Darwin),
            session,
            toasts: NamedToastStack::new(),
            writes: FrameFeedbackStore::new(),
            chips: ElementChipStore::new(),
            composer_edit: TextEdit::new(""),
            stored,
            flushes: 0,
            plan_calls: Vec::new(),
            adopt_calls: Vec::new(),
            selected: Vec::new(),
            focused: Vec::new(),
            said: Vec::new(),
            now_ms: 100.0,
        }
    }

    fn record_effects(&mut self, fx: &AdoptSideEffects) {
        if let Some(sel) = &fx.select {
            self.selected.push(sel.clone());
        }
        if fx.focus_canvas_unless_moved.is_some() {
            self.focused.push(fx.focus_canvas_unless_moved);
        }
    }

    fn land_step(&mut self, revision: u64, chat_id: &str) {
        let frames: Vec<DesignFrame> =
            self.stored.frames.iter().filter(|f| f.id != "v2" && f.id != "v3").cloned().collect();
        self.stored = canvas(revision, frames);
        let step = format!("app-adopt:{revision}");
        self.session.apply_remote_update(chat_id, self.stored.clone(), Some(&step));
        self.adopt.sync_canvas(
            &self.session.doc,
            &self.session.history,
            &self.session.person_steps,
            &mut self.toasts,
            self.now_ms,
        );
    }

    fn switch_scope(&mut self, chat_id: &str, workspace_id: &str) {
        self.adopt.set_scope(chat_id, workspace_id, &mut self.toasts, self.now_ms);
        self.session.reset_scope(chat_id, workspace_id, self.stored.clone());
        self.adopt.sync_canvas(
            &self.session.doc,
            &self.session.history,
            &self.session.person_steps,
            &mut self.toasts,
            self.now_ms,
        );
    }

    fn open_ready(&mut self, frame_id: &str, plan: DesignAdoptPlan) {
        let out = self.adopt.open_adopt(frame_id, AdoptOpener::Menu, self.session.doc(), &mut self.toasts, self.now_ms);
        let OpenAdoptOutcome::Opened(op) = out else {
            panic!("expected Opened, got {out:?}");
        };
        self.flushes += 1;
        let req = self.adopt.resolve_open_flush(op, true, &mut self.toasts, self.now_ms);
        assert!(req.is_some());
        if let Some(r) = req {
            self.plan_calls.push((r.chat_id, r.frame_id));
        }
        self.adopt.resolve_plan_reply(op, DesignAdoptPlanReply::Plan(plan), self.session.doc());
        assert!(matches!(self.adopt.state().map(|s| &s.status), Some(AdoptStatus::Ready { .. })));
    }

    fn toast_titles(&self) -> Vec<String> {
        self.toasts.live_toasts().into_iter().map(|(_, spec)| spec.title.clone()).collect()
    }
}

fn view(s: &AdoptHarnessState, _cx: &mut Cx<AdoptHarnessState>) -> El {
    let applied = apply(&AppearanceConfig::default(), SystemAppearance::default());
    let (p, t) = (Pal::new(&applied), Type::of(&applied));
    let m = Motion::new(true);
    let toaster_el = toaster(
        s.toasts.stack(),
        800.0,
        std::rc::Rc::new(|st: &mut AdoptHarnessState, id: ToastId, _action: &str, _tx: &mut Tx| {
            let now = st.now_ms;
            let _ = st.adopt.on_toast_undo(id, &mut st.session.doc, &mut st.session.history, &mut st.toasts, now);
            st.toasts.dismiss(id, now);
        }),
        &m,
        &p,
        &t,
    );
    let composer = text_input(&s.composer_edit, t.regular)
        .key("composer-input")
        .label("Message")
        .w(240.0)
        .on_edit(|st: &mut AdoptHarnessState| &mut st.composer_edit);
    col()
        .w_full()
        .h_full()
        .fill(p.window_base)
        .child(el().key("canvas").role("region").child(composer))
        .child(toaster_el)
}

fn mount() -> Harness<AdoptHarnessState> {
    Harness::mount(AdoptHarnessState::new(), view, (800.0, 600.0), false)
}

/// ts: openAdopt flushes, shows checking, then ready with main's plan
#[test]
fn open_adopt_flushes_shows_checking_then_ready_with_mains_plan() {
    let mut h = mount();
    let mut op_slot: Option<AdoptOpenOpId> = None;
    h.update(|s, _| {
        let out = s.adopt.open_adopt("v2", AdoptOpener::Header, s.session.doc(), &mut s.toasts, s.now_ms);
        if let OpenAdoptOutcome::Opened(op) = out {
            op_slot = Some(op);
        }
    });
    assert_eq!(
        h.state().adopt.state(),
        Some(&AdoptState {
            frame_id: "v2".to_owned(),
            opener: AdoptOpener::Header,
            focus: None,
            status: AdoptStatus::Checking,
        })
    );
    let op = op_slot.expect("op");
    h.update(|s, _| {
        s.flushes += 1;
        let req = s.adopt.resolve_open_flush(op, true, &mut s.toasts, s.now_ms).expect("plan req");
        s.plan_calls.push((req.chat_id, req.frame_id));
    });
    assert_eq!(h.state().flushes, 1);
    assert_eq!(h.state().plan_calls, vec![("chat-1".to_owned(), "v2".to_owned())]);
    h.update(|s, _| {
        s.adopt.resolve_plan_reply(op, DesignAdoptPlanReply::Plan(plan_pricing()), s.session.doc());
    });
    assert_eq!(
        h.state().adopt.state(),
        Some(&AdoptState {
            frame_id: "v2".to_owned(),
            opener: AdoptOpener::Header,
            focus: None,
            status: AdoptStatus::Ready { plan: plan_pricing(), changed: false },
        })
    );
}

/// ts: a refused plan shows its refusal, with the route or file main names
#[test]
fn a_refused_plan_shows_its_refusal_with_the_route_or_file_main_names() {
    let mut h = mount();
    h.update(|s, _| {
        let OpenAdoptOutcome::Opened(op) =
            s.adopt.open_adopt("v2", AdoptOpener::Menu, s.session.doc(), &mut s.toasts, s.now_ms)
        else {
            panic!("opened");
        };
        let _ = s.adopt.resolve_open_flush(op, true, &mut s.toasts, s.now_ms);
        s.adopt.resolve_plan_reply(
            op,
            DesignAdoptPlanReply::Refused { error: DesignAdoptRefusal::RelativeImports, at: None },
            s.session.doc(),
        );
    });
    assert_eq!(
        h.state().adopt.state(),
        Some(&AdoptState {
            frame_id: "v2".to_owned(),
            opener: AdoptOpener::Menu,
            focus: None,
            status: AdoptStatus::Refused { error: DesignAdoptRefusal::RelativeImports, at: None },
        })
    );
    h.update(|s, _| {
        s.adopt.close_adopt();
        let OpenAdoptOutcome::Opened(op) =
            s.adopt.open_adopt("v2", AdoptOpener::Menu, s.session.doc(), &mut s.toasts, s.now_ms)
        else {
            panic!("opened");
        };
        let _ = s.adopt.resolve_open_flush(op, true, &mut s.toasts, s.now_ms);
        s.adopt.resolve_plan_reply(
            op,
            DesignAdoptPlanReply::Refused {
                error: DesignAdoptRefusal::NotRegular,
                at: Some(DesignAdoptRefusalAt { route: None, file: Some("src/routes/pricing-v2.tsx".to_owned()) }),
            },
            s.session.doc(),
        );
    });
    assert_eq!(
        h.state().adopt.state(),
        Some(&AdoptState {
            frame_id: "v2".to_owned(),
            opener: AdoptOpener::Menu,
            focus: None,
            status: AdoptStatus::Refused {
                error: DesignAdoptRefusal::NotRegular,
                at: Some(DesignAdoptRefusalAt { route: None, file: Some("src/routes/pricing-v2.tsx".to_owned()) }),
            },
        })
    );
}

/// ts: a plan that lands after a chat switch, a workspace change or a same-mount round trip is dropped
#[test]
fn a_plan_that_lands_after_a_chat_switch_a_workspace_change_or_a_same_mount_round_trip_is_dropped() {
    let mut h = mount();
    for (chat, ws) in [("chat-2", "workspace-1"), ("chat-1", "workspace-2")] {
        h.update(|s, _| {
            s.switch_scope("chat-1", "workspace-1");
            let OpenAdoptOutcome::Opened(op) =
                s.adopt.open_adopt("v2", AdoptOpener::Menu, s.session.doc(), &mut s.toasts, s.now_ms)
            else {
                panic!("opened");
            };
            let _ = s.adopt.resolve_open_flush(op, true, &mut s.toasts, s.now_ms);
            s.switch_scope(chat, ws);
            assert!(s.adopt.state().is_none());
            s.adopt.resolve_plan_reply(op, DesignAdoptPlanReply::Plan(plan_pricing()), s.session.doc());
        });
        assert!(h.state().adopt.state().is_none());
    }
    // chat-1 -> chat-2 -> chat-1 round trip on the same mount drops the older scope's plan.
    h.update(|s, _| {
        s.switch_scope("chat-1", "workspace-1");
        let OpenAdoptOutcome::Opened(op) =
            s.adopt.open_adopt("v2", AdoptOpener::Menu, s.session.doc(), &mut s.toasts, s.now_ms)
        else {
            panic!("opened");
        };
        let _ = s.adopt.resolve_open_flush(op, true, &mut s.toasts, s.now_ms);
        s.switch_scope("chat-2", "workspace-1");
        s.switch_scope("chat-1", "workspace-1");
        s.adopt.resolve_plan_reply(op, DesignAdoptPlanReply::Plan(plan_pricing()), s.session.doc());
    });
    assert!(h.state().adopt.state().is_none());
}

/// ts: a plan for a frame that was retargeted meanwhile is dropped
#[test]
fn a_plan_for_a_frame_that_was_retargeted_meanwhile_is_dropped() {
    let mut h = mount();
    h.update(|s, _| {
        let OpenAdoptOutcome::Opened(op) =
            s.adopt.open_adopt("v2", AdoptOpener::Menu, s.session.doc(), &mut s.toasts, s.now_ms)
        else {
            panic!("opened");
        };
        let _ = s.adopt.resolve_open_flush(op, true, &mut s.toasts, s.now_ms);
        let frames = s
            .stored
            .frames
            .iter()
            .cloned()
            .map(|mut f| {
                if f.id == "v2" {
                    f.route = Some("/about".to_owned());
                }
                f
            })
            .collect();
        s.stored = canvas(5, frames);
        s.session.apply_remote_update("chat-b", s.stored.clone(), None);
        s.adopt.sync_canvas(&s.session.doc, &s.session.history, &s.session.person_steps, &mut s.toasts, s.now_ms);
        s.adopt.resolve_plan_reply(op, DesignAdoptPlanReply::Plan(plan_pricing()), s.session.doc());
    });
    assert!(h.state().adopt.state().is_none());
}

/// ts: a plan that lands after Esc, or after Adopt was opened on another direction, is dropped (openSeq)
#[test]
fn a_plan_that_lands_after_esc_or_after_adopt_was_opened_on_another_direction_is_dropped() {
    let mut h = mount();
    h.update(|s, _| {
        let OpenAdoptOutcome::Opened(first) =
            s.adopt.open_adopt("v2", AdoptOpener::Menu, s.session.doc(), &mut s.toasts, s.now_ms)
        else {
            panic!("opened");
        };
        let _ = s.adopt.resolve_open_flush(first, true, &mut s.toasts, s.now_ms);
        s.adopt.close_adopt();
        s.adopt.resolve_plan_reply(first, DesignAdoptPlanReply::Plan(plan_pricing()), s.session.doc());
        assert!(s.adopt.state().is_none());

        let OpenAdoptOutcome::Opened(pricing) =
            s.adopt.open_adopt("v2", AdoptOpener::Menu, s.session.doc(), &mut s.toasts, s.now_ms)
        else {
            panic!("opened");
        };
        let _ = s.adopt.resolve_open_flush(pricing, true, &mut s.toasts, s.now_ms);
        let OpenAdoptOutcome::Opened(plans) =
            s.adopt.open_adopt("q2", AdoptOpener::Header, s.session.doc(), &mut s.toasts, s.now_ms)
        else {
            panic!("opened");
        };
        let _ = s.adopt.resolve_open_flush(plans, true, &mut s.toasts, s.now_ms);
        s.adopt.resolve_plan_reply(pricing, DesignAdoptPlanReply::Plan(plan_pricing()), s.session.doc());
        assert_eq!(
            s.adopt.state(),
            Some(&AdoptState {
                frame_id: "q2".to_owned(),
                opener: AdoptOpener::Header,
                focus: None,
                status: AdoptStatus::Checking,
            })
        );
        s.adopt.resolve_plan_reply(plans, DesignAdoptPlanReply::Plan(plan_plans()), s.session.doc());
    });
    assert_eq!(
        h.state().adopt.state(),
        Some(&AdoptState {
            frame_id: "q2".to_owned(),
            opener: AdoptOpener::Header,
            focus: None,
            status: AdoptStatus::Ready { plan: plan_plans(), changed: false },
        })
    );
}

/// ts: a flush that fails while checking closes the dialog with the unsaved toast and asks for no plan
#[test]
fn a_flush_that_fails_while_checking_closes_the_dialog_with_the_unsaved_toast_and_asks_for_no_plan() {
    let mut h = mount();
    for _ in 0..2 {
        h.update(|s, _| {
            let OpenAdoptOutcome::Opened(op) =
                s.adopt.open_adopt("v2", AdoptOpener::Menu, s.session.doc(), &mut s.toasts, s.now_ms)
            else {
                panic!("opened");
            };
            let req = s.adopt.resolve_open_flush(op, false, &mut s.toasts, s.now_ms);
            assert!(req.is_none());
        });
        assert!(h.state().adopt.state().is_none());
        assert!(h.state().plan_calls.is_empty());
        assert!(h.by_label(UNSAVED).is_some());
    }
}

/// ts: confirmAdopt sends main's plan files as expect, dims the direction frames, and undims on reply
#[test]
fn confirm_adopt_sends_mains_plan_files_as_expect_dims_the_direction_frames_and_undims_on_reply() {
    let mut h = mount();
    let mut confirm_op: Option<AdoptConfirmOpId> = None;
    h.update(|s, _| {
        s.open_ready("v2", plan_pricing());
        let op = s.adopt.confirm_adopt(s.session.doc(), &mut s.writes, s.now_ms).expect("confirm");
        confirm_op = Some(op);
        assert!(matches!(s.adopt.state().map(|st| &st.status), Some(AdoptStatus::Adopting { .. })));
        let dimmed: Vec<String> = s.adopt.dimming().iter().cloned().collect();
        assert_eq!(dimmed, vec!["v2", "v3"]);
        s.flushes += 1;
        let req = s.adopt.resolve_confirm_flush(op, true, &mut s.writes, &mut s.toasts, s.now_ms).expect("exec");
        s.adopt_calls.push((req.chat_id, req.frame_id, req.workspace_id, req.expect));
    });
    assert_eq!(h.state().flushes, 2);
    assert_eq!(
        h.state().adopt_calls,
        vec![(
            "chat-1".to_owned(),
            "v2".to_owned(),
            "workspace-1".to_owned(),
            AdoptExpect {
                original: "src/routes/pricing.tsx".to_owned(),
                trashed: vec!["src/routes/pricing-v2.tsx".to_owned(), "src/routes/pricing-v3.tsx".to_owned()],
            }
        )]
    );
    let op = confirm_op.expect("op");
    h.update(|s, _| {
        let _ = s.adopt.resolve_adopt_reply(
            op,
            DesignAdoptResult::Error { error: DesignAdoptRefusal::Io, plan: None, at: None, unrestored: Vec::new() },
            &s.session.doc,
            &s.session.history,
            &s.session.person_steps,
            &mut s.writes,
            &mut s.toasts,
            s.now_ms,
        );
    });
    assert!(h.state().adopt.dimming().is_empty());
}

/// ts: round 1 (M1), round 2 (mi1): from the click, the app's saves are Adopt's own until its save window after any reply; a confirm that sent nothing forgets it at once
#[test]
fn adopt_saves_quiet_window_and_unsent_forgets_at_once() {
    let mut h = mount();
    h.update(|s, _| {
        s.open_ready("v2", plan_pricing());
        assert!(!s.writes.page_action_wrote("workspace-1", ".", s.now_ms));
        let op = s.adopt.confirm_adopt(s.session.doc(), &mut s.writes, s.now_ms).expect("confirm");
        assert!(s.writes.page_action_wrote("workspace-1", ".", s.now_ms));
        let req = s.adopt.resolve_confirm_flush(op, true, &mut s.writes, &mut s.toasts, s.now_ms);
        assert!(req.is_some());
        let _ = s.adopt.resolve_adopt_reply(
            op,
            adopted(5),
            &s.session.doc,
            &s.session.history,
            &s.session.person_steps,
            &mut s.writes,
            &mut s.toasts,
            s.now_ms,
        );
        assert!(s.writes.page_action_wrote("workspace-1", ".", s.now_ms));
        assert!(!s.writes.page_action_wrote("workspace-1", ".", s.now_ms + 60_000.0));

        // Round 2 (mi1): an error reply keeps the save window for rollback saves.
        s.writes.reset();
        s.open_ready("q2", plan_plans());
        let op2 = s.adopt.confirm_adopt(s.session.doc(), &mut s.writes, s.now_ms).expect("confirm2");
        let _ = s.adopt.resolve_confirm_flush(op2, true, &mut s.writes, &mut s.toasts, s.now_ms);
        let _ = s.adopt.resolve_adopt_reply(
            op2,
            DesignAdoptResult::Error {
                error: DesignAdoptRefusal::Io,
                plan: None,
                at: None,
                unrestored: vec!["src/routes/pricing-v2.tsx".to_owned()],
            },
            &s.session.doc,
            &s.session.history,
            &s.session.person_steps,
            &mut s.writes,
            &mut s.toasts,
            s.now_ms,
        );
        assert!(s.writes.page_action_wrote("workspace-1", ".", s.now_ms));
        assert!(!s.writes.page_action_wrote("workspace-1", ".", s.now_ms + 60_000.0));

        // Flush failure sends nothing, so the write window is forgotten immediately.
        s.writes.reset();
        s.open_ready("v2", plan_pricing());
        let op3 = s.adopt.confirm_adopt(s.session.doc(), &mut s.writes, s.now_ms).expect("confirm3");
        let req3 = s.adopt.resolve_confirm_flush(op3, false, &mut s.writes, &mut s.toasts, s.now_ms);
        assert!(req3.is_none());
        assert!(!s.writes.page_action_wrote("workspace-1", ".", s.now_ms));
    });
}

/// ts: confirm moves to adopting; a changed reply returns to ready with the new plan, not a toast; success closes
#[test]
fn confirm_moves_to_adopting_changed_reply_returns_to_ready_and_success_closes() {
    let mut h = mount();
    let mut fresh = plan_pricing();
    fresh.trashed.truncate(1);
    fresh.frames = 1;
    let fresh_clone = fresh.clone();
    h.update(|s, _| {
        s.open_ready("v2", plan_pricing());
        let op = s.adopt.confirm_adopt(s.session.doc(), &mut s.writes, s.now_ms).expect("confirm");
        assert!(matches!(s.adopt.state().map(|st| &st.status), Some(AdoptStatus::Adopting { .. })));
        let _ = s.adopt.resolve_confirm_flush(op, true, &mut s.writes, &mut s.toasts, s.now_ms);
        let _ = s.adopt.resolve_adopt_reply(
            op,
            DesignAdoptResult::Error {
                error: DesignAdoptRefusal::Changed,
                plan: Some(fresh_clone.clone()),
                at: None,
                unrestored: Vec::new(),
            },
            &s.session.doc,
            &s.session.history,
            &s.session.person_steps,
            &mut s.writes,
            &mut s.toasts,
            s.now_ms,
        );
    });
    assert_eq!(
        h.state().adopt.state(),
        Some(&AdoptState {
            frame_id: "v2".to_owned(),
            opener: AdoptOpener::Menu,
            focus: None,
            status: AdoptStatus::Ready { plan: fresh, changed: true },
        })
    );
    assert!(h.by_label(&adopt_message(DesignAdoptRefusal::Changed, &DesignAdoptRefusalAt::default())).is_none());
    h.update(|s, _| {
        let op2 = s.adopt.confirm_adopt(s.session.doc(), &mut s.writes, s.now_ms).expect("confirm2");
        let req = s.adopt.resolve_confirm_flush(op2, true, &mut s.writes, &mut s.toasts, s.now_ms).expect("req");
        assert_eq!(
            req.expect,
            AdoptExpect {
                original: "src/routes/pricing.tsx".to_owned(),
                trashed: vec!["src/routes/pricing-v2.tsx".to_owned()],
            }
        );
        let _ = s.adopt.resolve_adopt_reply(
            op2,
            adopted(5),
            &s.session.doc,
            &s.session.history,
            &s.session.person_steps,
            &mut s.writes,
            &mut s.toasts,
            s.now_ms,
        );
    });
    assert!(h.state().adopt.state().is_none());
}

/// ts: round 1 (n4): a changed reply for a frame that's gone says so, not Check again
#[test]
fn changed_reply_for_frame_thats_gone_says_so_not_check_again() {
    let mut h = mount();
    h.update(|s, _| {
        s.open_ready("v2", plan_pricing());
        let op = s.adopt.confirm_adopt(s.session.doc(), &mut s.writes, s.now_ms).expect("confirm");
        let _ = s.adopt.resolve_confirm_flush(op, true, &mut s.writes, &mut s.toasts, s.now_ms);
        s.land_step(5, "chat-1");
        let _ = s.adopt.resolve_adopt_reply(
            op,
            DesignAdoptResult::Error {
                error: DesignAdoptRefusal::Changed,
                plan: Some(plan_pricing()),
                at: None,
                unrestored: Vec::new(),
            },
            &s.session.doc,
            &s.session.history,
            &s.session.person_steps,
            &mut s.writes,
            &mut s.toasts,
            s.now_ms,
        );
    });
    assert!(h.state().adopt.state().is_none());
    assert!(h.by_label(&adopt_message(DesignAdoptRefusal::NotFound, &DesignAdoptRefusalAt::default())).is_some());
    assert!(h.by_label(&adopt_message(DesignAdoptRefusal::Changed, &DesignAdoptRefusalAt::default())).is_none());
}

/// ts: a second confirm while one runs does nothing
#[test]
fn a_second_confirm_while_one_runs_does_nothing() {
    let mut h = mount();
    h.update(|s, _| {
        s.open_ready("v2", plan_pricing());
        let first = s.adopt.confirm_adopt(s.session.doc(), &mut s.writes, s.now_ms);
        let second = s.adopt.confirm_adopt(s.session.doc(), &mut s.writes, s.now_ms);
        assert!(first.is_some());
        assert!(second.is_none());
        let op = first.expect("op");
        let req = s.adopt.resolve_confirm_flush(op, true, &mut s.writes, &mut s.toasts, s.now_ms).expect("req");
        s.adopt_calls.push((req.chat_id, req.frame_id, req.workspace_id, req.expect));
        let _ = s.adopt.resolve_adopt_reply(
            op,
            adopted(5),
            &s.session.doc,
            &s.session.history,
            &s.session.person_steps,
            &mut s.writes,
            &mut s.toasts,
            s.now_ms,
        );
    });
    assert_eq!(h.state().adopt_calls.len(), 1);
}

/// ts: Esc while the confirm's flush is still saving sends nothing
#[test]
fn esc_while_the_confirms_flush_is_still_saving_sends_nothing() {
    let mut h = mount();
    h.update(|s, _| {
        s.open_ready("v2", plan_pricing());
        let op = s.adopt.confirm_adopt(s.session.doc(), &mut s.writes, s.now_ms).expect("confirm");
        s.adopt.close_adopt();
        let req = s.adopt.resolve_confirm_flush(op, true, &mut s.writes, &mut s.toasts, s.now_ms);
        assert!(req.is_none());
    });
    assert!(h.state().adopt_calls.is_empty());
    assert!(h.state().adopt.dimming().is_empty());
}

/// ts: a current success selects originalFrameId and focuses the canvas
#[test]
fn a_current_success_selects_original_frame_id_and_focuses_the_canvas() {
    let mut h = mount();
    h.update(|s, _| {
        s.open_ready("v2", plan_pricing());
        let op = s.adopt.confirm_adopt(s.session.doc(), &mut s.writes, s.now_ms).expect("confirm");
        let _ = s.adopt.resolve_confirm_flush(op, true, &mut s.writes, &mut s.toasts, s.now_ms);
        let fx = s.adopt.resolve_adopt_reply(
            op,
            adopted(5),
            &s.session.doc,
            &s.session.history,
            &s.session.person_steps,
            &mut s.writes,
            &mut s.toasts,
            s.now_ms,
        );
        s.record_effects(&fx);
    });
    assert_eq!(h.state().selected, vec![vec!["o".to_owned()]]);
    assert_eq!(h.state().focused, vec![Some(true)]);
}

/// ts: onConfirmed runs only on a dialog-current success, not on changed, an error or a dead reply
#[test]
fn on_confirmed_runs_only_on_a_dialog_current_success() {
    let mut h = mount();
    let mut confirmed = Vec::new();
    h.update(|s, _| {
        s.open_ready("v2", plan_pricing());
        let op1 = s.adopt.confirm_adopt(s.session.doc(), &mut s.writes, s.now_ms).expect("op1");
        let _ = s.adopt.resolve_confirm_flush(op1, true, &mut s.writes, &mut s.toasts, s.now_ms);
        let fx1 = s.adopt.resolve_adopt_reply(
            op1,
            DesignAdoptResult::Error {
                error: DesignAdoptRefusal::Changed,
                plan: Some(plan_pricing()),
                at: None,
                unrestored: Vec::new(),
            },
            &s.session.doc,
            &s.session.history,
            &s.session.person_steps,
            &mut s.writes,
            &mut s.toasts,
            s.now_ms,
        );
        if fx1.confirmed {
            confirmed.push("changed");
        }

        let op2 = s.adopt.confirm_adopt(s.session.doc(), &mut s.writes, s.now_ms).expect("op2");
        let _ = s.adopt.resolve_confirm_flush(op2, true, &mut s.writes, &mut s.toasts, s.now_ms);
        let fx2 = s.adopt.resolve_adopt_reply(
            op2,
            DesignAdoptResult::Error {
                error: DesignAdoptRefusal::Locked,
                plan: None,
                at: None,
                unrestored: Vec::new(),
            },
            &s.session.doc,
            &s.session.history,
            &s.session.person_steps,
            &mut s.writes,
            &mut s.toasts,
            s.now_ms,
        );
        if fx2.confirmed {
            confirmed.push("error");
        }
        assert!(s.adopt.state().is_none());
    });
    assert!(h.by_label(&adopt_message(DesignAdoptRefusal::Locked, &DesignAdoptRefusalAt::default())).is_some());

    h.update(|s, _| {
        s.open_ready("v2", plan_pricing());
        let op3 = s.adopt.confirm_adopt(s.session.doc(), &mut s.writes, s.now_ms).expect("op3");
        let _ = s.adopt.resolve_confirm_flush(op3, true, &mut s.writes, &mut s.toasts, s.now_ms);
        s.switch_scope("chat-2", "workspace-1");
        let fx3 = s.adopt.resolve_adopt_reply(
            op3,
            adopted(5),
            &s.session.doc,
            &s.session.history,
            &s.session.person_steps,
            &mut s.writes,
            &mut s.toasts,
            s.now_ms,
        );
        if fx3.confirmed {
            confirmed.push("dead");
        }
        assert!(confirmed.is_empty());

        s.switch_scope("chat-1", "workspace-1");
        s.open_ready("v2", plan_pricing());
        let op4 = s.adopt.confirm_adopt(s.session.doc(), &mut s.writes, s.now_ms).expect("op4");
        let _ = s.adopt.resolve_confirm_flush(op4, true, &mut s.writes, &mut s.toasts, s.now_ms);
        let fx4 = s.adopt.resolve_adopt_reply(
            op4,
            adopted(5),
            &s.session.doc,
            &s.session.history,
            &s.session.person_steps,
            &mut s.writes,
            &mut s.toasts,
            s.now_ms,
        );
        if fx4.confirmed {
            confirmed.push("current");
        }
    });
    assert_eq!(confirmed, vec!["current"]);
}

/// ts: unrestored names each file in the error toast
#[test]
fn unrestored_names_each_file_in_the_error_toast() {
    let mut h = mount();
    h.update(|s, _| {
        s.open_ready("v2", plan_pricing());
        let op = s.adopt.confirm_adopt(s.session.doc(), &mut s.writes, s.now_ms).expect("op");
        let _ = s.adopt.resolve_confirm_flush(op, true, &mut s.writes, &mut s.toasts, s.now_ms);
        let _ = s.adopt.resolve_adopt_reply(
            op,
            DesignAdoptResult::Error {
                error: DesignAdoptRefusal::Io,
                plan: None,
                at: None,
                unrestored: vec!["src/routes/pricing-v3.tsx".to_owned(), "src/routes/pricing.tsx".to_owned()],
            },
            &s.session.doc,
            &s.session.history,
            &s.session.person_steps,
            &mut s.writes,
            &mut s.toasts,
            s.now_ms,
        );
    });
    let expected = format!(
        "{} Adopt couldn't finish. src/routes/pricing-v3.tsx is in the Trash. src/routes/pricing.tsx couldn't be put back as it was.",
        adopt_message(DesignAdoptRefusal::Io, &DesignAdoptRefusalAt::default())
    );
    assert!(h.by_label(&expected).is_some());
}

/// ts: the Undo button appears only once stepEntry('app-adopt:<rev>') exists, and pressing it undoes that step
#[test]
fn undo_button_appears_only_once_step_entry_exists_and_pressing_it_undoes_that_step() {
    let mut h = mount();
    h.update(|s, _| {
        s.open_ready("v2", plan_pricing());
        let op = s.adopt.confirm_adopt(s.session.doc(), &mut s.writes, s.now_ms).expect("op");
        let _ = s.adopt.resolve_confirm_flush(op, true, &mut s.writes, &mut s.toasts, s.now_ms);
        let _ = s.adopt.resolve_adopt_reply(
            op,
            adopted(5),
            &s.session.doc,
            &s.session.history,
            &s.session.person_steps,
            &mut s.writes,
            &mut s.toasts,
            s.now_ms,
        );
    });
    assert!(h.by_label(ADOPTED_TEXT).is_none());
    h.update(|s, _| s.land_step(5, "chat-1"));
    assert!(h.by_label(ADOPTED_TEXT).is_some());
    let undo_btn = h.by_role("button", "Undo").expect("Undo button");
    h.click_node(&undo_btn);
    let mut got = ids(h.state().session.doc());
    got.sort();
    let mut expected = ids(&canvas(4, default_set()));
    expected.sort();
    assert_eq!(got, expected);
}

/// ts: a success whose step already removed the frame from latestDoc still gets Undo, selection and focus
#[test]
fn a_success_whose_step_already_removed_the_frame_still_gets_undo_selection_and_focus() {
    let mut h = mount();
    let mut op_slot: Option<AdoptConfirmOpId> = None;
    h.update(|s, _| {
        s.open_ready("v2", plan_pricing());
        let op = s.adopt.confirm_adopt(s.session.doc(), &mut s.writes, s.now_ms).expect("op");
        op_slot = Some(op);
        let _ = s.adopt.resolve_confirm_flush(op, true, &mut s.writes, &mut s.toasts, s.now_ms);
        s.land_step(5, "chat-1");
        assert!(matches!(s.adopt.state().map(|st| &st.status), Some(AdoptStatus::Adopting { .. })));
    });
    let op = op_slot.expect("op");
    h.update(|s, _| {
        let fx = s.adopt.resolve_adopt_reply(
            op,
            adopted(5),
            &s.session.doc,
            &s.session.history,
            &s.session.person_steps,
            &mut s.writes,
            &mut s.toasts,
            s.now_ms,
        );
        s.record_effects(&fx);
    });
    assert!(h.state().adopt.state().is_none());
    assert_eq!(h.state().selected, vec![vec!["o".to_owned()]]);
    assert_eq!(h.state().focused, vec![Some(true)]);
    assert!(h.by_role("button", "Undo").is_some());
}

/// ts: a dialog-current success toast has Undo only once its step's entry is the history's top; any other success toast has no Undo button
#[test]
fn dialog_current_success_toast_has_undo_only_when_step_entry_is_history_top() {
    let mut h = mount();
    h.update(|s, _| {
        s.open_ready("v2", plan_pricing());
        let op = s.adopt.confirm_adopt(s.session.doc(), &mut s.writes, s.now_ms).expect("op");
        let _ = s.adopt.resolve_confirm_flush(op, true, &mut s.writes, &mut s.toasts, s.now_ms);
        s.land_step(5, "chat-1");
        s.session.change(|doc| {
            let mut next = doc.clone();
            for frame in &mut next.frames {
                if frame.id == "n" {
                    frame.x = 50.0;
                }
            }
            next
        });
        let _ = s.adopt.resolve_adopt_reply(
            op,
            adopted(5),
            &s.session.doc,
            &s.session.history,
            &s.session.person_steps,
            &mut s.writes,
            &mut s.toasts,
            s.now_ms,
        );
    });
    assert!(h.by_label(HINT_TEXT).is_some());
    assert!(h.by_role("button", "Undo").is_none());
}

/// ts: a success whose step never reaches the canvas toasts without Undo after the wait
#[test]
fn a_success_whose_step_never_reaches_the_canvas_toasts_without_undo_after_the_wait() {
    let mut h = mount();
    h.update(|s, _| {
        s.open_ready("v2", plan_pricing());
        let op = s.adopt.confirm_adopt(s.session.doc(), &mut s.writes, s.now_ms).expect("op");
        let _ = s.adopt.resolve_confirm_flush(op, true, &mut s.writes, &mut s.toasts, s.now_ms);
        let _ = s.adopt.resolve_adopt_reply(
            op,
            adopted(5),
            &s.session.doc,
            &s.session.history,
            &s.session.person_steps,
            &mut s.writes,
            &mut s.toasts,
            s.now_ms,
        );
        s.now_ms += TRASH_UNDO_WAIT_MS - 1.0;
        s.adopt.tick(&mut s.toasts, s.now_ms);
    });
    assert!(h.by_label(HINT_TEXT).is_none());
    h.update(|s, _| {
        s.now_ms += 1.0;
        s.adopt.tick(&mut s.toasts, s.now_ms);
    });
    assert!(h.by_label(HINT_TEXT).is_some());
    assert!(h.by_role("button", "Undo").is_none());
}

/// ts: a local edit after Adopt's step makes the toast's Undo answer 'Undo isn't available here' and undo nothing
#[test]
fn local_edit_after_adopt_step_makes_toast_undo_unavailable() {
    let mut h = mount();
    h.update(|s, _| {
        s.open_ready("v2", plan_pricing());
        let op = s.adopt.confirm_adopt(s.session.doc(), &mut s.writes, s.now_ms).expect("op");
        let _ = s.adopt.resolve_confirm_flush(op, true, &mut s.writes, &mut s.toasts, s.now_ms);
        let _ = s.adopt.resolve_adopt_reply(
            op,
            adopted(5),
            &s.session.doc,
            &s.session.history,
            &s.session.person_steps,
            &mut s.writes,
            &mut s.toasts,
            s.now_ms,
        );
        s.land_step(5, "chat-1");
    });
    let undo = h.by_role("button", "Undo").expect("Undo");
    h.update(|s, _| {
        s.session.change(|doc| {
            let mut next = doc.clone();
            for frame in &mut next.frames {
                if frame.id == "n" {
                    frame.x = 50.0;
                }
            }
            next
        });
        assert_eq!(s.session.doc().revision, 5);
    });
    h.click_node(&undo);
    assert!(h.by_label("Undo isn't available here. Press ⌘Z to undo the Adopt step.").is_some());
    assert_eq!(ids(h.state().session.doc()), vec!["n", "o", "q", "q2"]);
    assert_eq!(h.state().session.doc().frames.iter().find(|f| f.id == "n").map(|f| f.x), Some(50.0));
}

/// ts: pressing an Adopt toast's Undo after a chat switch, or after a refetch carried the history over, undoes nothing in either canvas
#[test]
fn pressing_adopt_toast_undo_after_chat_switch_or_refetch_undoes_nothing() {
    let mut h = mount();
    h.update(|s, _| {
        s.open_ready("v2", plan_pricing());
        let op = s.adopt.confirm_adopt(s.session.doc(), &mut s.writes, s.now_ms).expect("op");
        let _ = s.adopt.resolve_confirm_flush(op, true, &mut s.writes, &mut s.toasts, s.now_ms);
        let _ = s.adopt.resolve_adopt_reply(
            op,
            adopted(5),
            &s.session.doc,
            &s.session.history,
            &s.session.person_steps,
            &mut s.writes,
            &mut s.toasts,
            s.now_ms,
        );
        s.land_step(5, "chat-1");
    });
    let undo = h.by_role("button", "Undo").expect("Undo");
    h.update(|s, _| s.switch_scope("chat-2", "workspace-1"));
    h.click_node(&undo);
    assert!(h.by_label("Undo isn't available here. Press ⌘Z to undo the Adopt step.").is_some());
    assert_eq!(ids(h.state().session.doc()), vec!["n", "o", "q", "q2"]);

    // Second Adopt whose history another chat's change carries over.
    let mut h2 = mount();
    h2.update(|s, _| {
        s.stored = canvas(6, default_set());
        s.session.reset_scope("chat-1", "workspace-1", s.stored.clone());
        s.open_ready("v2", plan_pricing());
        let op = s.adopt.confirm_adopt(s.session.doc(), &mut s.writes, s.now_ms).expect("op");
        let _ = s.adopt.resolve_confirm_flush(op, true, &mut s.writes, &mut s.toasts, s.now_ms);
        let _ = s.adopt.resolve_adopt_reply(
            op,
            adopted(7),
            &s.session.doc,
            &s.session.history,
            &s.session.person_steps,
            &mut s.writes,
            &mut s.toasts,
            s.now_ms,
        );
        s.land_step(7, "chat-1");
    });
    let second = h2.by_role("button", "Undo").expect("second Undo");
    h2.update(|s, _| {
        let mut frames = s.stored.frames.clone();
        frames.push(note("b", 900.0));
        s.stored = canvas(8, frames);
        s.session.apply_remote_update("chat-b", s.stored.clone(), None);
        s.adopt.sync_canvas(&s.session.doc, &s.session.history, &s.session.person_steps, &mut s.toasts, s.now_ms);
    });
    h2.click_node(&second);
    assert!(h2.by_label("Undo isn't available here. Press ⌘Z to undo the Adopt step.").is_some());
    assert_eq!(ids(h2.state().session.doc()), vec!["n", "o", "q", "q2", "b"]);
}

/// ts: an Adopt reply after a chat switch toasts without Undo and selects nothing
#[test]
fn an_adopt_reply_after_a_chat_switch_toasts_without_undo_and_selects_nothing() {
    let mut h = mount();
    h.update(|s, _| {
        s.open_ready("v2", plan_pricing());
        let op = s.adopt.confirm_adopt(s.session.doc(), &mut s.writes, s.now_ms).expect("op");
        let _ = s.adopt.resolve_confirm_flush(op, true, &mut s.writes, &mut s.toasts, s.now_ms);
        s.switch_scope("chat-2", "workspace-1");
        let fx = s.adopt.resolve_adopt_reply(
            op,
            adopted(5),
            &s.session.doc,
            &s.session.history,
            &s.session.person_steps,
            &mut s.writes,
            &mut s.toasts,
            s.now_ms,
        );
        s.record_effects(&fx);
    });
    assert!(h.by_label(DEAD_TEXT).is_some());
    assert!(h.by_role("button", "Undo").is_none());
    assert!(h.state().selected.is_empty());
    assert!(h.state().focused.is_empty());
}

/// ts: a success that lands after chat-1 → chat-2 → chat-1 on one mount is dead: toast without Undo, no selection
#[test]
fn success_after_same_mount_round_trip_is_dead() {
    let mut h = mount();
    h.update(|s, _| {
        s.open_ready("v2", plan_pricing());
        let op = s.adopt.confirm_adopt(s.session.doc(), &mut s.writes, s.now_ms).expect("op");
        let _ = s.adopt.resolve_confirm_flush(op, true, &mut s.writes, &mut s.toasts, s.now_ms);
        s.switch_scope("chat-2", "workspace-1");
        s.switch_scope("chat-1", "workspace-1");
        let fx = s.adopt.resolve_adopt_reply(
            op,
            adopted(5),
            &s.session.doc,
            &s.session.history,
            &s.session.person_steps,
            &mut s.writes,
            &mut s.toasts,
            s.now_ms,
        );
        s.record_effects(&fx);
        s.land_step(5, "chat-1");
    });
    assert!(h.by_label(DEAD_TEXT).is_some());
    assert!(h.by_role("button", "Undo").is_none());
    assert!(h.state().selected.is_empty());
}

/// ts: the scope reset runs before the pending watch: switching to a chat at the same revision shows the old toast without Undo
#[test]
fn scope_reset_runs_before_pending_watch() {
    let mut h = mount();
    h.update(|s, _| {
        s.open_ready("v2", plan_pricing());
        let op = s.adopt.confirm_adopt(s.session.doc(), &mut s.writes, s.now_ms).expect("op");
        let _ = s.adopt.resolve_confirm_flush(op, true, &mut s.writes, &mut s.toasts, s.now_ms);
        let _ = s.adopt.resolve_adopt_reply(
            op,
            adopted(5),
            &s.session.doc,
            &s.session.history,
            &s.session.person_steps,
            &mut s.writes,
            &mut s.toasts,
            s.now_ms,
        );
        s.stored = canvas(5, default_set());
        s.switch_scope("chat-2", "workspace-1");
    });
    assert!(h.by_label(DEAD_TEXT).is_some());
    assert!(h.by_role("button", "Undo").is_none());
}

/// ts: a reply queued in pendingAdopt doesn't offer Undo after a switch to another chat at the same revision
#[test]
fn pending_adopt_does_not_offer_undo_after_switch_to_chat_at_same_revision() {
    let mut h = mount();
    h.update(|s, _| {
        s.open_ready("v2", plan_pricing());
        let op = s.adopt.confirm_adopt(s.session.doc(), &mut s.writes, s.now_ms).expect("op");
        let _ = s.adopt.resolve_confirm_flush(op, true, &mut s.writes, &mut s.toasts, s.now_ms);
        let _ = s.adopt.resolve_adopt_reply(
            op,
            adopted(5),
            &s.session.doc,
            &s.session.history,
            &s.session.person_steps,
            &mut s.writes,
            &mut s.toasts,
            s.now_ms,
        );
        s.switch_scope("chat-2", "workspace-1");
    });
    assert!(h.by_label(DEAD_TEXT).is_some());
    h.update(|s, _| s.land_step(5, "chat-2"));
    let count = h.state().toast_titles().iter().filter(|t| t.starts_with("Adopted v2")).count();
    assert_eq!(count, 1);
    assert!(h.by_role("button", "Undo").is_none());
}

/// ts: Esc while adopting closes the dialog; the late success shows only its toast
#[test]
fn esc_while_adopting_closes_dialog_and_late_success_shows_only_toast() {
    let mut h = mount();
    h.update(|s, _| {
        s.open_ready("v2", plan_pricing());
        let op = s.adopt.confirm_adopt(s.session.doc(), &mut s.writes, s.now_ms).expect("op");
        let req = s.adopt.resolve_confirm_flush(op, true, &mut s.writes, &mut s.toasts, s.now_ms).expect("req");
        s.adopt_calls.push((req.chat_id, req.frame_id, req.workspace_id, req.expect));
        s.adopt.close_adopt();
        assert!(s.adopt.state().is_none());
        s.land_step(5, "chat-1");
        let fx = s.adopt.resolve_adopt_reply(
            op,
            adopted(5),
            &s.session.doc,
            &s.session.history,
            &s.session.person_steps,
            &mut s.writes,
            &mut s.toasts,
            s.now_ms,
        );
        s.record_effects(&fx);
    });
    assert_eq!(h.state().adopt_calls.len(), 1);
    assert!(h.by_label(HINT_TEXT).is_some());
    assert!(h.by_role("button", "Undo").is_none());
    assert!(h.state().selected.is_empty());
    assert!(h.state().focused.is_empty());
}

/// ts: Esc on set A while adopting, then opening set B: A's success leaves B's dialog open, selects nothing, and its toast has no Undo button
#[test]
fn esc_on_set_a_while_adopting_then_opening_set_b_leaves_b_open() {
    let mut h = mount();
    h.update(|s, _| {
        s.open_ready("v2", plan_pricing());
        let op = s.adopt.confirm_adopt(s.session.doc(), &mut s.writes, s.now_ms).expect("op");
        let _ = s.adopt.resolve_confirm_flush(op, true, &mut s.writes, &mut s.toasts, s.now_ms);
        s.adopt.close_adopt();
        s.open_ready("q2", plan_plans());
        let fx = s.adopt.resolve_adopt_reply(
            op,
            adopted(5),
            &s.session.doc,
            &s.session.history,
            &s.session.person_steps,
            &mut s.writes,
            &mut s.toasts,
            s.now_ms,
        );
        s.record_effects(&fx);
    });
    assert_eq!(h.state().adopt.state().map(|st| st.frame_id.as_str()), Some("q2"));
    assert!(matches!(h.state().adopt.state().map(|st| &st.status), Some(AdoptStatus::Ready { .. })));
    assert!(h.by_label(HINT_TEXT).is_some());
    assert!(h.by_role("button", "Undo").is_none());
    assert!(h.state().selected.is_empty());
}

/// ts: openAdopt on a set whose Adopt is still running opens nothing, and focuses that set's open dialog if there is one
#[test]
fn open_adopt_on_running_set_focuses_open_dialog_or_toasts_still_finishing() {
    let mut h = mount();
    h.update(|s, _| {
        s.open_ready("v2", plan_pricing());
        let op = s.adopt.confirm_adopt(s.session.doc(), &mut s.writes, s.now_ms).expect("op");
        let _ = s.adopt.resolve_confirm_flush(op, true, &mut s.writes, &mut s.toasts, s.now_ms);
        let before_focus = s.adopt.state().and_then(|st| st.focus);
        let res = s.adopt.open_adopt("v3", AdoptOpener::Header, s.session.doc(), &mut s.toasts, s.now_ms);
        assert!(res.took_focus_or_opened());
        assert_eq!(s.adopt.state().map(|st| st.frame_id.as_str()), Some("v2"));
        assert!(matches!(s.adopt.state().map(|st| &st.status), Some(AdoptStatus::Adopting { .. })));
        assert_ne!(s.adopt.state().and_then(|st| st.focus), before_focus);

        s.adopt.close_adopt();
        let res2 = s.adopt.open_adopt("v2", AdoptOpener::Menu, s.session.doc(), &mut s.toasts, s.now_ms);
        assert!(!res2.took_focus_or_opened());
        assert!(s.adopt.state().is_none());
        assert_eq!(s.plan_calls.len(), 1);
        // Another set still opens.
        s.open_ready("q2", plan_plans());
        let _ = s.adopt.resolve_adopt_reply(
            op,
            adopted(5),
            &s.session.doc,
            &s.session.history,
            &s.session.person_steps,
            &mut s.writes,
            &mut s.toasts,
            s.now_ms,
        );
    });
    assert!(h.by_label(ADOPT_STILL_FINISHING).is_some());
}

/// ts: round 1 (n6): opening the frame whose dialog is open only asks it to take focus, with no new flush or plan
#[test]
fn opening_frame_whose_dialog_is_open_only_asks_focus_no_new_flush_or_plan() {
    let mut h = mount();
    h.update(|s, _| {
        s.open_ready("v2", plan_pricing());
        let before_focus = s.adopt.state().and_then(|st| st.focus);
        let res = s.adopt.open_adopt("v2", AdoptOpener::Header, s.session.doc(), &mut s.toasts, s.now_ms);
        assert!(res.took_focus_or_opened());
        assert!(matches!(s.adopt.state().map(|st| &st.status), Some(AdoptStatus::Ready { .. })));
        assert_ne!(s.adopt.state().and_then(|st| st.focus), before_focus);
    });
    assert_eq!(h.state().plan_calls.len(), 1);
    assert_eq!(h.state().flushes, 1);
}

/// ts: busy and dimming from before a switch don't block or dim anything after it
#[test]
fn busy_and_dimming_from_before_switch_do_not_block_or_dim_after_it() {
    let mut h = mount();
    h.update(|s, _| {
        s.open_ready("v2", plan_pricing());
        let first = s.adopt.confirm_adopt(s.session.doc(), &mut s.writes, s.now_ms).expect("first");
        let req1 = s.adopt.resolve_confirm_flush(first, true, &mut s.writes, &mut s.toasts, s.now_ms).expect("req1");
        s.adopt_calls.push((req1.chat_id, req1.frame_id, req1.workspace_id, req1.expect));
        assert_eq!(s.adopt.dimming().len(), 2);

        s.switch_scope("chat-2", "workspace-1");
        assert!(s.adopt.dimming().is_empty());

        s.open_ready("v2", plan_pricing());
        let second = s.adopt.confirm_adopt(s.session.doc(), &mut s.writes, s.now_ms).expect("second");
        let req2 = s.adopt.resolve_confirm_flush(second, true, &mut s.writes, &mut s.toasts, s.now_ms).expect("req2");
        s.adopt_calls.push((req2.chat_id, req2.frame_id, req2.workspace_id, req2.expect));
        assert_eq!(s.adopt_calls.len(), 2);

        // Old reply does not undim the new Adopt's frames.
        let _ = s.adopt.resolve_adopt_reply(
            first,
            adopted(5),
            &s.session.doc,
            &s.session.history,
            &s.session.person_steps,
            &mut s.writes,
            &mut s.toasts,
            s.now_ms,
        );
        let dimmed: Vec<String> = s.adopt.dimming().iter().cloned().collect();
        assert_eq!(dimmed, vec!["v2", "v3"]);

        let _ = s.adopt.resolve_adopt_reply(
            second,
            DesignAdoptResult::Error { error: DesignAdoptRefusal::Io, plan: None, at: None, unrestored: Vec::new() },
            &s.session.doc,
            &s.session.history,
            &s.session.person_steps,
            &mut s.writes,
            &mut s.toasts,
            s.now_ms,
        );
        assert!(s.adopt.dimming().is_empty());
    });
}

/// ts: a dialog whose frame another writer removed closes; ⌘Z bringing the frame back doesn't reopen it
#[test]
fn dialog_whose_frame_removed_closes_and_undo_does_not_reopen_it() {
    let mut h = mount();
    h.update(|s, _| {
        s.open_ready("v2", plan_pricing());
        let frames: Vec<DesignFrame> = s.stored.frames.iter().filter(|f| f.id != "v2").cloned().collect();
        s.stored = canvas(5, frames);
        s.session.apply_remote_update("chat-b", s.stored.clone(), None);
        s.adopt.sync_canvas(&s.session.doc, &s.session.history, &s.session.person_steps, &mut s.toasts, s.now_ms);
        assert!(s.adopt.state().is_none());

        s.open_ready("v3", plan_pricing());
        s.session.change(|doc| {
            let mut next = doc.clone();
            next.frames.retain(|f| f.id != "v3");
            next
        });
        s.adopt.sync_canvas(&s.session.doc, &s.session.history, &s.session.person_steps, &mut s.toasts, s.now_ms);
        assert!(s.adopt.state().is_none());

        assert!(s.session.undo());
        s.adopt.sync_canvas(&s.session.doc, &s.session.history, &s.session.person_steps, &mut s.toasts, s.now_ms);
        assert!(s.session.doc().frames.iter().any(|f| f.id == "v3"));
        assert!(s.adopt.state().is_none());
    });
}

/// ts: askAidenToAdopt adds an adopt chip with the refusal's reason and focuses the composer
#[test]
fn ask_aiden_to_adopt_adds_adopt_chip_with_refusal_reason_and_focuses_composer() {
    let mut h = mount();
    h.update(|s, tx| {
        let OpenAdoptOutcome::Opened(op) =
            s.adopt.open_adopt("v2", AdoptOpener::Menu, s.session.doc(), &mut s.toasts, s.now_ms)
        else {
            panic!("opened");
        };
        let _ = s.adopt.resolve_open_flush(op, true, &mut s.toasts, s.now_ms);
        s.adopt.resolve_plan_reply(
            op,
            DesignAdoptPlanReply::Refused { error: DesignAdoptRefusal::RelativeImports, at: None },
            s.session.doc(),
        );
        let mut said = Vec::new();
        let moved =
            s.adopt.ask_aiden_to_adopt(s.session.doc(), &s.chips, &mut |msg| said.push(msg), &mut s.toasts, s.now_ms);
        s.said.extend(said);
        if moved {
            tx.focus("composer-input", false);
        }
    });
    let chips = h.state().chips.peek("chat-1").map(|p| p.chips).unwrap_or_default();
    assert_eq!(chips.len(), 1);
    match &chips[0] {
        DesignChip::Adopt(chip) => {
            assert_eq!(chip.reason, "relative-imports");
            assert_eq!(chip.original.frame_id, "o");
            assert_eq!(chip.direction.n, 2);
        }
        other => panic!("expected Adopt chip, got {other:?}"),
    }
    assert_eq!(h.focused().as_deref(), Some("composer-input"));
    assert!(h.state().adopt.state().is_none());
    assert!(h.state().said.iter().any(|t| t.starts_with("Added")));
}

/// ts: adoptMessage words every refusal, moved and changed included
#[test]
fn adopt_message_words_every_refusal_moved_and_changed_included() {
    let words: Vec<String> =
        DesignAdoptRefusal::ALL.iter().map(|&err| adopt_message(err, &DesignAdoptRefusalAt::default())).collect();
    for (idx, text) in words.iter().enumerate() {
        assert!(!text.is_empty() && text.ends_with('.'), "{:?}", DesignAdoptRefusal::ALL[idx]);
    }
    let unique: BTreeSet<&str> = words.iter().map(String::as_str).collect();
    assert_eq!(unique.len(), words.len());

    let none = DesignAdoptRefusalAt::default();
    assert_eq!(
        adopt_message(DesignAdoptRefusal::NotDirection, &none),
        "This frame isn't a direction of a page on this canvas."
    );
    assert_eq!(
        adopt_message(DesignAdoptRefusal::Convention, &none),
        "This direction and its page are made by different kinds of route files."
    );
    assert_eq!(
        adopt_message(DesignAdoptRefusal::Changed, &none),
        "The page's files changed since you opened this. Check again."
    );
    assert_eq!(
        adopt_message(DesignAdoptRefusal::Moved, &none),
        "This chat moved to another workspace, so nothing was changed."
    );
    assert!(
        adopt_message(DesignAdoptRefusal::ConfigRouter, &none)
            .ends_with("so this direction can't be adopted from here.")
    );
    assert_eq!(
        adopt_message(DesignAdoptRefusal::NotRegular, &none),
        "One of these page files is a link or not a regular file, so Adopt can't change it."
    );
    assert_eq!(
        adopt_message(
            DesignAdoptRefusal::NotRegular,
            &DesignAdoptRefusalAt { route: None, file: Some("src/routes/pricing-v2.tsx".to_owned()) }
        ),
        "src/routes/pricing-v2.tsx is a link or not a regular file, so Adopt can't change it."
    );
    assert_eq!(
        adopt_message(
            DesignAdoptRefusal::NoFile,
            &DesignAdoptRefusalAt { route: Some("/pricing-v3".to_owned()), file: None }
        ),
        "No single file in the app makes /pricing-v3."
    );
    assert_eq!(adopt_message(DesignAdoptRefusal::NoFile, &none), "No single file in the app makes one of these pages.");
    assert_eq!(
        adopt_message(
            DesignAdoptRefusal::Dynamic,
            &DesignAdoptRefusalAt { route: Some("/blog/$slug".to_owned()), file: None }
        ),
        "/blog/$slug comes from a dynamic route, so its file serves other pages too."
    );
    assert_eq!(
        adopt_message(
            DesignAdoptRefusal::Layout,
            &DesignAdoptRefusalAt { route: Some("/pricing".to_owned()), file: None }
        ),
        "The file that makes /pricing is also the layout of the pages under it."
    );
    assert_eq!(
        adopt_message(
            DesignAdoptRefusal::SeveralFiles,
            &DesignAdoptRefusalAt { route: Some("/pricing-v2".to_owned()), file: None }
        ),
        "More than one file makes /pricing-v2, so it isn't clear which one to use."
    );
    assert_eq!(
        adopt_message(
            DesignAdoptRefusal::TooLarge,
            &DesignAdoptRefusalAt { route: None, file: Some("src/routes/pricing.tsx".to_owned()) }
        ),
        "src/routes/pricing.tsx is too large to be adopted here."
    );
    assert_eq!(
        adopt_message(DesignAdoptRefusal::TooMany, &none),
        "This page has more directions than Adopt can take at once."
    );
    for err in [
        DesignAdoptRefusal::Layout,
        DesignAdoptRefusal::NoFile,
        DesignAdoptRefusal::SeveralFiles,
        DesignAdoptRefusal::Dynamic,
        DesignAdoptRefusal::NotRegular,
        DesignAdoptRefusal::TooMany,
        DesignAdoptRefusal::Truncated,
    ] {
        let msg = adopt_message(err, &none);
        assert!(
            !msg.contains("this page's") && !msg.contains("left alone") && !msg.contains("copies"),
            "{err:?}: {msg}"
        );
    }
}

/// ts: Adopt dismisses any lingering app-saved toast for the workspace before showing its Undo toast
#[test]
fn adopt_dismisses_lingering_app_saved_toast_before_showing_undo_toast() {
    let mut h = mount();
    h.update(|s, _| {
        let id = app_saved_toast_id("workspace-1");
        s.toasts.push_named(Some(&id), ToastKind::Normal, "2 files saved · 1 frame updated", None, s.now_ms);
    });
    assert!(h.by_label("2 files saved · 1 frame updated").is_some());
    h.update(|s, _| {
        s.open_ready("v2", plan_pricing());
        let op = s.adopt.confirm_adopt(s.session.doc(), &mut s.writes, s.now_ms).expect("op");
        let _ = s.adopt.resolve_confirm_flush(op, true, &mut s.writes, &mut s.toasts, s.now_ms);
        let _ = s.adopt.resolve_adopt_reply(
            op,
            adopted(5),
            &s.session.doc,
            &s.session.history,
            &s.session.person_steps,
            &mut s.writes,
            &mut s.toasts,
            s.now_ms,
        );
        s.land_step(5, "chat-1");
        s.now_ms += 350.0;
        s.toasts.tick(s.now_ms);
    });
    assert!(h.by_label(ADOPTED_TEXT).is_some());
    assert!(h.by_label("2 files saved · 1 frame updated").is_none());
}

/// ts: a late Adopt reply after a workspace switch dismisses only the originating workspace's app-saved toast
#[test]
fn late_adopt_reply_after_workspace_switch_dismisses_only_originating_workspaces_toast() {
    let mut h = mount();
    let mut queue = VecDeque::new();
    h.update(|s, _| {
        s.open_ready("v2", plan_pricing());
        let op = s.adopt.confirm_adopt(s.session.doc(), &mut s.writes, s.now_ms).expect("op");
        let _ = s.adopt.resolve_confirm_flush(op, true, &mut s.writes, &mut s.toasts, s.now_ms);
        queue.push_back(op);
        let id1 = app_saved_toast_id("workspace-1");
        let id2 = app_saved_toast_id("workspace-2");
        s.toasts.push_named(Some(&id1), ToastKind::Normal, "ws-1 saved · 1 frame updated", None, s.now_ms);
        s.toasts.push_named(Some(&id2), ToastKind::Normal, "ws-2 saved · 1 frame updated", None, s.now_ms);
    });
    assert!(h.by_label("ws-1 saved · 1 frame updated").is_some());
    assert!(h.by_label("ws-2 saved · 1 frame updated").is_some());

    let op = queue.pop_front().expect("op");
    h.update(|s, _| {
        s.switch_scope("chat-2", "workspace-2");
        let _ = s.adopt.resolve_adopt_reply(
            op,
            adopted(5),
            &s.session.doc,
            &s.session.history,
            &s.session.person_steps,
            &mut s.writes,
            &mut s.toasts,
            s.now_ms,
        );
        s.now_ms += 350.0;
        s.toasts.tick(s.now_ms);
    });
    assert!(h.by_label(ADOPTED_TEXT).is_some());
    assert!(h.by_label("ws-1 saved · 1 frame updated").is_none());
    assert!(h.by_label("ws-2 saved · 1 frame updated").is_some());
}
