//! `renderer/lib/slow-model-load.ts`: shows "Loading model…" only when an on-device model load
//! outlasts a short grace period, so warm transcriptions never flash a notice. The host's clock
//! drives it: the TS timer is a deadline that [`SlowModelLoadNotice::tick`] checks.

use crate::local_speech::model_state::LocalSpeechModelLifecycle;

/// `SLOW_MODEL_LOAD_MS`.
pub const SLOW_MODEL_LOAD_MS: u64 = 2000;

/// `SlowModelLoadNotice`.
#[derive(Debug, Default)]
pub struct SlowModelLoadNotice {
    deadline: Option<u64>,
    loading: bool,
    visible: bool,
    disposed: bool,
}

impl SlowModelLoadNotice {
    /// `observe`: feed every state of the awaited model while waiting for a result.
    pub fn observe(&mut self, state: &LocalSpeechModelLifecycle, now_ms: u64) {
        if self.disposed {
            return;
        }
        match state {
            LocalSpeechModelLifecycle::Loading => {
                if !self.loading && !self.visible {
                    self.loading = true;
                    self.deadline = Some(now_ms.saturating_add(SLOW_MODEL_LOAD_MS));
                }
            }
            // An idle unload of some earlier model says nothing about this load.
            LocalSpeechModelLifecycle::Unloaded => {}
            LocalSpeechModelLifecycle::Ready | LocalSpeechModelLifecycle::Failed(_) => {
                self.loading = false;
                self.deadline = None;
            }
        }
    }

    /// The clock reached `now_ms`: true once, when the notice first shows (`onShow`).
    pub fn tick(&mut self, now_ms: u64) -> bool {
        if self.deadline.is_none_or(|at| at > now_ms) {
            return false;
        }
        self.deadline = None;
        self.visible = true;
        true
    }

    /// `dispose`: the result arrived or the operation ended.
    pub fn dispose(&mut self) {
        *self = Self { disposed: true, ..Self::default() };
    }

    /// `shown`.
    #[must_use]
    pub fn shown(&self) -> bool {
        self.visible
    }
}
