//! The timed steps of `poll` as kernel lifecycle stages. Each one reads a deadline, applies it
//! when it is due and otherwise asks to be woken for it.

use std::time::Duration;

use aiden_kernel::{Feature, KernelBuilder, KernelError, Phase, Slot, Stage};
use rune::Tx;

use crate::app::App;

/// Host clock (ms) when `App::title_reveal` expires. Only `poll` reads it.
pub static TITLE_REVEAL_UNTIL: Slot<Option<f64>> = Slot::new_untracked_mut();

/// The window's own poll stages.
pub struct Stages;

impl Feature<App> for Stages {
    fn id(&self) -> &'static str {
        "stages"
    }
    fn register(&self, builder: &mut KernelBuilder<App>) -> Result<(), KernelError> {
        builder.register_slot(&TITLE_REVEAL_UNTIL)?;
        builder
            .add_stage(Stage::new("foundation-models.recheck", Phase::Ingest, crate::foundation_models::tick))?
            .add_stage(Stage::new("window.render-a11y", Phase::Ingest, super::sync_observed_system_and_renderer))?
            .add_stage(Stage::new("sidebar.title-reveal", Phase::Derive, title_reveal))?
            .add_stage(Stage::new("composer.question-countdown", Phase::Derive, question_countdown))?
            .add_stage(Stage::new("sidebar.update-banner", Phase::Derive, update_banner))?
            .add_stage(Stage::new("updates.toast-pulse", Phase::Derive, crate::updates_ui::poll))?
            .add_stage(Stage::new("shell.hover-preview", Phase::React, hover_preview))?
            .add_stage(Stage::new("environment.quick-view", Phase::React, crate::quick_view::poll))?
            // The palette's polite result count settles 500 ms after it last changed.
            .add_stage(Stage::new("palette.result-count", Phase::React, crate::command_palette::tick))?;
        Ok(())
    }
}

/// A modal cancels the sidebar's hover preview; otherwise its delay runs.
fn hover_preview(s: &mut App, tx: &mut Tx) -> bool {
    if s.modal_open() {
        aiden_shell::hover_preview::cancel(s)
    } else {
        aiden_shell::hover_preview::tick(s, tx.clock() * 1000.0, tx)
    }
}

/// The generated-title reveal ends at its deadline.
fn title_reveal(s: &mut App, tx: &mut Tx) -> bool {
    let Some(until) = s.kernel.slots.peek(&TITLE_REVEAL_UNTIL).copied().flatten() else { return false };
    let now_ms = s.now() as f64;
    if now_ms >= until {
        s.end_title_reveal();
        return true;
    }
    let wait = (until - now_ms).clamp(1.0, 1_000.0);
    tx.wake_after(Duration::from_millis(wait as u64));
    false
}

/// NOTE R-misc3: `AskUserQuestionCountdown` owns a one-second tick (`setInterval(…, 1000)`);
/// the docked countdown re-reads its deadline each second and disappears at zero.
fn question_countdown(s: &mut App, tx: &mut Tx) -> bool {
    let Some(deadline) = s
        .composer_snap
        .question
        .as_ref()
        .and_then(|q| q.expires_at.as_deref())
        .and_then(crate::turns::interrupted::parse_rfc3339_utc_ms)
    else {
        return false;
    };
    let left = (deadline - s.now()).max(0);
    let next = (left > 0).then_some(left);
    let changed = next.map(|ms| (ms + 999) / 1000) != s.composer_snap.question_ms_left.map(|ms| (ms + 999) / 1000);
    s.composer_snap.question_ms_left = next;
    if left == 0 && s.composer_snap.expiry.is_none() {
        s.services.extensions.expire_due_questions();
    }
    if left > 0 {
        let to_next_second = match left % 1000 {
            0 => 1000,
            rem => rem,
        };
        tx.wake_after(Duration::from_millis(to_next_second as u64));
    }
    changed
}

/// NOTE R-misc3: the sidebar banner's "Restarting…" latch ends 10 s after an accepted restart
/// (`window.setTimeout(() => setRestarting(false), 10_000)` in `chat-sidebar.tsx`).
fn update_banner(s: &mut App, tx: &mut Tx) -> bool {
    let Some(started) = s.settings_ui.update_banner.restarting_since_ms else { return false };
    let due = started + aiden_feature_settings::update_banner::RESTART_TIMEOUT_MS;
    let now_ms = s.now();
    if now_ms >= due {
        aiden_feature_settings::update_banner::sync_update_banner(s);
        return true;
    }
    tx.wake_after(Duration::from_millis((due - now_ms).clamp(1, 1_000) as u64));
    false
}
