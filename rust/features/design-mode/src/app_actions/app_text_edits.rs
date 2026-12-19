//! Inline Edit text session on a live app frame (`renderer/design/app-text-edits.ts`):
//! single active edit session, strict request-id/page-key/state gating, leave-to-commit grace
//! window, and chip creation via `aiden-design-core::element_chips::text_edit_chip_from`.

use std::sync::atomic::{AtomicU64, Ordering};

use aiden_design_core::comments::DesignPageElement;
use aiden_design_core::element_chips::{DesignChip, DesignElementChip, TextEditChipResult, text_edit_chip_from};
use aiden_design_core::text_edit::DesignTextChange;

use crate::app_actions::support::{
    AddChipOutcome, CHIP_STORE_FULL_MESSAGE, ChipRoom, DesignElementChipTicket, ElementChipStore, NamedToastStack,
};

static NEXT_TEXT_EDIT_CHIP_SEQ: AtomicU64 = AtomicU64::new(1);

fn next_text_edit_chip_id() -> String {
    let n = NEXT_TEXT_EDIT_CHIP_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("text-edit-{n}")
}

/// A pending edit the frame doesn't take within this long is dropped (S171).
pub const APP_TEXT_EDIT_ENTER_MS: f64 = 1000.0;

/// After leaving the frame, the session still takes its own `edit-end` this long (S187).
pub const APP_TEXT_EDIT_FINISH_MS: f64 = 1000.0;

/// Screen-reader announcement when a text-edit chip is added or replaced.
pub const TEXT_EDIT_ADDED: &str = "Added a text change to your message";

/// Toast and announcement when a text change exceeds the chip length/count limits.
pub const TEXT_EDIT_TOO_LONG: &str = "That text change is too long to send. Tell Aiden in words instead.";

/// Lifecycle phase of the single active live-app text edit session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppTextEditPhase {
    Pending,
    Begun,
    Editing,
    Finishing,
}

/// Input to [`AppTextEditManager::start`].
#[derive(Clone, Debug)]
pub struct AppTextEditStart {
    pub frame_id: String,
    pub page_key: String,
    pub chat_id: String,
    pub workspace_id: String,
    pub ticket: DesignElementChipTicket,
    /// Inspected element snapshot (from inspector + main's source, never from page messages).
    pub element: Option<DesignElementChip>,
    /// Optional data-URL crop picture (`data:image/png;base64,...`).
    pub crop_data_url: Option<String>,
}

/// Frame bridge events consumed by [`AppTextEditManager`].
#[derive(Clone, Debug)]
pub enum AppTextEditEvent {
    Ready {
        page_key: String,
    },
    EditStart {
        page_key: String,
        request_id: String,
        element: Option<DesignPageElement>,
    },
    EditEnd {
        page_key: String,
        request_id: String,
        cancelled: bool,
        plain: bool,
        changes: Vec<DesignTextChange>,
        text: Option<String>,
        element: Option<DesignPageElement>,
    },
}

/// Observable side effects emitted by [`AppTextEditManager::deliver_event`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AppTextEditOutcome {
    /// Whether `leave()` was invoked on the frame (false if the frame was already left).
    pub left: bool,
    /// Whether `pointUsed()` was invoked (true only for a newly added chip, not a replacement).
    pub point_used: bool,
    /// Whether `crop()` was invoked (skipped when refused or unchanged).
    pub cropped: bool,
    /// Announcements emitted during this event.
    pub announced: Vec<String>,
}

#[derive(Clone, Debug)]
struct Session {
    frame_id: String,
    page_key: String,
    request_id: String,
    phase: AppTextEditPhase,
    deadline_ms: Option<f64>,
    chat_id: String,
    workspace_id: String,
    ticket: DesignElementChipTicket,
    element: Option<DesignElementChip>,
    crop_data_url: Option<String>,
}

/// Manages the single active live-app text-edit session (`app-text-edits.ts`).
#[derive(Clone, Debug, Default)]
pub struct AppTextEditManager {
    session: Option<Session>,
    next_request: u64,
}

impl AppTextEditManager {
    /// Creates an idle manager.
    pub fn new() -> Self {
        Self::default()
    }

    fn end(&mut self) {
        self.session = None;
    }

    /// Starts a new pending edit session, replacing any existing one (`startAppTextEdit`).
    pub fn start(&mut self, input: AppTextEditStart, now_ms: f64) {
        self.end();
        self.next_request += 1;
        let request_id = format!("app-text-edit-{}", self.next_request);
        self.session = Some(Session {
            frame_id: input.frame_id,
            page_key: input.page_key,
            request_id,
            phase: AppTextEditPhase::Pending,
            deadline_ms: Some(now_ms + APP_TEXT_EDIT_ENTER_MS),
            chat_id: input.chat_id,
            workspace_id: input.workspace_id,
            ticket: input.ticket,
            element: input.element,
            crop_data_url: input.crop_data_url,
        });
    }

    /// Takes the pending `request_id` once when the entered frame matches `page_key`
    /// (`takePendingAppTextEdit`). A mismatched `page_key` drops the session.
    pub fn take_pending(&mut self, frame_id: &str, page_key: &str, now_ms: f64) -> Option<String> {
        self.tick(now_ms);
        let current = self.session.as_mut()?;
        if current.frame_id != frame_id || current.phase != AppTextEditPhase::Pending {
            return None;
        }
        if current.page_key != page_key {
            self.end();
            return None;
        }
        current.phase = AppTextEditPhase::Begun;
        current.deadline_ms = Some(now_ms + APP_TEXT_EDIT_ENTER_MS);
        Some(current.request_id.clone())
    }

