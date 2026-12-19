//! port-of: renderer/design/use-app-save-feedback.test.tsx

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use aiden_design_core::app_bridge_messages::{AppBridgeCommand, AppBridgeMessage};
use aiden_design_core::app_frame::AppViewport;
use aiden_design_core::app_frame_errors::{DesignAppFrameError, PageErrorKind};
use aiden_design_core::app_saved::{DesignAppSaveWatchOff, DesignAppSaved, DesignAppSavedOwn};
use aiden_design_core::design_app::{
    DesignAppPhase, DesignAppSource, DesignAppStatus, DesignAppsSnapshot, DesignAppsTarget,
};
use aiden_design_core::schema::{DesignAuthor, DesignFrame, DesignFrameKind};
use aiden_feature_design_mode::frame_helpers::app_frame_feedback::{FrameFeedbackStore, FrameSignalKind};
use aiden_feature_design_mode::frame_helpers::frame_probe::{
    FrameCommand, FrameProbe, FrameProbeKind, FrameProbeRegistry, FrameReply,
};
use aiden_feature_design_mode::frame_helpers::use_app_save_feedback::{
    APP_SAVE_TOAST_DELAY_MS, AppSaveFeedbackConfig, AppSaveFeedbackController, ForgetRemovedFramesTracker,
    NamedToastStack, SaveFeedbackToastHost, SaveFeedbackToaster, SaveWatchNoticeRegistry, app_save_feedback_toaster,
};
use aiden_rune_test::Harness;
use aiden_theme::Scheme;
use aiden_theme::generated::SONNER;
use aiden_ui::motion::Motion;
use aiden_ui::toast::ToastKind;
use aiden_ui::{Pal, Type};
use rune::{Cx, El};

use crate::all_texts;

fn app_frame(id: &str) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::App, id, "page-1");
    f.w = 640.0;
    f.h = 436.0;
    f.app_root = Some(".".to_owned());
    f.route = Some("/".to_owned());
    f.viewport = Some(AppViewport { width: 1280, height: 800 });
    f.scale = Some(0.5);
    f.created_by = DesignAuthor::Aiden;
    f
}

struct StandPage {
    posted: Rc<RefCell<Vec<AppBridgeCommand>>>,
    pending_replies: Rc<RefCell<Vec<(String, bool)>>>,
}

impl StandPage {
    fn register(probes: &mut FrameProbeRegistry, frame_id: &str, changed: Option<bool>) -> Self {
        let posted = Rc::new(RefCell::new(Vec::new()));
        let pending_replies = Rc::new(RefCell::new(Vec::new()));
        let posted_cb = Rc::clone(&posted);
        let pending_cb = Rc::clone(&pending_replies);
        let probe = FrameProbe::new(frame_id, FrameProbeKind::App, format!("{frame_id}#1"), move |cmd| {
            if let FrameCommand::App(app_cmd) = cmd {
                if let AppBridgeCommand::ExpectUpdate { request_id, .. } = &app_cmd
                    && let Some(ch) = changed
                {
                    pending_cb.borrow_mut().push((request_id.clone(), ch));
                }
                posted_cb.borrow_mut().push(app_cmd);
            }
        });
        let _ = probes.register_frame_probe(probe);
        Self { posted, pending_replies }
    }

    fn deliver_pending(&self, probes: &mut FrameProbeRegistry, frame_id: &str) {
        let items: Vec<_> = self.pending_replies.borrow_mut().drain(..).collect();
        for (request_id, changed) in items {
            probes.deliver_frame_reply(
                frame_id,
                &format!("{frame_id}#1"),
                FrameReply::App(AppBridgeMessage::Settled { request_id, changed }),
            );
        }
    }
}

fn apps_snapshot(entries: &[(&str, DesignAppPhase, u64)]) -> DesignAppsSnapshot {
    DesignAppsSnapshot {
        workspace_id: "ws-1".to_owned(),
        target: DesignAppsTarget::Single,
        apps: entries
            .iter()
            .enumerate()
            .map(|(index, &(app_root, phase, since))| DesignAppStatus {
                workspace_id: "ws-1".to_owned(),
                app_root: app_root.to_owned(),
                source: DesignAppSource::Started,
                url: None,
                framework: None,
                framework_label: "Vite".to_owned(),
                manager: None,
                script: None,
                phase,
                since,
                origin: None,
                port: None,
                started_by: None,
                exit_code: None,
                signal: None,
                tail: None,
                problem: None,
                mock: None,
                revision: since + index as u64,
            })
            .collect(),
        candidates: Vec::new(),
        chosen: Vec::new(),
    }
}

fn make_save(workspace_id: &str, app_root: &str, elapsed_ms: i64, own: Option<DesignAppSavedOwn>) -> DesignAppSaved {
    DesignAppSaved { workspace_id: workspace_id.to_owned(), app_root: app_root.to_owned(), elapsed_ms, own }
}

fn signal(
    ctrl: &mut AppSaveFeedbackController,
    feedback: &mut FrameFeedbackStore,
    frame_id: &str,
    kind: FrameSignalKind,
    clock: f64,
    counts: bool,
) {
    feedback.note_frame_signal(frame_id, kind, clock, counts);
    if counts {
        ctrl.on_frame_signal(frame_id, clock, 1_700_000_000_000, feedback);
    }
}

struct ToasterHost {
    toaster: SaveFeedbackToaster,
    fits: Vec<Vec<String>>,
}

impl SaveFeedbackToastHost for ToasterHost {
    fn toaster_mut(&mut self) -> &mut SaveFeedbackToaster {
        &mut self.toaster
    }

    fn fit_frames(&mut self, frame_ids: Vec<String>) {
        self.fits.push(frame_ids);
    }
}

fn render_toaster(host: &ToasterHost, _cx: &mut Cx<ToasterHost>) -> El {
    let p = Pal::fallback(Scheme::Dark);
    let t = Type::at(14.0, 12.0);
    let m = Motion::new(false);
    app_save_feedback_toaster::<ToasterHost>(&host.toaster, 500.0, &m, &p, &t)
}

