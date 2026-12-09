//! Coalesced on-device voice model preloader (`main/services/local-voice-preload.ts`).

use aiden_json::{Object, Value};

use crate::budget::VoiceProviderResolution;

/// Whether a saved settings patch can change which on-device model to preload.
#[must_use]
pub fn local_voice_preload_relevant(patch: &Object) -> bool {
    patch.get("localVoiceModel").is_some_and(|v| !v.is_null())
        || patch.contains_key("voiceProvider")
        || patch.get("localVoicePreload") == Some(&Value::Bool(true))
}

/// Dependencies for [`LocalVoicePreloader`].
pub trait LocalVoicePreloadDeps {
    /// Whether "Load in advance" is enabled.
    fn enabled(&self) -> bool;
    /// Cheap disk check for any installed on-device model.
    fn has_local_model(&self) -> bool;
    /// Resolve the active voice provider.
    ///
    /// # Errors
    /// Propagates resolution errors.
    fn resolve(&mut self) -> Result<VoiceProviderResolution, String>;
    /// Warm up `model_id`.
    ///
    /// # Errors
    /// Propagates load errors.
    fn warm(&mut self, model_id: &str) -> Result<(), String>;
    /// Log a non-fatal warm-up error.
    fn log(&mut self, message: &str, error: &str);
}

/// Coalesces bursts of preload requests into at most one trailing pass so the latest choice wins.
pub struct LocalVoicePreloader<D> {
    deps: D,
    running: bool,
    again: bool,
}

impl<D: LocalVoicePreloadDeps> LocalVoicePreloader<D> {
    /// Create a preloader over `deps`.
    #[must_use]
    pub const fn new(deps: D) -> Self {
        Self { deps, running: false, again: false }
    }

    /// Borrow dependencies.
    #[must_use]
    pub const fn deps(&self) -> &D {
        &self.deps
    }

    /// Request a preload pass. If one is already running, marks `again` so one trailing pass runs.
    pub fn request(&mut self) {
        if self.running {
            self.again = true;
            return;
        }
        self.running = true;
        loop {
            self.again = false;
            if let Err(err) = self.preload_once() {
                self.deps.log("Could not load the on-device voice model in advance.", &err);
            }
            if !self.again {
                break;
            }
        }
        self.running = false;
    }

    /// Mark a trailing request while an external async warm is in flight.
    pub fn request_while_running(&mut self) {
        self.again = true;
    }

    /// Run one pass and drain any coalesced trailing pass.
    pub fn finish_inflight_and_drain(&mut self) {
        while self.again {
            self.again = false;
            if let Err(err) = self.preload_once() {
                self.deps.log("Could not load the on-device voice model in advance.", &err);
            }
        }
        self.running = false;
    }

    fn preload_once(&mut self) -> Result<(), String> {
        if !self.deps.enabled() || !self.deps.has_local_model() {
            return Ok(());
        }
        let resolution = self.deps.resolve()?;
        if let VoiceProviderResolution::ReadyLocal { model_id, .. } = resolution {
            self.deps.warm(&model_id)?;
        }
        Ok(())
    }
}
