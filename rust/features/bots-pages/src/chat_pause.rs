//! Bot chat pause, interrupted resume, and skipped-routines cards (`renderer/main/bots/bot-chat-pause.test.tsx`).

use std::collections::HashSet;

use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::{Pal, Type};
use rune::{El, col, el, row, text};
use serde::{Deserialize, Serialize};

use crate::turns::BotSkippedRoutineEntry;

/// Session state for a Bot chat (`BotSessionState`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BotSessionState {
    #[default]
    Idle,
    Running {
        #[serde(rename = "submissionId")]
        submission_id: String,
    },
    Interrupted {
        #[serde(rename = "submissionId")]
        submission_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        blocked: Option<String>,
    },
    Paused {
        since: i64,
        by: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        interrupted: Option<String>,
    },
    NeedsModel,
    ModelError {
        message: String,
    },
    Unavailable,
}

impl BotSessionState {
    pub fn is_paused(&self) -> bool {
        matches!(self, Self::Paused { .. })
    }

    pub fn is_running(&self) -> bool {
        matches!(self, Self::Running { .. })
    }

    pub fn is_interrupted(&self) -> bool {
        matches!(self, Self::Interrupted { .. })
    }

    pub fn interrupted_submission_id(&self) -> Option<&str> {
        match self {
            Self::Interrupted { submission_id, .. } => Some(submission_id),
            _ => None,
        }
    }

    pub fn blocked(&self) -> Option<&str> {
        match self {
            Self::Interrupted { blocked, .. } => blocked.as_deref(),
            _ => None,
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Running { .. } => "running",
            Self::Interrupted { .. } => "interrupted",
            Self::Paused { .. } => "paused",
            Self::NeedsModel => "needs_model",
            Self::ModelError { .. } => "model_error",
            Self::Unavailable => "unavailable",
        }
    }
}

/// Actions from the pause / interrupted / skipped-routines cards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotChatPauseAction {
    Unpause,
    ResumeInterrupted,
    DismissInterrupted,
    RunSkippedRoutine { routine_id: String },
}

/// State backing pause / unpause in-flight guards and skipped-routine Run Now status.
#[derive(Debug, Clone, Default)]
pub struct BotChatPauseState {
    pub bot_name: String,
    pub session_state: BotSessionState,
    pub unpausing: bool,
    pub resuming: bool,
    pub running_routines: HashSet<String>,
    pub started_routines: HashSet<String>,
}

impl BotChatPauseState {
    /// Returns `true` if a composer send should be blocked (paused Bots cannot accept messages).
    pub fn blocks_composer_send(&self) -> bool {
        self.session_state.is_paused()
    }

    /// Guarded unpause: returns `true` only when not already in-flight.
    pub fn try_begin_unpause(&mut self) -> bool {
        if self.unpausing || !self.session_state.is_paused() {
            return false;
        }
        self.unpausing = true;
        true
    }

    pub fn finish_unpause(&mut self, next: BotSessionState) {
        self.unpausing = false;
        self.session_state = next;
    }

    pub fn begin_run_skipped(&mut self, routine_id: &str) -> bool {
        if self.running_routines.contains(routine_id) || self.started_routines.contains(routine_id) {
            return false;
        }
        self.running_routines.insert(routine_id.to_owned());
        true
    }

    pub fn finish_run_skipped(&mut self, routine_id: &str, ok: bool) {
        self.running_routines.remove(routine_id);
        if ok {
            self.started_routines.insert(routine_id.to_owned());
        }
    }
}