fn mount_toaster(toaster: SaveFeedbackToaster) -> Harness<ToasterHost> {
    let mut h = Harness::mount(ToasterHost { toaster, fits: Vec::new() }, render_toaster, (500.0, 300.0), true);
    h.settle();
    h
}

/// ts: an appSaved with own Header.tsx and two frames that HMR shows one toast 600 ms later reading Header.tsx saved · 2 frames updated
#[test]
fn own_header_and_two_hmr_frames_show_one_toast_after_600ms() {
    let mut clock = 10_000.0;
    let mut feedback = FrameFeedbackStore::new();
    let mut probes = FrameProbeRegistry::new();
    let mut toaster = SaveFeedbackToaster::new();
    let _p1 = StandPage::register(&mut probes, "f1", Some(false));
    let _p2 = StandPage::register(&mut probes, "f2", Some(false));

    let mut ctrl = AppSaveFeedbackController::new(AppSaveFeedbackConfig {
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        page_frames: vec![app_frame("f1"), app_frame("f2")],
        live: HashSet::from(["f1".to_owned(), "f2".to_owned()]),
        design_live: true,
    });

    ctrl.on_app_saved(
        make_save("ws-1", ".", 300, Some(DesignAppSavedOwn { name: "Header.tsx".to_owned(), count: 1 })),
        clock,
        1_700_000_000_000,
        &mut feedback,
        &mut probes,
    );
    clock += 40.0;
    signal(&mut ctrl, &mut feedback, "f1", FrameSignalKind::Hmr, clock, true);
    signal(&mut ctrl, &mut feedback, "f2", FrameSignalKind::Hmr, clock, true);

    ctrl.tick(300, clock, 1_700_000_000_000, &mut feedback, &mut probes, &mut toaster);
    assert!(toaster.texts().is_empty(), "not before 600 ms");

    ctrl.tick(300, clock, 1_700_000_000_000, &mut feedback, &mut probes, &mut toaster);
    assert_eq!(toaster.texts(), vec!["Header.tsx saved · 2 frames updated"]);
    assert_eq!(toaster.toasts()[0].body.mono_name(), Some("Header.tsx"), "the name is monospace");
    assert!(feedback.frame_feedback("f1").updated);
    assert!(feedback.frame_feedback("f2").updated);

    // Verify mounted Rune toast view renders through the shared Sonner toaster.
    let h = mount_toaster(toaster);
    assert!(all_texts(&h).iter().any(|t| t.contains("Header.tsx")));
    assert!(all_texts(&h).join("").contains("Header.tsx saved · 2 frames updated"));
}

/// ts: an hmr 250 ms before the broadcast counts when elapsedMs is 300
#[test]
fn hmr_250ms_before_broadcast_counts_when_elapsed_is_300() {
    let clock = 10_000.0;
    let mut feedback = FrameFeedbackStore::new();
    let mut probes = FrameProbeRegistry::new();
    let mut toaster = SaveFeedbackToaster::new();
    let page = StandPage::register(&mut probes, "f1", Some(false));

    let mut ctrl = AppSaveFeedbackController::new(AppSaveFeedbackConfig {
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        page_frames: vec![app_frame("f1")],
        live: HashSet::from(["f1".to_owned()]),
        design_live: true,
    });
    feedback.note_frame_signal("f1", FrameSignalKind::Hmr, clock - 250.0, true);
    ctrl.on_app_saved(make_save("ws-1", ".", 300, None), clock, 1_700_000_000_000, &mut feedback, &mut probes);
    ctrl.tick(APP_SAVE_TOAST_DELAY_MS, clock, 1_700_000_000_000, &mut feedback, &mut probes, &mut toaster);

    assert_eq!(toaster.texts(), vec!["Updated 1 frame"]);
    assert!(page.posted.borrow().is_empty(), "a counted frame isn't asked");
}

/// ts: an hmr 3 s before the broadcast doesn't count
#[test]
fn hmr_3s_before_broadcast_does_not_count() {
    let clock = 10_000.0;
    let mut feedback = FrameFeedbackStore::new();
    let mut probes = FrameProbeRegistry::new();
    let mut toaster = SaveFeedbackToaster::new();
    let page = StandPage::register(&mut probes, "f1", Some(false));

    let mut ctrl = AppSaveFeedbackController::new(AppSaveFeedbackConfig {
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        page_frames: vec![app_frame("f1")],
        live: HashSet::from(["f1".to_owned()]),
        design_live: true,
    });
    feedback.note_frame_signal("f1", FrameSignalKind::Hmr, clock - 3000.0, true);
    ctrl.on_app_saved(make_save("ws-1", ".", 2300, None), clock, 1_700_000_000_000, &mut feedback, &mut probes);

    let since_values: Vec<i64> = page
        .posted
        .borrow()
        .iter()
        .filter_map(|cmd| match cmd {
            AppBridgeCommand::ExpectUpdate { since_ms, .. } => Some(*since_ms),
            _ => None,
        })
        .collect();
    assert_eq!(since_values, vec![2500], "asked, with the look-back capped at 2 500 ms");

    page.deliver_pending(&mut probes, "f1");
    ctrl.tick(900, clock, 1_700_000_000_000, &mut feedback, &mut probes, &mut toaster);
    assert!(toaster.texts().is_empty());
    assert!(!feedback.frame_feedback("f1").updated);
}

/// ts: a frame's first ready 1 s before a save doesn't count; a reload does
#[test]
fn first_ready_does_not_count_but_reload_does() {
    let mut clock = 10_000.0;
    let mut feedback = FrameFeedbackStore::new();
    let mut probes = FrameProbeRegistry::new();
    let mut toaster = SaveFeedbackToaster::new();
    let page = StandPage::register(&mut probes, "f1", Some(false));

    let mut ctrl = AppSaveFeedbackController::new(AppSaveFeedbackConfig {
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        page_frames: vec![app_frame("f1")],
        live: HashSet::from(["f1".to_owned()]),
        design_live: true,
    });
    signal(&mut ctrl, &mut feedback, "f1", FrameSignalKind::Ready, clock - 100.0, false);
    ctrl.on_app_saved(make_save("ws-1", ".", 300, None), clock, 1_700_000_000_000, &mut feedback, &mut probes);
    page.deliver_pending(&mut probes, "f1");
    ctrl.tick(900, clock, 1_700_000_000_000, &mut feedback, &mut probes, &mut toaster);
    assert!(toaster.texts().is_empty());

    clock += 6000.0;
    signal(&mut ctrl, &mut feedback, "f1", FrameSignalKind::Ready, clock - 100.0, true);
    ctrl.on_app_saved(make_save("ws-1", ".", 300, None), clock, 1_700_000_000_000, &mut feedback, &mut probes);
    ctrl.tick(APP_SAVE_TOAST_DELAY_MS, clock, 1_700_000_000_000, &mut feedback, &mut probes, &mut toaster);
    assert_eq!(toaster.texts(), vec!["Updated 1 frame"]);
}

