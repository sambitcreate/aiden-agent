//! `main/services/onboarding-reset-core.ts` and the reset lifecycle in `main/index.ts`: clears what
//! setup created, and nothing the person made.

/// A cleanup that failed, in its store's words. Never shown: it may name a credential.
pub type ResetFailure = String;

/// `OnboardingResetError`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("Aiden couldn’t clear every setup item. Retry Reset onboarding.")]
pub struct OnboardingResetError {
    pub failures: Vec<ResetFailure>,
}

/// `OnboardingResetOperations`. Each one is safe to run again after a partial failure.
pub trait OnboardingResetOperations {
    /// Image-generation keys and the device-local Image Generation settings.
    ///
    /// # Errors
    /// The store's error.
    fn clear_image_generation(&self) -> Result<(), ResetFailure>;
    /// The retired benchmark, Artificial Analysis and measured-pace leftovers. A miss is retried
    /// at the next launch, so it is never an error.
    fn clear_retired_model_scoring(&self);
    /// Providers, MCP connections and preferences.
    ///
    /// # Errors
    /// The store's error.
    fn reset_configuration(&self) -> Result<(), ResetFailure>;
    /// Keys in the legacy secret map.
    ///
    /// # Errors
    /// The store's error.
    fn clear_legacy_secrets(&self) -> Result<(), ResetFailure>;
    /// Provider credentials.
    ///
    /// # Errors
    /// The store's error.
    fn clear_pi_credentials(&self) -> Result<(), ResetFailure>;
    /// MCP sign-ins.
    ///
    /// # Errors
    /// The store's error.
    fn clear_mcp_oauth(&self) -> Result<(), ResetFailure>;
}

/// `deleteEveryCredential`: goes on past a provider whose delete fails.
///
/// # Errors
/// At least one credential is still there.
pub fn delete_every_credential<E>(
    provider_ids: &[String],
    mut delete: impl FnMut(&str) -> Result<(), E>,
) -> Result<(), ResetFailure> {
    let failed = provider_ids.iter().filter(|id| delete(id).is_err()).count();
    if failed > 0 { Err("Provider credentials were not fully cleared.".to_owned()) } else { Ok(()) }
}

/// `performOnboardingReset`: tries every store even when one fails.
///
/// # Errors
/// What failed; run it again to clear the rest.
pub fn perform_onboarding_reset(operations: &dyn OnboardingResetOperations) -> Result<(), OnboardingResetError> {
    // Stores with a key and a device-local file of their own go before the catch-all credential pass.
    let image_generation = operations.clear_image_generation();
    operations.clear_retired_model_scoring();
    let failures: Vec<ResetFailure> = [
        image_generation,
        operations.reset_configuration(),
        operations.clear_legacy_secrets(),
        operations.clear_pi_credentials(),
        operations.clear_mcp_oauth(),
    ]
    .into_iter()
    .filter_map(Result::err)
    .collect();
    if failures.is_empty() { Ok(()) } else { Err(OnboardingResetError { failures }) }
}

/// The app around a reset (`requestOnboardingReset`).
pub trait OnboardingResetLifecycle {
    /// Asks about unsaved work; `false` keeps everything as it was.
    fn authorize(&mut self) -> bool;
    /// Forgets that setup was finished. Returns whether it was.
    fn clear_completion(&mut self) -> bool;
    /// Puts that back.
    fn restore_completion(&mut self, was_complete: bool);
    /// Saves the window's place, which a reset keeps.
    fn persist_window_state(&mut self);
    /// Stops everything that could still write setup. `false` when it would not stop.
    fn close_window(&mut self) -> bool;
    /// [`perform_onboarding_reset`].
    ///
    /// # Errors
    /// What failed.
    fn clear_data(&mut self) -> Result<(), OnboardingResetError>;
    /// Opens the app again, with close protection, after a reset that did not finish.
    fn reopen_window(&mut self, error: &OnboardingResetError);
    /// Starts the app again once this one has quit.
    fn arm_relaunch(&mut self);
    /// The normal shutdown.
    fn quit(&mut self);
}

/// `requestOnboardingReset`: nothing is cleared before the window is closed, and the app restarts
/// only after everything is cleared. Returns whether the app is restarting.
pub fn run_onboarding_reset(app: &mut dyn OnboardingResetLifecycle) -> bool {
    if !app.authorize() {
        return false;
    }
    let was_complete = app.clear_completion();
    app.persist_window_state();
    if !app.close_window() {
        app.restore_completion(was_complete);
        return false;
    }
    if let Err(error) = app.clear_data() {
        app.reopen_window(&error);
        return false;
    }
    app.arm_relaunch();
    app.quit();
    true
}
