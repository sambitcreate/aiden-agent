//! port-of: renderer/design/app-page-actions.test.tsx

use aiden_design_canvas::canvas_tools::app_page_ledger::{PageFileAction, PageFileFailureReason, PageFileOutcome};
use aiden_design_core::app_frame::AppViewport;
use aiden_design_core::schema::{DesignAuthor, DesignCanvas, DesignFrame, DesignFrameKind, empty_design_canvas};
use aiden_feature_design_mode::app_actions::app_page_actions::{
    AppPageActionsController, DuplicateAppPageReply, PageActionEffect, PageActionError, TRASH_UNDO_WAIT_MS,
    TrashAppPageReply, first_variant_path,
};
use aiden_feature_design_mode::app_actions::support::{AppToastStackExt, FrameFeedbackStore, NamedToastStack};
use aiden_keymap::KeyboardPlatform;
use aiden_rune_test::Harness;
use aiden_theme::{AppearanceConfig, SystemAppearance, apply};
use aiden_ui::components::toast_view::toaster;
use aiden_ui::motion::Motion;
use aiden_ui::pal::Pal;
use aiden_ui::toast::ToastId;
use aiden_ui::typo::Type;
use pretty_assertions::assert_eq;
use rune::{Cx, El, Tx, col};

fn app_frame(id: &str, title: &str, route: &str, app_root: &str) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::App, title, "page-1");
    f.w = 640.0;
    f.h = 436.0;
    f.created_by = DesignAuthor::Aiden;
    f.app_root = Some(app_root.to_owned());
    f.route = Some(route.to_owned());
    f.viewport = Some(AppViewport { width: 1280, height: 800 });
    f.scale = Some(0.5);
    f
}

fn pricing_app() -> DesignFrame {
    app_frame("app-1", "Pricing", "/pricing", ".")
}

fn canvas(revision: u64, frames: Vec<DesignFrame>) -> DesignCanvas {
    let mut doc = empty_design_canvas();
    doc.revision = revision;
    doc.frames = frames;
    doc
}

struct PageActionsState {
    ctrl: AppPageActionsController,
    doc: DesignCanvas,
    doc_token: u64,
    writes: FrameFeedbackStore,
    toasts: NamedToastStack,
    undone: Vec<u32>,
    now_ms: f64,
}

impl PageActionsState {
    fn new(doc: DesignCanvas) -> Self {
        Self {
            ctrl: AppPageActionsController::new("chat-1", "ws-1", KeyboardPlatform::Darwin),
            doc,
            doc_token: 1,
            writes: FrameFeedbackStore::new(),
            toasts: NamedToastStack::new(),
            undone: Vec::new(),
            now_ms: 100.0,
        }
    }

    fn show(&mut self, doc: DesignCanvas) {
        self.doc = doc;
        self.doc_token += 1;
        self.ctrl.on_doc_updated(&self.doc, self.doc_token, &mut self.toasts, self.now_ms);
    }
}

fn view(s: &PageActionsState, _cx: &mut Cx<PageActionsState>) -> El {
    let applied = apply(&AppearanceConfig::default(), SystemAppearance::default());
    let p = Pal::new(&applied);
    let t = Type::of(&applied);
    let m = Motion::new(true);
    let toaster_el = toaster(
        s.toasts.stack(),
        800.0,
        std::rc::Rc::new(|st: &mut PageActionsState, id: ToastId, _action: &str, _tx: &mut Tx| {
            let now = st.now_ms;
            let token = st.doc_token;
            if let Some(PageActionEffect::Undo) =
                st.ctrl.on_toast_action(id, &st.doc, token, |_, _| true, &mut st.toasts, now)
            {
                st.undone.push(1);
            }
            st.toasts.dismiss(id, now);
        }),
        &m,
        &p,
        &t,
    );
    col().w_full().h_full().fill(p.window_base).child(toaster_el)
}

fn mount(doc: DesignCanvas) -> Harness<PageActionsState> {
    Harness::mount(PageActionsState::new(doc), view, (800.0, 600.0), false)
}

fn pricing_trash_reply(revision: u64) -> TrashAppPageReply {
    TrashAppPageReply::Ok {
        trashed: "src/routes/pricing.tsx".to_owned(),
        route: "/pricing".to_owned(),
        removed: vec!["app-1".to_owned()],
        revision,
    }
}

