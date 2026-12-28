//! What the canvas tells about a running app's saves, and the pictures of its resting component
//! cards: `useAppSaveFeedback`, `useForgetRemovedFrames`, `useBoardSaveGenerations` and
//! `useComponentSnapshots` as `design-canvas.tsx` mounts them.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use aiden_design_canvas::components::common::DesignBoardSnapshot;
use aiden_design_core::app_saved::{DesignAppSaveWatchOff, DesignAppSaved};
use aiden_design_core::component_frame::{ComponentSnapshotError, ComponentSnapshotResult};
use aiden_design_core::design_app::DesignAppsSnapshot;
use aiden_design_core::schema::{DesignCanvas, DesignFrame, DesignFrameKind, frames_on_page};

use super::design_canvas_state::{AppToastAction, DesignCanvasShell};
use crate::frame_helpers::app_frame_feedback::{FrameFeedbackStore, SignalListenerId};
use crate::frame_helpers::component_snapshots::{
    CanvasViewSize, CanvasViewportTransform, ComponentSnapshotProps, ComponentSnapshotScheduler, SchedulerEffects,
};
use crate::frame_helpers::frame_snapshots::SnapshotScheme;
use crate::frame_helpers::use_app_save_feedback::{
    AppSaveFeedbackConfig, AppSaveFeedbackController, ForgetRemovedFramesTracker, SaveFeedbackToaster,
    SaveWatchNoticeRegistry,
};

/// Custom toast command behind a save toast's Show, before its frame ids.
const SHOW_FRAMES: &str = "show-frames:";

/// The canvas's save feedback and card picture state.
pub struct LiveFeedback {
    saves: AppSaveFeedbackController,
    toaster: SaveFeedbackToaster,
    notices: Rc<RefCell<SaveWatchNoticeRegistry>>,
    removed: ForgetRemovedFramesTracker,
    pictures: Option<ComponentSnapshotScheduler>,
    picture_props: Option<ComponentSnapshotProps>,
    signals: Rc<RefCell<Vec<(String, f64)>>>,
    listener: SignalListenerId,
    apps: Option<DesignAppsSnapshot>,
    scheme: SnapshotScheme,
}

impl LiveFeedback {
    /// The feedback of a canvas that just mounted.
    pub fn new(chat_id: &str, workspace_id: &str, design_live: bool, feedback: &mut FrameFeedbackStore) -> Self {
        let signals: Rc<RefCell<Vec<(String, f64)>>> = Rc::default();
        let heard = Rc::clone(&signals);
        let listener = feedback.on_frame_signal(move |frame_id, at| {
            heard.borrow_mut().push((frame_id.to_owned(), at));
        });
        Self {
            saves: AppSaveFeedbackController::new(AppSaveFeedbackConfig {
                chat_id: chat_id.to_owned(),
                workspace_id: workspace_id.to_owned(),
                page_frames: Vec::new(),
                live: HashSet::new(),
                design_live,
            }),
            toaster: SaveFeedbackToaster::new(),
            notices: Rc::default(),
            removed: ForgetRemovedFramesTracker::new(),
            pictures: None,
            picture_props: None,
            signals,
            listener,
            apps: None,
            scheme: SnapshotScheme::Light,
        }
    }

    /// Aiden's scheme, which a component card's page is drawn in.
    #[must_use]
    pub fn scheme(&self) -> SnapshotScheme {
        self.scheme
    }
}

fn epoch_u64(ms: i64) -> u64 {
    u64::try_from(ms).unwrap_or_default()
}

impl DesignCanvasShell {
    /// Keeps what outlives one canvas: the saves counted and the notices shown before this canvas
    /// opened (`boardSaveGenerations` and `shownWatchOff` are the window's, not a canvas's).
    pub fn keep_window_feedback(&mut self, previous: &Self) {
        self.board_saves = Rc::clone(&previous.board_saves);
        self.side_panel.board_saves = Rc::clone(&previous.board_saves);
        self.live_feedback.notices = Rc::clone(&previous.live_feedback.notices);
        self.live_feedback.scheme = previous.live_feedback.scheme;
    }

    /// [`Self::poll`], and whether the canvas has to be drawn again for it. An "Updated" dot goes a
    /// second after it was seen and an error card half a second after its page is well: by then the
    /// page may say nothing more, and nothing else would draw the canvas.
    pub fn poll_frames(&mut self, now_ms: i64, tx: &mut rune::Tx) -> bool {
        let passed = self.last_poll_ms.map_or(0, |last| epoch_u64(now_ms.saturating_sub(last)));
        let due = |left: Option<u64>| left.is_some_and(|left| left <= passed);
        let timer = self.app_nodes.values().any(|node| due(node.next_timer_delay_ms()))
            || self.component_nodes.values().any(|node| due(node.next_timer_delay_ms()))
            || self.styles_nodes.values().any(|node| due(node.next_timer_delay_ms()))
            || self.file_nodes.values().any(|node| due(node.next_timer_delay_ms()));
        let shown = self.stores.feedback.borrow().changes();
        self.poll(now_ms, tx);
        timer || self.stores.feedback.borrow().changes() != shown
    }

