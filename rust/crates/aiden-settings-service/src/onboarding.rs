//! `OnboardingService`: the persisted onboarding state (`settings.onboarding`), resume
//! position, defer and completion, gated on authoritative readiness
//! (`main/services/onboarding-state.ts` over `onboarding-state-core.ts`).

use std::sync::Arc;

use aiden_config::{PortableConfigStores, SettingsWriteError};
use aiden_json::Object;
use aiden_settings_core::onboarding::{
    OnboardingOutcome, OnboardingProvider, OnboardingReadiness, OnboardingSnapshot, OnboardingState, SatisfiedStep,
    assert_onboarding_can_complete, onboarding_evidence_provider, onboarding_progress_state, parse_onboarding_state,
    reconcile_onboarding_outcome,
};

/// Why an onboarding call failed.
#[derive(Debug, thiserror::Error)]
pub enum OnboardingError {
    /// Completion before profile and provider are ready.
    #[error("{0}")]
    NotReady(&'static str),
    #[error(transparent)]
    Write(#[from] SettingsWriteError),
    #[error(transparent)]
    Store(#[from] aiden_fs::StoreError),
}

/// The onboarding service.
#[derive(Clone)]
pub struct OnboardingService {
    stores: Arc<PortableConfigStores>,
}

impl std::fmt::Debug for OnboardingService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OnboardingService").finish_non_exhaustive()
    }
}

impl OnboardingService {
    /// A service over `stores`.
    #[must_use]
    pub fn new(stores: Arc<PortableConfigStores>) -> Self {
        Self { stores }
    }

    /// The stored state; a missing or invalid one reads as a fresh install.
    ///
    /// # Errors
    /// The store's read error.
    pub fn state(&self) -> Result<OnboardingState, OnboardingError> {
        let document = self.stores.settings.load()?;
        Ok(document.get("settings").and_then(|s| s.get("onboarding")).and_then(parse_onboarding_state).unwrap_or(
            OnboardingState {
                outcome: OnboardingOutcome::Incomplete,
                last_satisfied_step: SatisfiedStep::None,
                selected_provider_id: None,
            },
        ))
    }

    /// The snapshot views read: state reconciled against `profile_ready` and the providers.
    ///
    /// # Errors
    /// The store's read error.
    pub fn snapshot(
        &self,
        profile_ready: bool,
        providers: &[OnboardingProvider],
    ) -> Result<OnboardingSnapshot, OnboardingError> {
        let mut state = self.state()?;
        let provider_ready = onboarding_evidence_provider(providers, Some(&state)).is_some();
        let ready = OnboardingReadiness {
            profile_ready,
            provider_ready,
            selected_provider_id: state.selected_provider_id.clone(),
        };
        state.outcome = reconcile_onboarding_outcome(state.outcome, &ready);
        Ok(OnboardingSnapshot { state, profile_ready, provider_ready })
    }

    fn write(&self, state: &OnboardingState) -> Result<(), OnboardingError> {
        let mut patch = Object::new();
        patch.insert("onboarding", state.to_value());
        self.stores.patch_settings(patch)?;
        Ok(())
    }

    /// Records progress (`incomplete`) after a step.
    ///
    /// # Errors
    /// The write error.
    pub fn record_progress(&self, ready: &OnboardingReadiness) -> Result<OnboardingState, OnboardingError> {
        let state = onboarding_progress_state(OnboardingOutcome::Incomplete, ready);
        self.write(&state)?;
        Ok(state)
    }

    /// "Set up later": deferred, so launch no longer opens it.
    ///
    /// # Errors
    /// The write error.
    pub fn defer(&self, ready: &OnboardingReadiness) -> Result<OnboardingState, OnboardingError> {
        let state = onboarding_progress_state(OnboardingOutcome::Deferred, ready);
        self.write(&state)?;
        Ok(state)
    }

    /// Finish: only once profile and provider are ready.
    ///
    /// # Errors
    /// [`OnboardingError::NotReady`] or the write error.
    pub fn complete(&self, ready: &OnboardingReadiness) -> Result<OnboardingState, OnboardingError> {
        assert_onboarding_can_complete(ready).map_err(OnboardingError::NotReady)?;
        let mut state = onboarding_progress_state(OnboardingOutcome::Completed, ready);
        state.last_satisfied_step = SatisfiedStep::Tour;
        self.write(&state)?;
        Ok(state)
    }

    /// About → Show onboarding: reopen without clearing anything (`incomplete` again).
    ///
    /// # Errors
    /// The write error.
    pub fn reopen(&self) -> Result<OnboardingState, OnboardingError> {
        let mut state = self.state()?;
        state.outcome = OnboardingOutcome::Incomplete;
        self.write(&state)?;
        Ok(state)
    }
}