/// ts: a Trash whose revision never reaches the canvas shows a toast without Undo after 5 s
#[test]
fn trash_whose_revision_never_reaches_canvas_toasts_without_undo_after_5s() {
    let mut h = mount(canvas(1, vec![pricing_app()]));
    h.update(|s, _| {
        let (op, _) = s.ctrl.start_trash_app_page("app-1", &s.doc, &mut s.writes, s.now_ms).expect("trash");
        assert!(s.ctrl.resolve_trash_flush(op, true, &mut s.writes, &mut s.toasts, s.now_ms));
        let _ = s.ctrl.resolve_trash_reply(
            op,
            pricing_trash_reply(9),
            &s.doc,
            s.doc_token,
            &mut s.writes,
            &mut s.toasts,
            s.now_ms,
        );
        s.now_ms += TRASH_UNDO_WAIT_MS - 1.0;
        s.ctrl.tick(&mut s.toasts, s.now_ms);
    });
    assert!(h.by_label("Moved src/routes/pricing.tsx to the Trash. Press ⌘Z to undo.").is_none());
    h.update(|s, _| {
        s.now_ms += 1.0;
        s.ctrl.tick(&mut s.toasts, s.now_ms);
    });
    assert!(h.by_label("Moved src/routes/pricing.tsx to the Trash. Press ⌘Z to undo.").is_some());
    assert!(h.by_role("button", "Undo").is_none());
    assert!(h.state().undone.is_empty());
}

/// ts: the Trash's Undo undoes it while the canvas still shows the Trash step
#[test]
fn trash_undo_undoes_while_canvas_still_shows_trash_step() {
    let mut h = mount(canvas(8, vec![pricing_app()]));
    h.update(|s, _| {
        let (op, _) = s.ctrl.start_trash_app_page("app-1", &s.doc, &mut s.writes, s.now_ms).expect("trash");
        assert!(s.ctrl.resolve_trash_flush(op, true, &mut s.writes, &mut s.toasts, s.now_ms));
        let _ = s.ctrl.resolve_trash_reply(
            op,
            pricing_trash_reply(9),
            &s.doc,
            s.doc_token,
            &mut s.writes,
            &mut s.toasts,
            s.now_ms,
        );
        s.show(canvas(9, Vec::new()));
    });
    let btn = h.by_role("button", "Undo").expect("Undo");
    h.click_node(&btn);
    assert_eq!(h.state().undone, vec![1]);
}

/// ts: a Trash the canvas first shows inside a later revision gets no Undo
#[test]
fn trash_first_shown_inside_later_revision_gets_no_undo() {
    let mut h = mount(canvas(8, vec![pricing_app()]));
    h.update(|s, _| {
        let (op, _) = s.ctrl.start_trash_app_page("app-1", &s.doc, &mut s.writes, s.now_ms).expect("trash");
        assert!(s.ctrl.resolve_trash_flush(op, true, &mut s.writes, &mut s.toasts, s.now_ms));
        let _ = s.ctrl.resolve_trash_reply(
            op,
            pricing_trash_reply(9),
            &s.doc,
            s.doc_token,
            &mut s.writes,
            &mut s.toasts,
            s.now_ms,
        );
        s.show(canvas(10, Vec::new()));
    });
    assert!(h.by_label("Moved src/routes/pricing.tsx to the Trash. Press ⌘Z to undo.").is_some());
    assert!(h.by_role("button", "Undo").is_none());
    assert!(h.state().undone.is_empty());
}

/// ts: the toast's Undo undoes nothing once the canvas has moved on
#[test]
fn toasts_undo_undoes_nothing_once_canvas_moved_on() {
    let mut h = mount(canvas(8, vec![pricing_app()]));
    h.update(|s, _| {
        let (op, _) = s.ctrl.start_trash_app_page("app-1", &s.doc, &mut s.writes, s.now_ms).expect("trash");
        assert!(s.ctrl.resolve_trash_flush(op, true, &mut s.writes, &mut s.toasts, s.now_ms));
        let _ = s.ctrl.resolve_trash_reply(
            op,
            pricing_trash_reply(9),
            &s.doc,
            s.doc_token,
            &mut s.writes,
            &mut s.toasts,
            s.now_ms,
        );
        s.show(canvas(9, Vec::new()));
    });
    let btn = h.by_role("button", "Undo").expect("Undo");
    h.update(|s, _| {
        let mut note = pricing_app();
        note.id = "note".to_owned();
        note.kind = DesignFrameKind::Note;
        note.text = Some("x".to_owned());
        s.show(canvas(9, vec![note]));
    });
    h.click_node(&btn);
    assert!(h.state().undone.is_empty());
    assert!(h.by_label("The canvas changed since the Trash. Press ⌘Z to undo it.").is_some());
}