    /// Aiden turned dark or light (`useAppliedAppearanceScheme`).
    pub fn set_app_scheme(&mut self, scheme: SnapshotScheme) {
        if self.live_feedback.scheme != scheme {
            self.live_feedback.scheme = scheme;
            self.sync_effects();
        }
    }

    /// Files of a running app were saved (`onDesignAppSaved`).
    pub fn on_app_saved(&mut self, saved: DesignAppSaved) {
        let epoch = self.now_epoch_ms();
        self.board_saves.borrow_mut().record_save(&saved.workspace_id, &saved.app_root, epoch_u64(epoch));
        let clock = self.sync.now_ms as f64;
        self.live_feedback.saves.on_app_saved(
            saved,
            clock,
            epoch,
            &mut self.stores.feedback.borrow_mut(),
            &mut self.stores.probes.borrow_mut(),
        );
        self.sync_effects();
    }

    /// Main stopped watching a run's saves (`onDesignAppSaveWatchOff`).
    pub fn on_app_save_watch_off(&mut self, off: DesignAppSaveWatchOff) {
        let live = &mut self.live_feedback;
        live.saves.on_save_watch_off(off, &mut live.notices.borrow_mut(), &mut live.toaster);
        self.show_save_toasts();
    }

    /// Delivers an off-live card's picture (`captureComponentSnapshot`).
    pub fn deliver_component_snapshot(&mut self, ticket: u64, result: ComponentSnapshotResult) {
        let Some(pictures) = self.live_feedback.pictures.as_mut() else {
            return;
        };
        let effects = pictures.complete_capture(
            ticket,
            result,
            &self.board_saves.borrow(),
            &mut self.stores.snapshots.borrow_mut(),
            &mut || true,
        );
        self.run_picture_effects(effects);
        self.sync_effects();
    }

    /// Advances the save toasts and the card pictures by `delta_ms`.
    pub(super) fn tick_live_feedback(&mut self, delta_ms: u64) {
        let (clock, epoch) = (self.sync.now_ms as f64, self.now_epoch_ms());
        let heard = std::mem::take(&mut *self.live_feedback.signals.borrow_mut());
        {
            let mut feedback = self.stores.feedback.borrow_mut();
            for (frame_id, at) in heard {
                self.live_feedback.saves.on_frame_signal(&frame_id, at, epoch, &mut feedback);
            }
            let live = &mut self.live_feedback;
            live.saves.tick(
                delta_ms,
                clock,
                epoch,
                &mut feedback,
                &mut self.stores.probes.borrow_mut(),
                &mut live.toaster,
            );
        }
        // A settled reply is a signal of its own, already counted above.
        self.live_feedback.signals.borrow_mut().clear();
        self.show_save_toasts();
        if let Some(pictures) = self.live_feedback.pictures.as_mut() {
            pictures.catch_up(epoch_u64(epoch).saturating_sub(delta_ms));
            let effects = pictures.tick(
                delta_ms,
                &self.board_saves.borrow(),
                &mut self.stores.snapshots.borrow_mut(),
                // The capture itself waits for the save (`FlushWork::ComponentSnapshot`).
                &mut || true,
            );
            self.run_picture_effects(effects);
        }
    }

    /// When the next save or picture timer is due, in ms from now.
    #[must_use]
    pub(super) fn live_feedback_due_ms(&self) -> Option<u64> {
        let pictures = self.live_feedback.pictures.as_ref().and_then(ComponentSnapshotScheduler::next_due_ms);
        [self.live_feedback.saves.next_due_ms(), pictures].into_iter().flatten().min()
    }

    /// Hands the feedback the page, the live set, the runs and the board as they are now.
    pub(super) fn sync_live_feedback(&mut self, doc: &DesignCanvas, page_id: &str) {
        let page_frames: Vec<DesignFrame> = frames_on_page(doc, page_id).into_iter().cloned().collect();
        self.live_feedback.removed.sync(&self.chat_id, &doc.frames, &mut self.stores.feedback.borrow_mut());
        self.live_feedback.saves.update_config(AppSaveFeedbackConfig {
            chat_id: self.chat_id.clone(),
            workspace_id: self.workspace_id.clone(),
            page_frames: page_frames.clone(),
            live: self.live.clone(),
            design_live: self.design_live,
        });
        let apps = Some(self.apps_snapshot());
        if apps != self.live_feedback.apps {
            let live = &mut self.live_feedback;
            live.apps.clone_from(&apps);
            live.saves.set_apps_snapshot(apps, &mut live.notices.borrow_mut(), &mut live.toaster);
            self.show_save_toasts();
        }
        self.sync_pictures(page_frames);
    }