/// ts: two saves 1 s apart with one hmr after the first count that frame once
#[test]
fn two_saves_with_one_hmr_count_frame_once() {
    let mut clock = 10_000.0;
    let mut feedback = FrameFeedbackStore::new();
    let mut probes = FrameProbeRegistry::new();
    let mut toaster = SaveFeedbackToaster::new();
    let p1 = StandPage::register(&mut probes, "f1", Some(false));
    let p2 = StandPage::register(&mut probes, "f2", Some(false));

    let mut ctrl = AppSaveFeedbackController::new(AppSaveFeedbackConfig {
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        page_frames: vec![app_frame("f1"), app_frame("f2")],
        live: HashSet::from(["f1".to_owned(), "f2".to_owned()]),
        design_live: true,
    });
    ctrl.on_app_saved(make_save("ws-1", ".", 300, None), clock, 1_700_000_000_000, &mut feedback, &mut probes);
    clock += 50.0;
    signal(&mut ctrl, &mut feedback, "f1", FrameSignalKind::Hmr, clock, true);
    ctrl.tick(APP_SAVE_TOAST_DELAY_MS, clock, 1_700_000_000_000, &mut feedback, &mut probes, &mut toaster);
    assert_eq!(toaster.texts(), vec!["Updated 1 frame"]);

    clock += 1000.0;
    ctrl.on_app_saved(make_save("ws-1", ".", 2300, None), clock, 1_700_000_000_000, &mut feedback, &mut probes);
    p1.deliver_pending(&mut probes, "f1");
    p2.deliver_pending(&mut probes, "f2");
    ctrl.tick(900, clock, 1_700_000_000_000, &mut feedback, &mut probes, &mut toaster);
    assert_eq!(toaster.texts().len(), 1);
    assert_eq!(toaster.texts()[0], "Updated 1 frame");
}

/// ts: a save that ends in an overlay error counts no frame and shows no toast, and the error card stays
#[test]
fn save_ending_in_overlay_error_counts_no_frame_and_shows_no_toast() {
    let mut clock = 10_000.0;
    let mut feedback = FrameFeedbackStore::new();
    let mut probes = FrameProbeRegistry::new();
    let mut toaster = SaveFeedbackToaster::new();
    let _p1 = StandPage::register(&mut probes, "f1", Some(false));
    let _p2 = StandPage::register(&mut probes, "f2", Some(false));

    let mut ctrl = AppSaveFeedbackController::new(AppSaveFeedbackConfig {
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        page_frames: vec![app_frame("f1"), app_frame("f2")],
        live: HashSet::from(["f1".to_owned(), "f2".to_owned()]),
        design_live: true,
    });
    ctrl.on_app_saved(make_save("ws-1", ".", 300, None), clock, 1_700_000_000_000, &mut feedback, &mut probes);
    clock += 30.0;
    signal(&mut ctrl, &mut feedback, "f1", FrameSignalKind::Hmr, clock, true);
    feedback.note_page_error("f1", PageErrorKind::Overlay, "Unexpected token", None, clock + 10.0);
    feedback.note_page_error("f2", PageErrorKind::Overlay, "Unexpected token", None, clock + 20.0);

    ctrl.tick(1000, clock + 20.0, 1_700_000_000_000, &mut feedback, &mut probes, &mut toaster);
    assert!(toaster.texts().is_empty());
    assert!(!feedback.frame_feedback("f1").updated);
    assert!(
        matches!(&feedback.frame_feedback("f1").error, Some(DesignAppFrameError::Page { message, .. }) if message == "Unexpected token")
    );
}

/// ts: a frame with no Vite answers settled changed and counts; one that answers changed false doesn't
#[test]
fn settled_changed_true_counts_and_changed_false_does_not() {
    let clock = 10_000.0;
    let mut feedback = FrameFeedbackStore::new();
    let mut probes = FrameProbeRegistry::new();
    let mut toaster = SaveFeedbackToaster::new();
    let p1 = StandPage::register(&mut probes, "f1", Some(true));
    let p2 = StandPage::register(&mut probes, "f2", Some(false));

    let mut ctrl = AppSaveFeedbackController::new(AppSaveFeedbackConfig {
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        page_frames: vec![app_frame("f1"), app_frame("f2")],
        live: HashSet::from(["f1".to_owned(), "f2".to_owned()]),
        design_live: true,
    });
    ctrl.on_app_saved(make_save("ws-1", ".", 300, None), clock, 1_700_000_000_000, &mut feedback, &mut probes);
    p1.deliver_pending(&mut probes, "f1");
    p2.deliver_pending(&mut probes, "f2");
    ctrl.poll_probes(clock + 20.0, 1_700_000_000_000, &mut feedback, &mut probes);
    ctrl.tick(APP_SAVE_TOAST_DELAY_MS, clock + 620.0, 1_700_000_000_000, &mut feedback, &mut probes, &mut toaster);

    assert_eq!(toaster.texts(), vec!["Updated 1 frame"]);
    assert!(feedback.frame_feedback("f1").updated);
    assert!(!feedback.frame_feedback("f2").updated);
}