/// ts: two pages trashed one after the other each get their toast once the canvas shows them
#[test]
fn two_pages_trashed_one_after_another_each_get_their_toast() {
    let about = app_frame("app-2", "About", "/about", ".");
    let mut h = mount(canvas(8, vec![pricing_app(), about.clone()]));
    h.update(|s, _| {
        let (op1, _) = s.ctrl.start_trash_app_page("app-1", &s.doc, &mut s.writes, s.now_ms).expect("op1");
        assert!(s.ctrl.resolve_trash_flush(op1, true, &mut s.writes, &mut s.toasts, s.now_ms));
        let _ = s.ctrl.resolve_trash_reply(
            op1,
            pricing_trash_reply(9),
            &s.doc,
            s.doc_token,
            &mut s.writes,
            &mut s.toasts,
            s.now_ms,
        );
        let (op2, _) = s.ctrl.start_trash_app_page("app-2", &s.doc, &mut s.writes, s.now_ms).expect("op2");
        assert!(s.ctrl.resolve_trash_flush(op2, true, &mut s.writes, &mut s.toasts, s.now_ms));
        let _ = s.ctrl.resolve_trash_reply(
            op2,
            TrashAppPageReply::Ok {
                trashed: "src/routes/about.tsx".to_owned(),
                route: "/about".to_owned(),
                removed: vec!["app-2".to_owned()],
                revision: 10,
            },
            &s.doc,
            s.doc_token,
            &mut s.writes,
            &mut s.toasts,
            s.now_ms,
        );
        s.show(canvas(9, vec![about]));
    });
    assert!(h.by_label("Moved src/routes/pricing.tsx to the Trash.").is_some());
    h.update(|s, _| s.show(canvas(10, Vec::new())));
    assert!(h.by_label("Moved src/routes/about.tsx to the Trash.").is_some());
}

/// ts: 5c round 2 (mi2): from the click, a Trash's and a copy's saves of their app are their own until a save window after main's reply; one that sent nothing forgets it
#[test]
fn trash_and_copy_quiet_save_windows_until_save_window_after_reply() {
    let web = app_frame("app-2", "Pricing", "/pricing", "web");
    let mut h = mount(canvas(8, vec![pricing_app(), web]));
    h.update(|s, _| {
        assert!(!s.writes.page_action_wrote("ws-1", ".", s.now_ms));
        let (trash_op, _) = s.ctrl.start_trash_app_page("app-1", &s.doc, &mut s.writes, s.now_ms).expect("trash");
        assert!(s.writes.page_action_wrote("ws-1", ".", s.now_ms));
        assert!(!s.writes.page_action_wrote("ws-1", "web", s.now_ms));
        assert!(s.ctrl.resolve_trash_flush(trash_op, true, &mut s.writes, &mut s.toasts, s.now_ms));
        let _ = s.ctrl.resolve_trash_reply(
            trash_op,
            pricing_trash_reply(9),
            &s.doc,
            s.doc_token,
            &mut s.writes,
            &mut s.toasts,
            s.now_ms,
        );
        assert!(s.writes.page_action_wrote("ws-1", ".", s.now_ms));
        assert!(!s.writes.page_action_wrote("ws-1", ".", s.now_ms + 60_000.0));

        // Duplicate: a refusal may follow a write (empty file), so reply keeps the window too.
        s.writes.reset();
        let copy_op = s.ctrl.start_duplicate_app_page("app-2", &s.doc, &mut s.writes, s.now_ms).expect("copy");
        assert!(s.writes.page_action_wrote("ws-1", "web", s.now_ms));
        assert!(s.ctrl.resolve_duplicate_flush(copy_op, true, &mut s.writes, &mut s.toasts, s.now_ms));
        s.ctrl.resolve_duplicate_reply(
            copy_op,
            DuplicateAppPageReply::Error {
                error: PageActionError::Io,
                kept: None,
                empty: Some("web/src/routes/pricing-v2.tsx".to_owned()),
            },
            &mut s.writes,
            &mut s.toasts,
            s.now_ms,
        );
        assert!(s.writes.page_action_wrote("ws-1", "web", s.now_ms));
        assert!(!s.writes.page_action_wrote("ws-1", "web", s.now_ms + 60_000.0));

        // Unsent save forgets the write window at once.
        s.writes.reset();
        let (op3, _) = s.ctrl.start_trash_app_page("app-1", &s.doc, &mut s.writes, s.now_ms).expect("op3");
        assert!(!s.ctrl.resolve_trash_flush(op3, false, &mut s.writes, &mut s.toasts, s.now_ms));
        assert!(!s.writes.page_action_wrote("ws-1", ".", s.now_ms));
    });
}