/// Renders the paused card or interrupted card (never both at once — interrupted waits for pause to lift),
/// plus the composer status notice when paused.
pub fn bot_chat_pause_slot<S: 'static>(
    state: &BotChatPauseState,
    on_action: crate::ActionCallback<S, BotChatPauseAction>,
    p: &Pal,
    t: &Type,
) -> El {
    let mut slot = col().key("bot-chat-pause-slot").gap(8.0);
    match &state.session_state {
        BotSessionState::Paused { .. } => {
            let title = format!("{} is paused.", state.bot_name);
            let cb = on_action.clone();
            let resume_btn = Button::new("bot-pause-resume", "Resume")
                .size(Size::Small)
                .variant(Variant::Filled)
                .disabled(state.unpausing)
                .on_press(move |s: &mut S, _tx| cb(s, BotChatPauseAction::Unpause))
                .build(p, t);
            slot = slot
                .child(
                    col()
                        .key("bot-paused-card")
                        .role("group")
                        .label(title.clone())
                        .gap(6.0)
                        .child(text(title.clone()).font(t.strong).color(p.text))
                        .child(resume_btn),
                )
                .child(
                    el().key("bot-paused-composer-status")
                        .role("status")
                        .child(text(title).font(t.small).color(p.text2)),
                );
        }
        BotSessionState::Interrupted { .. } => {
            let title = format!("{} was interrupted", state.bot_name);
            let cb_resume = on_action.clone();
            let cb_dismiss = on_action;
            let resume_btn = Button::new("bot-interrupted-resume", "Resume")
                .size(Size::Small)
                .variant(Variant::Filled)
                .disabled(state.resuming)
                .on_press(move |s: &mut S, _tx| cb_resume(s, BotChatPauseAction::ResumeInterrupted))
                .build(p, t);
            let dismiss_btn = Button::new("bot-interrupted-dismiss", "Dismiss")
                .size(Size::Small)
                .variant(Variant::Transparent)
                .disabled(state.resuming)
                .on_press(move |s: &mut S, _tx| cb_dismiss(s, BotChatPauseAction::DismissInterrupted))
                .build(p, t);
            slot = slot.child(
                col()
                    .key("bot-interrupted-card")
                    .role("group")
                    .label(title.clone())
                    .gap(6.0)
                    .child(text(title).font(t.strong).color(p.text))
                    .child(row().gap(8.0).child(resume_btn).child(dismiss_btn)),
            );
        }
        _ => {}
    }
    slot
}

/// Renders the "routines skipped while paused" card (`bot-chat-pause.test.tsx:95-141`).
pub fn bot_routines_skipped_card<S: 'static>(
    routines: &[BotSkippedRoutineEntry],
    state: &BotChatPauseState,
    on_action: crate::ActionCallback<S, BotChatPauseAction>,
    p: &Pal,
    t: &Type,
) -> El {
    let group_label = if routines.len() == 1 {
        "1 routine skipped while paused".to_owned()
    } else {
        format!("{} routines skipped while paused", routines.len())
    };
    let mut card = col().key("bot-routines-skipped-card").role("group").label(group_label).gap(6.0);
    for entry in routines {
        let is_started = state.started_routines.contains(&entry.routine_id);
        let is_running = state.running_routines.contains(&entry.routine_id);
        if is_started {
            card = card.child(
                row()
                    .key(format!("skipped-row-{}", entry.routine_id))
                    .child(text(format!("Started: {}", entry.name)).font(t.small).color(p.text2)),
            );
        } else {
            let times = if entry.count == 1 { "once".to_owned() } else { format!("{} times", entry.count) };
            let line = format!("Skipped while paused ({times}): {}", entry.name);
            let id = entry.routine_id.clone();
            let cb = on_action.clone();
            let btn = Button::new(format!("skipped-run-{}", entry.routine_id), "Run now")
                .aria_label(format!("Run now: {}", entry.name))
                .size(Size::Small)
                .variant(Variant::Transparent)
                .disabled(is_running)
                .on_press(move |s: &mut S, _tx| cb(s, BotChatPauseAction::RunSkippedRoutine { routine_id: id.clone() }))
                .build(p, t);
            card = card.child(
                row()
                    .key(format!("skipped-row-{}", entry.routine_id))
                    .items_center()
                    .gap(8.0)
                    .child(text(line).font(t.small).color(p.text))
                    .child(btn),
            );
        }
    }
    card
}