/// ts: a page whose DOM never went quiet answers at the bridge's 5 s deadline, a little after the window, and still counts
#[test]
fn page_answering_at_5s_deadline_just_after_window_still_counts() {
    let mut clock = 10_000.0;
    let mut feedback = FrameFeedbackStore::new();
    let mut probes = FrameProbeRegistry::new();
    let mut toaster = SaveFeedbackToaster::new();
    let p1 = StandPage::register(&mut probes, "f1", None);

    let mut ctrl = AppSaveFeedbackController::new(AppSaveFeedbackConfig {
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        page_frames: vec![app_frame("f1")],
        live: HashSet::from(["f1".to_owned()]),
        design_live: true,
    });
    ctrl.on_app_saved(make_save("ws-1", ".", 300, None), clock, 1_700_000_000_000, &mut feedback, &mut probes);

    let req_id = p1
        .posted
        .borrow()
        .iter()
        .find_map(|cmd| match cmd {
            AppBridgeCommand::ExpectUpdate { request_id, .. } => Some(request_id.clone()),
            _ => None,
        })
        .expect("expect-update command");

    clock += 5050.0;
    probes.deliver_frame_reply(
        "f1",
        "f1#1",
        FrameReply::App(AppBridgeMessage::Settled { request_id: req_id, changed: true }),
    );
    ctrl.poll_probes(clock, 1_700_000_000_000, &mut feedback, &mut probes);
    ctrl.tick(APP_SAVE_TOAST_DELAY_MS, clock, 1_700_000_000_000, &mut feedback, &mut probes, &mut toaster);
    assert_eq!(toaster.texts(), vec!["Updated 1 frame"]);
    assert!(feedback.frame_feedback("f1").updated);
}

/// ts: a frame of another app root, a frame not in the live set, and a frame not on the page are never asked
#[test]
fn other_root_non_live_and_off_page_frames_never_asked() {
    let clock = 10_000.0;
    let mut feedback = FrameFeedbackStore::new();
    let mut probes = FrameProbeRegistry::new();
    let other = StandPage::register(&mut probes, "f-other", Some(true));
    let idle = StandPage::register(&mut probes, "f-idle", Some(true));
    let away = StandPage::register(&mut probes, "f-away", Some(true));
    let posted = StandPage::register(&mut probes, "f1", Some(false));

    let mut f_other = app_frame("f-other");
    f_other.app_root = Some("web".to_owned());
    let mut ctrl = AppSaveFeedbackController::new(AppSaveFeedbackConfig {
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        page_frames: vec![app_frame("f1"), f_other, app_frame("f-idle")],
        live: HashSet::from(["f1".to_owned(), "f-other".to_owned()]),
        design_live: true,
    });
    ctrl.on_app_saved(make_save("ws-1", ".", 300, None), clock, 1_700_000_000_000, &mut feedback, &mut probes);

    assert_eq!(posted.posted.borrow().len(), 1);
    assert_eq!((other.posted.borrow().len(), idle.posted.borrow().len(), away.posted.borrow().len()), (0, 0, 0));
    assert!(!feedback.frame_feedback("f-other").updated);
}

/// ts: a frame counted after the toast showed gets a dot but the toast keeps its text
#[test]
fn frame_counted_after_toast_gets_dot_while_toast_keeps_text() {
    let mut clock = 10_000.0;
    let mut feedback = FrameFeedbackStore::new();
    let mut probes = FrameProbeRegistry::new();
    let mut toaster = SaveFeedbackToaster::new();
    let _p1 = StandPage::register(&mut probes, "f1", Some(false));
    let _p2 = StandPage::register(&mut probes, "f2", None);

    let mut ctrl = AppSaveFeedbackController::new(AppSaveFeedbackConfig {
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        page_frames: vec![app_frame("f1"), app_frame("f2")],
        live: HashSet::from(["f1".to_owned(), "f2".to_owned()]),
        design_live: true,
    });
    ctrl.on_app_saved(make_save("ws-1", ".", 300, None), clock, 1_700_000_000_000, &mut feedback, &mut probes);
    clock += 10.0;
    signal(&mut ctrl, &mut feedback, "f1", FrameSignalKind::Hmr, clock, true);
    ctrl.tick(APP_SAVE_TOAST_DELAY_MS, clock, 1_700_000_000_000, &mut feedback, &mut probes, &mut toaster);
    assert_eq!(toaster.texts(), vec!["Updated 1 frame"]);

    clock += 1500.0;
    signal(&mut ctrl, &mut feedback, "f2", FrameSignalKind::Hmr, clock, true);
    assert!(feedback.frame_feedback("f2").updated);
    ctrl.tick(700, clock, 1_700_000_000_000, &mut feedback, &mut probes, &mut toaster);
    assert_eq!(toaster.texts(), vec!["Updated 1 frame"]);
}

/// ts: a second save replaces the toast by id
#[test]
fn second_save_replaces_toast_by_id() {
    let mut clock = 10_000.0;
    let mut feedback = FrameFeedbackStore::new();
    let mut probes = FrameProbeRegistry::new();
    let mut toaster = SaveFeedbackToaster::new();
    let _p1 = StandPage::register(&mut probes, "f1", None);

    let mut ctrl = AppSaveFeedbackController::new(AppSaveFeedbackConfig {
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        page_frames: vec![app_frame("f1")],
        live: HashSet::from(["f1".to_owned()]),
        design_live: true,
    });
    ctrl.on_app_saved(make_save("ws-1", ".", 300, None), clock, 1_700_000_000_000, &mut feedback, &mut probes);
    clock += 10.0;
    signal(&mut ctrl, &mut feedback, "f1", FrameSignalKind::Hmr, clock, true);
    ctrl.tick(APP_SAVE_TOAST_DELAY_MS, clock, 1_700_000_000_000, &mut feedback, &mut probes, &mut toaster);
    assert_eq!(toaster.texts(), vec!["Updated 1 frame"]);

    clock += 6000.0;
    ctrl.on_app_saved(
        make_save("ws-1", ".", 300, Some(DesignAppSavedOwn { name: "App.tsx".to_owned(), count: 1 })),
        clock,
        1_700_000_000_000,
        &mut feedback,
        &mut probes,
    );
    clock += 10.0;
    signal(&mut ctrl, &mut feedback, "f1", FrameSignalKind::Hmr, clock, true);
    ctrl.tick(APP_SAVE_TOAST_DELAY_MS, clock, 1_700_000_000_000, &mut feedback, &mut probes, &mut toaster);
    assert_eq!(toaster.texts(), vec!["App.tsx saved · 1 frame updated"]);
}