    fn sync_pictures(&mut self, frames: Vec<DesignFrame>) {
        let cards = frames.iter().filter(|frame| frame.kind == DesignFrameKind::Component);
        let roots: std::collections::BTreeSet<&str> =
            cards.map(|frame| frame.app_root.as_deref().unwrap_or(".")).collect();
        if roots.is_empty() && self.live_feedback.pictures.is_none() {
            return;
        }
        let boards: Vec<_> = roots
            .into_iter()
            .filter_map(|root| self.board_snapshot_for(root)?.boards.into_iter().find(|board| board.app_root == root))
            .collect();
        let props = ComponentSnapshotProps {
            chat_id: self.chat_id.clone(),
            workspace_id: self.workspace_id.clone(),
            frames,
            viewport: CanvasViewportTransform { x: self.viewport.x, y: self.viewport.y, zoom: self.viewport.zoom },
            view: CanvasViewSize { w: self.view_size.0, h: self.view_size.1 },
            live: self.live.clone(),
            board_snapshot: Some(DesignBoardSnapshot { workspace_id: self.workspace_id.clone(), boards }),
            app_scheme: self.live_feedback.scheme,
            enabled: self.design_live,
            hidden: self.hidden || !self.mounted,
        };
        let now = epoch_u64(self.now_epoch_ms());
        let effects = {
            let saves = self.board_saves.borrow();
            let cache = self.stores.snapshots.borrow();
            let live = &mut self.live_feedback;
            if let Some(pictures) = live.pictures.as_mut() {
                pictures.catch_up(now);
            }
            match live.pictures.as_mut() {
                None => {
                    live.pictures = Some(ComponentSnapshotScheduler::mount(props.clone(), now, &saves, &cache));
                    live.picture_props = Some(props);
                    SchedulerEffects::default()
                }
                // Asking again restarts the settle wait, so only a change does.
                Some(pictures) if live.picture_props.as_ref() != Some(&props) => {
                    live.picture_props = Some(props.clone());
                    pictures.update(props, &saves, &cache)
                }
                Some(pictures) => pictures.sync_saves(&saves, &cache),
            }
        };
        self.run_picture_effects(effects);
    }

    /// Gives each card its save count, Aiden's scheme and whether its picture was given up on.
    pub(super) fn sync_card_pictures(&mut self) {
        let saves = self.board_saves.borrow();
        let live = &self.live_feedback;
        for node in self.component_nodes.values_mut() {
            node.app_scheme = live.scheme;
            let saved = saves.save_gen(&self.workspace_id, node.app_root());
            if node.save_gen != saved {
                node.set_save_gen(saved);
            }
            let skipped = node
                .snapshot_key()
                .filter(|key| live.pictures.as_ref().is_some_and(|at| at.is_skipped(&node.frame.id, key)));
            node.skipped_snapshot_keys = skipped.into_iter().collect();
        }
    }

    fn run_picture_effects(&mut self, effects: SchedulerEffects) {
        for cancel in effects.cancels {
            self.ipc().borrow_mut().cancel_component_snapshots(&cancel.chat_id, cancel.frame_ids.as_deref());
        }
        if let Some(ask) = effects.capture {
            self.capture_component_after_flush(ask);
        }
    }

    /// Asks main for a card's picture once the canvas is saved; an unsaved one is tried again later.
    pub(super) fn send_component_snapshot(&mut self, saved: bool, ticket: u64, chat_id: &str, frame_id: &str) {
        if saved {
            self.ipc().borrow_mut().capture_component_snapshot(ticket, chat_id, frame_id);
        } else {
            self.deliver_component_snapshot(
                ticket,
                ComponentSnapshotResult::Err { error: ComponentSnapshotError::Unavailable },
            );
        }
    }

    /// Takes the canvas's card pictures down with it.
    pub(super) fn unmount_live_feedback(&mut self) {
        self.live_feedback.saves.unmount_with_probes(&mut self.stores.probes.borrow_mut());
        self.stores.feedback.borrow_mut().off_frame_signal(self.live_feedback.listener);
        if let Some(mut pictures) = self.live_feedback.pictures.take() {
            let effects = pictures.unmount();
            self.run_picture_effects(effects);
        }
        self.live_feedback.picture_props = None;
    }

    fn show_save_toasts(&mut self) {
        let due: Vec<_> = self.live_feedback.toaster.toasts().into_iter().cloned().collect();
        if due.is_empty() {
            return;
        }
        self.live_feedback.toaster.clear();
        // Newest first in the stack: the oldest goes in first.
        for toast in due {
            let show = toast
                .show_frame_ids
                .map(|ids| ("Show".to_owned(), AppToastAction::Custom(format!("{SHOW_FRAMES}{}", ids.join("\n")))));
            self.push_toast(toast.kind, toast.body.full_text(), Some(&toast.logical_id), show);
        }
    }

    /// Runs a save toast's Show: fits the frames it counted and focuses the canvas.
    pub(super) fn show_saved_frames(&mut self, command: &str, tx: Option<&mut rune::Tx>) -> bool {
        let Some(ids) = command.strip_prefix(SHOW_FRAMES) else {
            return false;
        };
        let ids: Vec<String> = ids.split('\n').filter(|id| !id.is_empty()).map(str::to_owned).collect();
        if !ids.is_empty() {
            self.fit_view(Some(&ids));
            self.focus_canvas(tx, false);
        }
        true
    }
}