    /// Leaving the frame while editing (`leaveAppTextEdit`). Returns `true` when the page should
    /// be told `edit-finish { cancel: false }`.
    pub fn leave(&mut self, frame_id: &str, now_ms: f64) -> bool {
        self.tick(now_ms);
        let Some(current) = self.session.as_mut() else {
            return false;
        };
        if current.frame_id != frame_id {
            return false;
        }
        match current.phase {
            AppTextEditPhase::Pending => {
                self.end();
                false
            }
            AppTextEditPhase::Finishing => false,
            AppTextEditPhase::Begun | AppTextEditPhase::Editing => {
                current.phase = AppTextEditPhase::Finishing;
                current.deadline_ms = Some(now_ms + APP_TEXT_EDIT_FINISH_MS);
                true
            }
        }
    }

    /// Drops the session if its frame unmounted (`dropAppTextEdit`).
    pub fn drop_frame(&mut self, frame_id: &str) {
        if self.session.as_ref().is_some_and(|s| s.frame_id == frame_id) {
            self.end();
        }
    }

    /// Whether `frame_id` currently has a pending edit waiting to begin (`usePendingAppTextEdit`).
    pub fn has_pending(&self, frame_id: &str) -> bool {
        self.session.as_ref().is_some_and(|s| s.frame_id == frame_id && s.phase == AppTextEditPhase::Pending)
    }

    /// Advances session timeouts (`APP_TEXT_EDIT_ENTER_MS` / `APP_TEXT_EDIT_FINISH_MS`).
    pub fn tick(&mut self, now_ms: f64) {
        if self.session.as_ref().and_then(|s| s.deadline_ms).is_some_and(|deadline| now_ms >= deadline) {
            self.end();
        }
    }

    /// Resets any active session (`resetAppTextEditsForTests`).
    pub fn reset(&mut self) {
        self.end();
    }

    /// Delivers a frame event from `frame_id` (`hear` + `finish`).
    pub fn deliver_event(
        &mut self,
        frame_id: &str,
        event: AppTextEditEvent,
        chips: &ElementChipStore,
        toasts: &mut NamedToastStack,
        now_ms: f64,
    ) -> AppTextEditOutcome {
        self.tick(now_ms);
        let mut outcome = AppTextEditOutcome::default();
        let Some(current) = self.session.as_mut() else {
            return outcome;
        };
        if current.frame_id != frame_id {
            return outcome;
        }
        match event {
            AppTextEditEvent::Ready { page_key } => {
                if page_key != current.page_key {
                    self.end();
                }
                outcome
            }
            AppTextEditEvent::EditStart { page_key, request_id, .. } => {
                if page_key != current.page_key
                    || request_id != current.request_id
                    || current.phase != AppTextEditPhase::Begun
                {
                    return outcome;
                }
                current.phase = AppTextEditPhase::Editing;
                current.deadline_ms = None;
                outcome
            }
            AppTextEditEvent::EditEnd { page_key, request_id, cancelled, plain, changes, text, .. } => {
                if page_key != current.page_key
                    || request_id != current.request_id
                    || !matches!(current.phase, AppTextEditPhase::Editing | AppTextEditPhase::Finishing)
                {
                    return outcome;
                }
                let Some(finished) = self.session.take() else {
                    return outcome;
                };
                let already_left = finished.phase == AppTextEditPhase::Finishing;
                outcome.left = !already_left;
                if cancelled || chips.ticket(&finished.chat_id) != finished.ticket {
                    return outcome;
                }
                let Some(element) = finished.element else {
                    return outcome;
                };
                if chips.ticket(&finished.chat_id) != finished.ticket {
                    return outcome;
                }
                let chip_id = next_text_edit_chip_id();
                let built = text_edit_chip_from(&chip_id, &element, plain, &changes, text.as_deref());
                let chip = match built {
                    TextEditChipResult::Unchanged => return outcome,
                    TextEditChipResult::TooLong => {
                        outcome.announced.push(TEXT_EDIT_TOO_LONG.to_owned());
                        toasts.info(TEXT_EDIT_TOO_LONG, now_ms);
                        return outcome;
                    }
                    TextEditChipResult::Chip(c) => DesignChip::TextEdit(c),
                };
                let room = chips.room(&finished.chat_id, &finished.workspace_id, &chip);
                if matches!(room, ChipRoom::Full | ChipRoom::Already) {
                    outcome.announced.push(CHIP_STORE_FULL_MESSAGE.to_owned());
                    toasts.info(CHIP_STORE_FULL_MESSAGE, now_ms);
                    return outcome;
                }
                outcome.cropped = true;
                if chips.ticket(&finished.chat_id) != finished.ticket {
                    return outcome;
                }
                match chips.add(
                    &finished.chat_id,
                    &finished.workspace_id,
                    chip,
                    finished.crop_data_url.as_deref(),
                    Some(finished.ticket),
                ) {
                    AddChipOutcome::Stale => {}
                    AddChipOutcome::Full | AddChipOutcome::Already => {
                        outcome.announced.push(CHIP_STORE_FULL_MESSAGE.to_owned());
                        toasts.info(CHIP_STORE_FULL_MESSAGE, now_ms);
                    }
                    AddChipOutcome::Added => {
                        outcome.point_used = true;
                        outcome.announced.push(TEXT_EDIT_ADDED.to_owned());
                    }
                    AddChipOutcome::Replaced => {
                        outcome.announced.push(TEXT_EDIT_ADDED.to_owned());
                    }
                }
                outcome
            }
        }
    }
}