/// ts: 5c round 1 (M1): a save inside a page action's write window marks its frame but shows no toast; a save after the window toasts
#[test]
fn save_inside_page_action_write_window_suppresses_toast_only() {
    let mut clock = 10_000.0;
    let mut feedback = FrameFeedbackStore::new();
    let mut probes = FrameProbeRegistry::new();
    let mut toaster = SaveFeedbackToaster::new();
    let _p1 = StandPage::register(&mut probes, "f1", None);
    let _p2 = StandPage::register(&mut probes, "f2", None);

    let mut ctrl1 = AppSaveFeedbackController::new(AppSaveFeedbackConfig {
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        page_frames: vec![app_frame("f1")],
        live: HashSet::from(["f1".to_owned()]),
        design_live: true,
    });
    let mut ctrl2 = AppSaveFeedbackController::new(AppSaveFeedbackConfig {
        chat_id: "chat-2".to_owned(),
        workspace_id: "ws-2".to_owned(),
        page_frames: vec![app_frame("f2")],
        live: HashSet::from(["f2".to_owned()]),
        design_live: true,
    });

    let _window = feedback.note_page_action_write("ws-1", ".", clock - 100.0, clock + 1000.0);
    ctrl1.on_app_saved(
        make_save("ws-1", ".", 300, Some(DesignAppSavedOwn { name: "pricing.tsx".to_owned(), count: 1 })),
        clock,
        1_700_000_000_000,
        &mut feedback,
        &mut probes,
    );
    clock += 10.0;
    signal(&mut ctrl1, &mut feedback, "f1", FrameSignalKind::Hmr, clock, true);

    ctrl2.on_app_saved(make_save("ws-2", ".", 300, None), clock, 1_700_000_000_000, &mut feedback, &mut probes);
    clock += 10.0;
    signal(&mut ctrl2, &mut feedback, "f2", FrameSignalKind::Hmr, clock, true);

    ctrl1.tick(APP_SAVE_TOAST_DELAY_MS, clock, 1_700_000_000_000, &mut feedback, &mut probes, &mut toaster);
    ctrl2.tick(APP_SAVE_TOAST_DELAY_MS, clock, 1_700_000_000_000, &mut feedback, &mut probes, &mut toaster);
    assert_eq!(toaster.texts(), vec!["Updated 1 frame"], "only the other workspace's save toasts");
    assert!(feedback.frame_feedback("f1").updated, "the page action's frame still gets its dot");

    clock += 6000.0;
    ctrl1.on_app_saved(
        make_save("ws-1", ".", 300, Some(DesignAppSavedOwn { name: "App.tsx".to_owned(), count: 1 })),
        clock,
        1_700_000_000_000,
        &mut feedback,
        &mut probes,
    );
    clock += 10.0;
    signal(&mut ctrl1, &mut feedback, "f1", FrameSignalKind::Hmr, clock, true);
    ctrl1.tick(APP_SAVE_TOAST_DELAY_MS, clock, 1_700_000_000_000, &mut feedback, &mut probes, &mut toaster);
    assert!(toaster.texts().iter().any(|t| t == "App.tsx saved · 1 frame updated"));
}

/// ts: an earlier save window that picks up a page action's HMR marks the frame but stays quiet instead of stacking over Adopt's toast
#[test]
fn earlier_save_window_picking_up_page_action_hmr_stays_quiet() {
    let mut clock = 10_000.0;
    let mut feedback = FrameFeedbackStore::new();
    let mut probes = FrameProbeRegistry::new();
    let mut toaster = SaveFeedbackToaster::new();
    let _p1 = StandPage::register(&mut probes, "f1", None);
    let _p2 = StandPage::register(&mut probes, "f2", None);

    let mut ctrl1 = AppSaveFeedbackController::new(AppSaveFeedbackConfig {
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        page_frames: vec![app_frame("f1")],
        live: HashSet::from(["f1".to_owned()]),
        design_live: true,
    });
    let mut ctrl2 = AppSaveFeedbackController::new(AppSaveFeedbackConfig {
        chat_id: "chat-2".to_owned(),
        workspace_id: "ws-2".to_owned(),
        page_frames: vec![app_frame("f2")],
        live: HashSet::from(["f2".to_owned()]),
        design_live: true,
    });

    ctrl1.on_app_saved(
        make_save("ws-1", ".", 300, Some(DesignAppSavedOwn { name: "pricing-v2.tsx".to_owned(), count: 2 })),
        clock,
        1_700_000_000_000,
        &mut feedback,
        &mut probes,
    );
    clock += 1000.0;
    let _window = feedback.note_page_action_write("ws-1", ".", clock, clock + 5000.0);
    clock += 50.0;
    signal(&mut ctrl1, &mut feedback, "f1", FrameSignalKind::Hmr, clock, true);

    ctrl2.on_app_saved(make_save("ws-2", ".", 300, None), clock, 1_700_000_000_000, &mut feedback, &mut probes);
    clock += 10.0;
    signal(&mut ctrl2, &mut feedback, "f2", FrameSignalKind::Hmr, clock, true);

    ctrl1.tick(APP_SAVE_TOAST_DELAY_MS, clock, 1_700_000_000_000, &mut feedback, &mut probes, &mut toaster);
    ctrl2.tick(APP_SAVE_TOAST_DELAY_MS, clock, 1_700_000_000_000, &mut feedback, &mut probes, &mut toaster);

    assert_eq!(toaster.texts(), vec!["Updated 1 frame"], "the earlier save must not toast over Adopt's toast");
    assert!(feedback.frame_feedback("f1").updated, "the frame still gets its updated dot");
}