/// ts: Ask Aiden's copy note names the page's first variant
#[test]
fn ask_aidens_copy_note_names_the_pages_first_variant() {
    assert_eq!(first_variant_path("/pricing?plan=pro"), "/pricing-v2");
    assert_eq!(first_variant_path("/pricing-v3/"), "/pricing-v2");
    assert_eq!(first_variant_path("/"), "/index-v2");
    assert_eq!(first_variant_path("/blog/hello#top"), "/blog/hello-v2");
}

/// ts: a copy the canvas couldn't save says the copy wasn't added and where its file still is, with no Ask Aiden
#[test]
fn copy_the_canvas_could_not_save_says_where_file_still_is_without_ask_aiden() {
    let mut h = mount(canvas(1, vec![pricing_app()]));
    h.update(|s, _| {
        let op = s.ctrl.start_duplicate_app_page("app-1", &s.doc, &mut s.writes, s.now_ms).expect("copy");
        assert!(s.ctrl.resolve_duplicate_flush(op, true, &mut s.writes, &mut s.toasts, s.now_ms));
        s.ctrl.resolve_duplicate_reply(
            op,
            DuplicateAppPageReply::Error {
                error: PageActionError::Io,
                kept: Some("src/routes/pricing-v2/route.tsx".to_owned()),
                empty: None,
            },
            &mut s.writes,
            &mut s.toasts,
            s.now_ms,
        );
    });
    assert!(
        h.by_label(
            "The canvas couldn't be saved, so the copy wasn't added. It's still at src/routes/pricing-v2/route.tsx."
        )
        .is_some()
    );
    assert!(h.by_role("button", "Ask Aiden").is_none());
}

/// ts: a copy refused after Aiden created its file names the empty file it left
#[test]
fn copy_refused_after_creating_file_names_empty_file_left() {
    let mut h = mount(canvas(1, vec![pricing_app()]));
    h.update(|s, _| {
        let op = s.ctrl.start_duplicate_app_page("app-1", &s.doc, &mut s.writes, s.now_ms).expect("copy");
        assert!(s.ctrl.resolve_duplicate_flush(op, true, &mut s.writes, &mut s.toasts, s.now_ms));
        s.ctrl.resolve_duplicate_reply(
            op,
            DuplicateAppPageReply::Error {
                error: PageActionError::Io,
                kept: None,
                empty: Some("src/routes/pricing-v2/route.tsx".to_owned()),
            },
            &mut s.writes,
            &mut s.toasts,
            s.now_ms,
        );
    });
    assert!(
        h.by_label("The page's file couldn't be copied. An empty file was left at src/routes/pricing-v2/route.tsx.")
            .is_some()
    );
}

