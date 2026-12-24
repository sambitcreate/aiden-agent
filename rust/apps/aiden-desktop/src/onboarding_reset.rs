//! Settings → About → "Reset and restart…" (`onboarding-reset.ts`, `requestOnboardingReset` in
//! `main/index.ts`): asks about unsaved work, clears what setup created, then quits and starts
//! Aiden again into onboarding.

use aiden_settings_core::onboarding::{OnboardingOutcome, OnboardingState};
use aiden_settings_service::onboarding_reset::{
    OnboardingResetError, OnboardingResetLifecycle, OnboardingResetOperations, ResetFailure, delete_every_credential,
    perform_onboarding_reset, run_onboarding_reset,
};
use rune::Tx;

use crate::App;
use crate::create_images::{CloseRequest, may_close};

const COMPUTER_USE_NOT_SAVED: &str = "Onboarding was not reset because Computer Use could not be safely turned off.";
const INCOMPLETE: &str = "Some setup data could not be cleared. Retry Reset onboarding. Your chats, projects, schedules, and skills were not deleted.";

/// `resetOnboarding`. When unsaved work or a Git operation holds the window the person is asked,
/// and the reset goes on ([`resume`]) or ends ([`held`]) with the answer.
pub(crate) fn request(s: &mut App, tx: &mut Tx) -> Result<bool, String> {
    if !may_close(s, CloseRequest::Reset, tx) {
        // The close question takes over from the reset's own.
        let ui = &mut s.settings_ui;
        ui.about.reset.close(&mut ui.layers);
        return Ok(true);
    }
    run(s, tx)
}

/// The person kept the app as it is.
pub(crate) fn held(s: &mut App) {
    let ui = &mut s.settings_ui;
    ui.about.reset.open(&mut ui.layers, Some(aiden_feature_settings::about::RESET_KEY));
    let message = aiden_feature_settings::about::copy::RESET_HELD.to_owned();
    aiden_feature_settings::about::reset_failed(s, message);
}

/// Goes on after the close question was answered.
pub(crate) fn resume(s: &mut App, tx: &mut Tx) {
    if let Err(message) = run(s, tx) {
        aiden_feature_settings::about::reset_failed(s, message);
    }
}

fn run(s: &mut App, tx: &mut Tx) -> Result<bool, String> {
    let mut reset = Reset { s, tx, onboarding: None, failure: None };
    let restarting = run_onboarding_reset(&mut reset);
    match reset.failure {
        Some(failure) => Err(failure),
        None => Ok(restarting),
    }
}

struct Reset<'a> {
    s: &'a mut App,
    tx: &'a mut Tx,
    /// The onboarding state before its completion was cleared.
    onboarding: Option<OnboardingState>,
    failure: Option<String>,
}

impl OnboardingResetLifecycle for Reset<'_> {
    fn authorize(&mut self) -> bool {
        // `may_close` asked; the setting must be safely off before anything else happens.
        if let Err(error) = self.s.services.computer_use.prepare_for_quit() {
            eprintln!("aiden: Computer Use was not saved; the onboarding reset was cancelled: {error}");
            self.s.services.computer_use.resume_after_cancelled_quit();
            self.failure = Some(COMPUTER_USE_NOT_SAVED.to_owned());
            return false;
        }
        true
    }

    fn clear_completion(&mut self) -> bool {
        let onboarding = &self.s.services.onboarding;
        self.onboarding = onboarding.state().ok();
        let complete = self.onboarding.as_ref().is_some_and(|state| state.outcome == OnboardingOutcome::Completed);
        if let Err(error) = onboarding.reopen() {
            self.failure = Some(error.to_string());
        } else {
            self.s.onboarding_ui.get_started_dismissed = false;
            crate::ui_state::persist(self.s, crate::hosts::onboarding::GET_STARTED_DISMISSED_KEY, "");
        }
        complete
    }

    fn restore_completion(&mut self, was_complete: bool) {
        self.s.services.computer_use.resume_after_cancelled_quit();
        let Some(state) = self.onboarding.take().filter(|_| was_complete) else { return };
        let mut patch = aiden_json::Object::new();
        patch.insert("onboarding", state.to_value());
        if let Err(error) = self.s.services.stores.patch_settings(patch) {
            eprintln!("aiden: could not restore the onboarding state: {error}");
        }
    }

    fn persist_window_state(&mut self) {
        crate::window_state::close(self.s, self.tx);
    }

    fn close_window(&mut self) -> bool {
        // Everything below runs in this one UI turn, so no page can save over it before the quit.
        self.failure.is_none()
    }

    fn clear_data(&mut self) -> Result<(), OnboardingResetError> {
        perform_onboarding_reset(&Stores(self.s))
    }

    fn reopen_window(&mut self, error: &OnboardingResetError) {
        eprintln!("aiden: the onboarding reset was incomplete: {} of its steps failed", error.failures.len());
        self.s.services.computer_use.resume_after_cancelled_quit();
        self.failure = Some(INCOMPLETE.to_owned());
        self.s.reload_providers();
        self.s.sync();
    }

    fn arm_relaunch(&mut self) {
        // `app.relaunch()` and `app.quit()` are one request in Rune: it quits, then starts Aiden
        // again with the same arguments once this process is gone.
        self.s.services.quit.commit();
        self.tx.relaunch();
    }

    fn quit(&mut self) {}
}

struct Stores<'a>(&'a App);

impl OnboardingResetOperations for Stores<'_> {
    fn clear_image_generation(&self) -> Result<(), ResetFailure> {
        let Some((handle, images)) = self.0.create_images.image_generation() else {
            return Err("Image generation is not running.".to_owned());
        };
        std::thread::spawn(move || handle.block_on(images.clear_all()))
            .join()
            .map_err(|_| "Image generation could not be cleared.".to_owned())?
            .map_err(|error| error.to_string())
    }

    fn clear_retired_model_scoring(&self) {
        let providers = &self.0.services.provider_services;
        crate::providers::services::ProviderServices::remove_retired_data(
            &self.0.paths.user_data,
            providers.pi_credentials.clone(),
            providers.key_store.clone(),
        );
    }

    fn reset_configuration(&self) -> Result<(), ResetFailure> {
        let services = &self.0.services;
        aiden_settings_service::ConfigStore::new_shared(
            services.stores.clone(),
            services.provider_services.key_store.clone(),
        )
        .reset_user_setup()
        .map_err(|error| error.to_string())
    }

    fn clear_legacy_secrets(&self) -> Result<(), ResetFailure> {
        self.0.services.provider_services.key_store.clear_all().map_err(|error| error.to_string())
    }

    fn clear_pi_credentials(&self) -> Result<(), ResetFailure> {
        let store = &self.0.services.provider_services.pi_credentials;
        let stored = store.list(None).map_err(|error| error.to_string())?;
        let ids: Vec<String> = stored.into_iter().map(|credential| credential.provider_id).collect();
        delete_every_credential(&ids, |id| store.delete(id, None))
    }

    fn clear_mcp_oauth(&self) -> Result<(), ResetFailure> {
        match self.0.services.mcp.oauth() {
            Some(oauth) => oauth.store().clear_all(&|| true).map_err(|error| error.to_string()),
            None => Ok(()),
        }
    }
}