/// ts: Show fits exactly the counted frames
#[test]
fn show_action_fits_exact_counted_frames() {
    let mut clock = 10_000.0;
    let mut feedback = FrameFeedbackStore::new();
    let mut probes = FrameProbeRegistry::new();
    let mut toaster = SaveFeedbackToaster::new();
    let _p1 = StandPage::register(&mut probes, "f1", None);
    let _p2 = StandPage::register(&mut probes, "f2", Some(false));
    let _p3 = StandPage::register(&mut probes, "f3", None);

    let mut ctrl = AppSaveFeedbackController::new(AppSaveFeedbackConfig {
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        page_frames: vec![app_frame("f1"), app_frame("f2"), app_frame("f3")],
        live: HashSet::from(["f1".to_owned(), "f2".to_owned(), "f3".to_owned()]),
        design_live: true,
    });
    ctrl.on_app_saved(make_save("ws-1", ".", 300, None), clock, 1_700_000_000_000, &mut feedback, &mut probes);
    clock += 10.0;
    signal(&mut ctrl, &mut feedback, "f1", FrameSignalKind::Hmr, clock, true);
    signal(&mut ctrl, &mut feedback, "f3", FrameSignalKind::Hmr, clock, true);
    ctrl.tick(APP_SAVE_TOAST_DELAY_MS, clock, 1_700_000_000_000, &mut feedback, &mut probes, &mut toaster);

    // Mount the real Rune toast view and click the "Show" button.
    let mut h = mount_toaster(toaster);
    let show_btn = h.by_role("button", "Show").expect("Show button");
    h.click_node(&show_btn);
    h.settle();
    assert_eq!(h.state().fits, vec![vec!["f1".to_owned(), "f3".to_owned()]]);
    assert!(h.state().toaster.texts().is_empty(), "pressing Show dismisses the toast");
}

/// ts: without an own write the toast reads Updated 2 frames; several own files read 3 files saved · 2 frames updated
#[test]
fn toast_copy_without_own_write_and_with_multiple_own_files() {
    let mut clock = 10_000.0;
    let mut feedback = FrameFeedbackStore::new();
    let mut probes = FrameProbeRegistry::new();
    let mut toaster = SaveFeedbackToaster::new();
    let _p1 = StandPage::register(&mut probes, "f1", None);
    let _p2 = StandPage::register(&mut probes, "f2", None);

    let mut ctrl = AppSaveFeedbackController::new(AppSaveFeedbackConfig {
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        page_frames: vec![app_frame("f1"), app_frame("f2")],
        live: HashSet::from(["f1".to_owned(), "f2".to_owned()]),
        design_live: true,
    });
    ctrl.on_app_saved(make_save("ws-1", ".", 300, None), clock, 1_700_000_000_000, &mut feedback, &mut probes);
    clock += 10.0;
    signal(&mut ctrl, &mut feedback, "f1", FrameSignalKind::Hmr, clock, true);
    signal(&mut ctrl, &mut feedback, "f2", FrameSignalKind::Hmr, clock, true);
    ctrl.tick(APP_SAVE_TOAST_DELAY_MS, clock, 1_700_000_000_000, &mut feedback, &mut probes, &mut toaster);
    assert_eq!(toaster.texts(), vec!["Updated 2 frames"]);

    clock += 6000.0;
    ctrl.on_app_saved(
        make_save("ws-1", ".", 300, Some(DesignAppSavedOwn { name: "Header.tsx".to_owned(), count: 3 })),
        clock,
        1_700_000_000_000,
        &mut feedback,
        &mut probes,
    );
    clock += 10.0;
    signal(&mut ctrl, &mut feedback, "f1", FrameSignalKind::Hmr, clock, true);
    signal(&mut ctrl, &mut feedback, "f2", FrameSignalKind::Hmr, clock, true);
    ctrl.tick(APP_SAVE_TOAST_DELAY_MS, clock, 1_700_000_000_000, &mut feedback, &mut probes, &mut toaster);
    assert_eq!(toaster.texts(), vec!["3 files saved · 2 frames updated"]);
}

/// ts: an app whose save watch stopped says once that save updates are off, naming the app in a monorepo; another workspace's says nothing (S312)
#[test]
fn save_watch_stopped_toasts_once_and_names_monorepo_app() {
    let mut notices = SaveWatchNoticeRegistry::new();
    let mut toaster = SaveFeedbackToaster::new();
    let mut ctrl = AppSaveFeedbackController::new(AppSaveFeedbackConfig {
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        page_frames: vec![app_frame("f1")],
        live: HashSet::from(["f1".to_owned()]),
        design_live: true,
    });
    ctrl.set_apps_snapshot(
        Some(apps_snapshot(&[(".", DesignAppPhase::Running, 1), ("apps/web", DesignAppPhase::Running, 1)])),
        &mut notices,
        &mut toaster,
    );

    ctrl.on_save_watch_off(
        DesignAppSaveWatchOff { workspace_id: "ws-2".to_owned(), app_root: ".".to_owned(), since: 1 },
        &mut notices,
        &mut toaster,
    );
    assert!(toaster.texts().is_empty());

    ctrl.on_save_watch_off(
        DesignAppSaveWatchOff { workspace_id: "ws-1".to_owned(), app_root: ".".to_owned(), since: 1 },
        &mut notices,
        &mut toaster,
    );
    assert_eq!(toaster.texts().len(), 1);
    assert!(toaster.texts()[0].contains("Save updates are off for this app"));
    assert!(toaster.texts()[0].contains("Restart the app"));

    ctrl.on_save_watch_off(
        DesignAppSaveWatchOff { workspace_id: "ws-1".to_owned(), app_root: "apps/web".to_owned(), since: 1 },
        &mut notices,
        &mut toaster,
    );
    assert!(toaster.texts().iter().any(|t| t.contains("Save updates are off for apps/web")));
}

