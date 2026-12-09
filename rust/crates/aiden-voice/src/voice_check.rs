//! Shared per-press voice resolution and on-device model warm-up
//! (`main/services/dictation-voice-check.ts`).

use crate::budget::{VoiceProviderResolution, voice_setup_message};

/// Result of checking whether dictation can start on a hotkey press.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VoiceResolutionCheck {
    /// Voice provider is ready.
    Ready(VoiceProviderResolution),
    /// Setup is needed; includes the user-facing message.
    NeedsSetup(String),
}

/// Dependencies for [`PressVoiceCheck`].
pub trait PressVoiceCheckDeps {
    /// Resolve the active voice provider for this press.
    ///
    /// # Errors
    /// Propagates provider/keychain resolution errors.
    fn resolve(&mut self) -> Result<VoiceProviderResolution, String>;
    /// Preload the resolved on-device model.
    fn warm_local(&mut self, model_id: &str);
}

/// Shares one voice provider resolution between `resolve_voice` and `warm_up` per press.
pub struct PressVoiceCheck<D> {
    deps: D,
    press_resolution: Option<VoiceProviderResolution>,
}

impl<D: PressVoiceCheckDeps> PressVoiceCheck<D> {
    /// Create a press voice checker over `deps`.
    #[must_use]
    pub const fn new(deps: D) -> Self {
        Self { deps, press_resolution: None }
    }

    /// Borrow the underlying dependencies.
    #[must_use]
    pub const fn deps(&self) -> &D {
        &self.deps
    }

    /// Mutably borrow the underlying dependencies.
    pub const fn deps_mut(&mut self) -> &mut D {
        &mut self.deps
    }

    /// Resolve voice for the current press; clears any previous resolution before resolving.
    ///
    /// # Errors
    /// Propagates errors from `deps.resolve()`.
    pub fn resolve_voice(&mut self) -> Result<VoiceResolutionCheck, String> {
        self.press_resolution = None;
        let resolution = self.deps.resolve()?;
        self.press_resolution = Some(resolution.clone());
        match resolution {
            VoiceProviderResolution::NeedsSetup { reason } => {
                Ok(VoiceResolutionCheck::NeedsSetup(voice_setup_message(reason).to_owned()))
            }
            ready => Ok(VoiceResolutionCheck::Ready(ready)),
        }
    }

    /// Warm up the local model resolved by the most recent `resolve_voice` call, if any.
    pub fn warm_up(&mut self) {
        if let Some(VoiceProviderResolution::ReadyLocal { model_id, .. }) = &self.press_resolution {
            self.deps.warm_local(model_id);
        }
    }
}
