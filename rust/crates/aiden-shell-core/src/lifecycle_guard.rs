//! `renderer/lib/lifecycle-guard.ts`: which surfaces hold unsaved or saving work, and the one-shot
//! approval that lets a confirmed close or reload through.
//!
//! Each source owns its own state, so the Files editor clearing its own never releases an image
//! workflow's. Any change withdraws an approval: the person approved losing what they saw.

use crate::close_guard_prompt::{CloseGuardSources, CloseGuardSurface};

/// The sources in the order the prompt names them.
const SOURCES: [CloseGuardSurface; 3] =
    [CloseGuardSurface::Editor, CloseGuardSurface::Images, CloseGuardSurface::Design];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct SourceState {
    dirty: bool,
    saving: bool,
    label: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct UnloadApproval {
    revision: u64,
    expires_at: i64,
}

/// A change to one source; `None` leaves a field as it is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GuardPatch {
    pub dirty: Option<bool>,
    pub saving: Option<bool>,
    /// The shared Git flag.
    pub git_busy: Option<bool>,
    /// Shown in the prompt, e.g. the image workflow's title.
    pub label: Option<String>,
    /// Counts as a change even when no flag moved (more edits to an already dirty file).
    pub touch: bool,
}

/// `RendererLifecycleGuard` with its approval.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LifecycleGuard {
    sources: [SourceState; 3],
    git_busy: bool,
    revision: u64,
    approval: Option<UnloadApproval>,
}

const fn slot(source: CloseGuardSurface) -> usize {
    match source {
        CloseGuardSurface::Editor => 0,
        CloseGuardSurface::Images => 1,
        CloseGuardSurface::Design => 2,
    }
}

impl LifecycleGuard {
    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    #[must_use]
    pub fn dirty(&self) -> bool {
        self.sources.iter().any(|source| source.dirty)
    }

    #[must_use]
    pub fn saving(&self) -> bool {
        self.sources.iter().any(|source| source.saving)
    }

    #[must_use]
    pub const fn git_busy(&self) -> bool {
        self.git_busy
    }

    /// `rendererLifecycleGuarded`.
    #[must_use]
    pub fn guarded(&self) -> bool {
        self.dirty() || self.git_busy || self.saving()
    }

    /// `setRendererLifecycleGuard`.
    pub fn set(&mut self, source: CloseGuardSurface, patch: GuardPatch) {
        let state = &mut self.sources[slot(source)];
        let before = (state.dirty, state.saving, self.git_busy);
        state.dirty = patch.dirty.unwrap_or(state.dirty);
        state.saving = patch.saving.unwrap_or(state.saving);
        if patch.label.is_some() {
            state.label = patch.label;
        }
        self.git_busy = patch.git_busy.unwrap_or(self.git_busy);
        if patch.touch || before != (state.dirty, state.saving, self.git_busy) {
            self.revision += 1;
            self.approval = None;
        }
    }

    /// What the close prompt names (`readCloseGuard`).
    #[must_use]
    pub fn sources(&self) -> CloseGuardSources {
        let held = |by: fn(&SourceState) -> bool| SOURCES.into_iter().filter(|s| by(&self.sources[slot(*s)])).collect();
        let images = &self.sources[slot(CloseGuardSurface::Images)];
        CloseGuardSources {
            dirty: held(|s| s.dirty),
            saving: held(|s| s.saving),
            images_label: if images.dirty || images.saving {
                images.label.clone().filter(|label| !label.is_empty())
            } else {
                None
            },
        }
    }

    /// `armRendererLifecycleUnloadApproval`: refuses a stale revision and a call that ran after
    /// `arm_by`, when the asker had stopped waiting.
    pub fn arm(&mut self, revision: u64, arm_by: i64, expires_at: i64, now: i64) -> bool {
        if now > arm_by || revision != self.revision {
            return false;
        }
        self.approval = Some(UnloadApproval { revision, expires_at });
        true
    }

    /// `clearRendererLifecycleUnloadApproval`: the armed action was declined or abandoned.
    pub fn clear_approval(&mut self) {
        self.approval = None;
    }

    /// `consumeRendererLifecycleUnloadApproval`: lets at most one unload through.
    pub fn consume_approval(&mut self, now: i64) -> bool {
        self.approval.take().is_some_and(|a| a.revision == self.revision && now <= a.expires_at)
    }
}