/// ts: a canvas that opens after the watch stopped asks main and says it once; a remount or the same run's broadcast says nothing more, a new run does (S314)
#[test]
fn canvas_opening_after_watch_stopped_toasts_once_per_run_across_remounts() {
    let mut notices = SaveWatchNoticeRegistry::new();
    let mut toaster = SaveFeedbackToaster::new();

    let mut ctrl1 = AppSaveFeedbackController::new(AppSaveFeedbackConfig {
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        page_frames: vec![app_frame("f1")],
        live: HashSet::from(["f1".to_owned()]),
        design_live: true,
    });
    ctrl1.set_apps_snapshot(Some(apps_snapshot(&[(".", DesignAppPhase::Running, 7)])), &mut notices, &mut toaster);
    ctrl1.on_save_watch_off(
        DesignAppSaveWatchOff { workspace_id: "ws-1".to_owned(), app_root: ".".to_owned(), since: 7 },
        &mut notices,
        &mut toaster,
    );
    assert_eq!(toaster.texts().len(), 1);
    ctrl1.unmount();

    // Remount with fresh toaster: same run 7 says nothing more.
    toaster.clear();
    let mut ctrl2 = AppSaveFeedbackController::new(AppSaveFeedbackConfig {
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        page_frames: vec![app_frame("f1")],
        live: HashSet::from(["f1".to_owned()]),
        design_live: true,
    });
    ctrl2.set_apps_snapshot(Some(apps_snapshot(&[(".", DesignAppPhase::Running, 7)])), &mut notices, &mut toaster);
    ctrl2.on_save_watch_off(
        DesignAppSaveWatchOff { workspace_id: "ws-1".to_owned(), app_root: ".".to_owned(), since: 7 },
        &mut notices,
        &mut toaster,
    );
    assert!(toaster.texts().is_empty(), "already said for this run");

    // New run 8 DOES toast.
    ctrl2.set_apps_snapshot(Some(apps_snapshot(&[(".", DesignAppPhase::Running, 8)])), &mut notices, &mut toaster);
    ctrl2.on_save_watch_off(
        DesignAppSaveWatchOff { workspace_id: "ws-1".to_owned(), app_root: ".".to_owned(), since: 8 },
        &mut notices,
        &mut toaster,
    );
    assert_eq!(toaster.texts().len(), 1);
}

/// ts: a read that snapshots run 100's notice but answers after the app restarted into run 200 says nothing; run 200's own notice still shows (S325)
#[test]
fn stale_watch_off_read_from_run_100_dropped_after_restart_into_run_200() {
    let mut notices = SaveWatchNoticeRegistry::new();
    let mut toaster = SaveFeedbackToaster::new();
    let mut ctrl = AppSaveFeedbackController::new(AppSaveFeedbackConfig {
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        page_frames: vec![app_frame("f1")],
        live: HashSet::from(["f1".to_owned()]),
        design_live: true,
    });
    ctrl.set_apps_snapshot(Some(apps_snapshot(&[(".", DesignAppPhase::Running, 100)])), &mut notices, &mut toaster);
    ctrl.set_apps_snapshot(Some(apps_snapshot(&[(".", DesignAppPhase::Stopped, 150)])), &mut notices, &mut toaster);
    ctrl.set_apps_snapshot(Some(apps_snapshot(&[(".", DesignAppPhase::Running, 200)])), &mut notices, &mut toaster);

    // Late answer for run 100 is dropped.
    ctrl.on_save_watch_off(
        DesignAppSaveWatchOff { workspace_id: "ws-1".to_owned(), app_root: ".".to_owned(), since: 100 },
        &mut notices,
        &mut toaster,
    );
    assert!(toaster.texts().is_empty(), "save updates are back on in run 200");

    // Run 200's own notice shows.
    ctrl.on_save_watch_off(
        DesignAppSaveWatchOff { workspace_id: "ws-1".to_owned(), app_root: ".".to_owned(), since: 200 },
        &mut notices,
        &mut toaster,
    );
    assert_eq!(toaster.texts().len(), 1);
}

/// ts: a read that answers before the canvas has the app's status waits for it, and one that answers after the canvas closed says nothing (S325)
#[test]
fn watch_off_waits_for_app_status_and_ignores_after_unmount() {
    let mut notices = SaveWatchNoticeRegistry::new();
    let mut toaster = SaveFeedbackToaster::new();
    let mut ctrl = AppSaveFeedbackController::new(AppSaveFeedbackConfig {
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        page_frames: vec![app_frame("f1")],
        live: HashSet::from(["f1".to_owned()]),
        design_live: true,
    });

    ctrl.on_save_watch_off(
        DesignAppSaveWatchOff { workspace_id: "ws-1".to_owned(), app_root: ".".to_owned(), since: 300 },
        &mut notices,
        &mut toaster,
    );
    assert!(toaster.texts().is_empty(), "not before the canvas knows run 300 is the one running");

    ctrl.set_apps_snapshot(Some(apps_snapshot(&[(".", DesignAppPhase::Running, 300)])), &mut notices, &mut toaster);
    assert_eq!(toaster.texts().len(), 1);

    // After canvas closes (unmounts), a late answer says nothing.
    notices.reset();
    toaster.clear();
    let mut ctrl2 = AppSaveFeedbackController::new(AppSaveFeedbackConfig {
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        page_frames: vec![app_frame("f1")],
        live: HashSet::from(["f1".to_owned()]),
        design_live: true,
    });
    ctrl2.set_apps_snapshot(Some(apps_snapshot(&[(".", DesignAppPhase::Running, 300)])), &mut notices, &mut toaster);
    ctrl2.unmount();
    ctrl2.on_save_watch_off(
        DesignAppSaveWatchOff { workspace_id: "ws-1".to_owned(), app_root: ".".to_owned(), since: 300 },
        &mut notices,
        &mut toaster,
    );
    assert!(toaster.texts().is_empty());
}

/// ts: flag off: no listener, no toast, no expect-update
#[test]
fn flag_off_no_listener_no_toast_no_expect_update() {
    let clock = 10_000.0;
    let mut feedback = FrameFeedbackStore::new();
    let mut probes = FrameProbeRegistry::new();
    let mut toaster = SaveFeedbackToaster::new();
    let posted = StandPage::register(&mut probes, "f1", Some(true));

    let mut ctrl = AppSaveFeedbackController::new(AppSaveFeedbackConfig {
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        page_frames: vec![app_frame("f1")],
        live: HashSet::from(["f1".to_owned()]),
        design_live: false,
    });
    signal(&mut ctrl, &mut feedback, "f1", FrameSignalKind::Hmr, clock - 10.0, true);
    ctrl.on_app_saved(make_save("ws-1", ".", 300, None), clock, 1_700_000_000_000, &mut feedback, &mut probes);
    ctrl.tick(900, clock, 1_700_000_000_000, &mut feedback, &mut probes, &mut toaster);

    assert!(posted.posted.borrow().is_empty());
    assert!(toaster.texts().is_empty());
    assert!(!feedback.frame_feedback("f1").updated);
}