/// ts: 5c: adopt-undo and adopt-redo outcomes toast in their own chat only, with left files named
#[test]
fn adopt_undo_and_adopt_redo_outcomes_toast_in_own_chat_only_with_left_files_named() {
    let mut h = mount(canvas(1, vec![pricing_app()]));
    let deliver = |h: &mut Harness<PageActionsState>, outcome: PageFileOutcome| {
        h.update(|s, _| {
            s.ctrl.on_page_file_outcome(&outcome, &mut s.toasts, s.now_ms);
        });
    };

    deliver(
        &mut h,
        PageFileOutcome::Done {
            chat_id: "chat-2".to_owned(),
            file: "src/routes/other.tsx".to_owned(),
            n: Some(3),
            done: PageFileAction::AdoptUndo,
        },
    );
    deliver(
        &mut h,
        PageFileOutcome::Done {
            chat_id: "chat-1".to_owned(),
            file: "src/routes/pricing.tsx".to_owned(),
            n: Some(2),
            done: PageFileAction::AdoptUndo,
        },
    );
    assert!(h.by_label("Put back v2's page and src/routes/pricing.tsx.").is_some());
    assert!(!h.state().toasts.live_toasts().iter().any(|(_, spec)| spec.title.contains("src/routes/other.tsx")));

    deliver(
        &mut h,
        PageFileOutcome::Done {
            chat_id: "chat-1".to_owned(),
            file: "src/routes/pricing.tsx".to_owned(),
            n: Some(2),
            done: PageFileAction::AdoptRedo,
        },
    );
    assert!(h.by_label("Adopted v2 again into src/routes/pricing.tsx.").is_some());

    deliver(
        &mut h,
        PageFileOutcome::Failed {
            chat_id: "chat-1".to_owned(),
            file: "src/routes/pricing.tsx".to_owned(),
            n: Some(2),
            failed: PageFileAction::AdoptUndo,
            reason: PageFileFailureReason::Io,
            left: Some(vec!["src/routes/pricing-v2.tsx".to_owned(), "src/routes/pricing-v3.tsx".to_owned()]),
            in_trash: None,
            unrestored: None,
        },
    );
    assert!(
        h.by_label("src/routes/pricing.tsx couldn't be put back. src/routes/pricing-v2.tsx and src/routes/pricing-v3.tsx were put back.")
            .is_some()
    );

    deliver(
        &mut h,
        PageFileOutcome::Failed {
            chat_id: "chat-1".to_owned(),
            file: "src/routes/pricing.tsx".to_owned(),
            n: Some(2),
            failed: PageFileAction::AdoptUndo,
            reason: PageFileFailureReason::Changed,
            left: None,
            in_trash: None,
            unrestored: None,
        },
    );
    assert!(
        h.by_label("src/routes/pricing.tsx changed since, so it was left as it is. v2's file and any other direction files are still in the Trash.")
            .is_some()
    );

    deliver(
        &mut h,
        PageFileOutcome::Failed {
            chat_id: "chat-1".to_owned(),
            file: "src/routes/pricing-v3.tsx".to_owned(),
            n: Some(2),
            failed: PageFileAction::AdoptUndo,
            reason: PageFileFailureReason::Exists,
            left: Some(vec!["src/routes/pricing-v2.tsx".to_owned()]),
            in_trash: None,
            unrestored: None,
        },
    );
    assert!(
        h.by_label("Something is already at src/routes/pricing-v3.tsx, so it wasn't put back. src/routes/pricing-v2.tsx was put back.")
            .is_some()
    );

    deliver(
        &mut h,
        PageFileOutcome::Failed {
            chat_id: "chat-1".to_owned(),
            file: "src/routes/pricing-v3.tsx".to_owned(),
            n: Some(3),
            failed: PageFileAction::AdoptUndo,
            reason: PageFileFailureReason::Io,
            left: Some(vec!["src/routes/pricing-v2.tsx".to_owned()]),
            in_trash: Some(vec!["src/routes/pricing-v3.tsx".to_owned(), "src/routes/pricing-v4.tsx".to_owned()]),
            unrestored: None,
        },
    );
    assert!(
        h.by_label("src/routes/pricing-v3.tsx couldn't be put back. src/routes/pricing-v2.tsx was put back. It and src/routes/pricing-v4.tsx are still in the Trash.")
            .is_some()
    );

    deliver(
        &mut h,
        PageFileOutcome::Failed {
            chat_id: "chat-1".to_owned(),
            file: "src/routes/pricing-v2.tsx".to_owned(),
            n: Some(2),
            failed: PageFileAction::AdoptRedo,
            reason: PageFileFailureReason::Changed,
            left: None,
            in_trash: None,
            unrestored: None,
        },
    );
    assert!(h.by_label("src/routes/pricing-v2.tsx changed since, so it was left as it is.").is_some());

    deliver(
        &mut h,
        PageFileOutcome::Failed {
            chat_id: "chat-1".to_owned(),
            file: "src/routes/pricing-v2.tsx".to_owned(),
            n: Some(2),
            failed: PageFileAction::AdoptRedo,
            reason: PageFileFailureReason::Io,
            left: None,
            in_trash: None,
            unrestored: Some(vec!["src/routes/pricing.tsx".to_owned()]),
        },
    );
    assert!(
        h.by_label("src/routes/pricing-v2.tsx couldn't be changed. Adopt couldn't finish. src/routes/pricing.tsx couldn't be put back as it was.")
            .is_some()
    );
}