/// ts: an app frame removed from the canvas forgets its error; another chat's canvas coming in forgets nothing (S181)
#[test]
fn removed_app_frame_forgets_error_while_chat_switch_keeps_it() {
    let mut feedback = FrameFeedbackStore::new();
    feedback.note_page_error("app-a", PageErrorKind::Error, "Boom", None, 1.0);
    feedback.note_page_error("app-b", PageErrorKind::Error, "Boom", None, 1.0);

    let mut tracker = ForgetRemovedFramesTracker::new();
    tracker.sync("chat-1", &[app_frame("app-a"), app_frame("app-b")], &mut feedback);
    tracker.sync("chat-1", &[app_frame("app-b")], &mut feedback);
    assert_eq!(feedback.frame_feedback("app-a").error, None);
    assert!(
        matches!(&feedback.frame_feedback("app-b").error, Some(DesignAppFrameError::Page { message, .. }) if message == "Boom")
    );

    // Chat switch keeps app-b's error intact.
    tracker.sync("chat-2", &[], &mut feedback);
    assert!(
        matches!(&feedback.frame_feedback("app-b").error, Some(DesignAppFrameError::Page { message, .. }) if message == "Boom"),
        "a chat switch keeps it"
    );
    tracker.sync("chat-1", &[app_frame("app-b")], &mut feedback);
    assert!(
        matches!(&feedback.frame_feedback("app-b").error, Some(DesignAppFrameError::Page { message, .. }) if message == "Boom")
    );
}

/// ts: 6a: a save broadcast marks a live component card updated and removing it forgets its feedback
#[test]
fn save_broadcast_marks_live_component_card_updated_and_removal_forgets_feedback() {
    let clock = 10_000.0;
    let mut feedback = FrameFeedbackStore::new();
    let mut probes = FrameProbeRegistry::new();
    let _p = StandPage::register(&mut probes, "comp-1", Some(true));

    let mut comp = DesignFrame::new("comp-1", DesignFrameKind::Component, "Primary", "p1");
    comp.w = 260.0;
    comp.h = 140.0;
    comp.app_root = Some(".".to_owned());
    comp.component_file = Some("src/components/Button.canvas.tsx".to_owned());
    comp.export_name = Some("Primary".to_owned());
    comp.viewport = Some(AppViewport { width: 260, height: 140 });
    comp.scale = Some(1.0);
    comp.created_by = DesignAuthor::Person;

    let mut ctrl = AppSaveFeedbackController::new(AppSaveFeedbackConfig {
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        page_frames: vec![comp.clone()],
        live: HashSet::from(["comp-1".to_owned()]),
        design_live: true,
    });
    feedback.note_frame_signal("comp-1", FrameSignalKind::Hmr, clock - 10.0, true);
    ctrl.on_app_saved(make_save("ws-1", ".", 300, None), clock, 1_700_000_000_000, &mut feedback, &mut probes);
    assert!(feedback.frame_feedback("comp-1").updated);

    let mut tracker = ForgetRemovedFramesTracker::new();
    tracker.sync("chat-1", &[comp], &mut feedback);
    tracker.sync("chat-1", &[], &mut feedback);
    assert!(!feedback.frame_feedback("comp-1").updated);
}

#[test]
fn named_toast_stack_expires_after_sonner_lifetime_pauses_on_hover_and_replaces_in_place() {
    let mut stack = NamedToastStack::<String>::new();
    let other_id = stack.push_named(Some("other"), ToastKind::Info, "Other notice", None, 1000.0);
    let saved_id = stack.push_named(Some("saved"), ToastKind::Normal, "First save", None, 1000.0);
    assert_eq!(stack.live_ids().len(), 2);

    // Replacing "saved" at t=2000 must update it in place without advancing "other"'s timer.
    let replaced_id = stack.push_named(Some("saved"), ToastKind::Normal, "Second save", None, 2000.0);
    assert_eq!(replaced_id, saved_id, "ToastStack::replace keeps the same ToastId in place");
    assert_eq!(stack.live_ids().len(), 2);

    // Hover/expand pauses both timers from t=2500 to t=7500 (5000 ms).
    stack.set_expanded(true, 2500.0);
    stack.tick(7500.0);
    assert_eq!(stack.live_ids().len(), 2, "hovering pauses Sonner expiration");

    // Unpause at t=7500: "other" had 2500 ms remaining (4000 - 1500), "saved" had 3500 ms remaining (4000 - 500).
    stack.set_expanded(false, 7500.0);
    stack.tick(9999.0);
    assert_eq!(stack.live_ids().len(), 2, "neither toast expired yet");

    // At t=10000 "other" expires (4000 ms of unpaused time), while "saved" is still live.
    stack.tick(10000.0);
    assert!(!stack.live_ids().contains(&other_id));
    assert!(stack.live_ids().contains(&saved_id));

    // At t=11000 "saved" expires too; +time_before_unmount_ms unmounts it.
    stack.tick(11000.0);
    assert!(stack.live_ids().is_empty());
    stack.tick(11000.0 + f64::from(SONNER.time_before_unmount_ms));
    assert!(stack.stack().ids().is_empty());
}

#[test]
fn dropped_saves_abandon_pending_probe_requests_without_leaking_resolutions() {
    let clock = 10_000.0;
    let mut feedback = FrameFeedbackStore::new();
    let mut probes = FrameProbeRegistry::new();
    let mut toaster = SaveFeedbackToaster::new();
    let _p1 = StandPage::register(&mut probes, "f1", None);

    let mut ctrl = AppSaveFeedbackController::new(AppSaveFeedbackConfig {
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        page_frames: vec![app_frame("f1")],
        live: HashSet::from(["f1".to_owned()]),
        design_live: true,
    });
    ctrl.on_app_saved(make_save("ws-1", ".", 300, None), clock, 1_700_000_000_000, &mut feedback, &mut probes);
    // Advance past EXPECT_TIMEOUT_MS (5500) so the save expires and drops.
    ctrl.tick(6000, clock + 6000.0, 1_700_000_006_000, &mut feedback, &mut probes, &mut toaster);
    probes.tick(6000);
    assert_eq!(probes.resolution_count(), 0, "dropped saves must not leak probe resolutions");
}
