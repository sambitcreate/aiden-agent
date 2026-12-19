//! port-of: main/services/onboarding-reset-core.test.ts

use std::cell::RefCell;

use aiden_settings_service::onboarding_reset::{
    OnboardingResetOperations, ResetFailure, delete_every_credential, perform_onboarding_reset,
};
use pretty_assertions::assert_eq;

/// Records each cleanup; the ones in `failing` fail with their own name.
#[derive(Default)]
struct Stores {
    events: RefCell<Vec<&'static str>>,
    failing: Vec<&'static str>,
}

impl Stores {
    fn run(&self, name: &'static str) -> Result<(), ResetFailure> {
        self.events.borrow_mut().push(name);
        if self.failing.contains(&name) { Err(format!("{name} sentinel")) } else { Ok(()) }
    }
}

impl OnboardingResetOperations for Stores {
    fn clear_image_generation(&self) -> Result<(), ResetFailure> {
        self.run("image generation")
    }
    fn clear_retired_model_scoring(&self) {
        self.events.borrow_mut().push("retired scoring");
    }
    fn reset_configuration(&self) -> Result<(), ResetFailure> {
        self.run("configuration")
    }
    fn clear_legacy_secrets(&self) -> Result<(), ResetFailure> {
        self.run("legacy secrets")
    }
    fn clear_pi_credentials(&self) -> Result<(), ResetFailure> {
        self.run("credentials")
    }
    fn clear_mcp_oauth(&self) -> Result<(), ResetFailure> {
        self.run("oauth")
    }
}

/// The dedicated stores, then every other one, each half in name order.
fn halves(stores: &Stores) -> [Vec<&'static str>; 2] {
    let events = stores.events.borrow();
    let (dedicated, rest) = events.split_at(2);
    [dedicated, rest].map(|half| {
        let mut half = half.to_vec();
        half.sort_unstable();
        half
    })
}

fn every_store() -> [Vec<&'static str>; 2] {
    [vec!["image generation", "retired scoring"], vec!["configuration", "credentials", "legacy secrets", "oauth"]]
}

/// ts: credential cleanup attempts every provider after an individual deletion fails
#[test]
fn credential_cleanup_attempts_every_provider_after_an_individual_deletion_fails() {
    let ids = ["alpha", "beta", "gamma"].map(str::to_owned);
    let mut tried = Vec::new();
    let result = delete_every_credential(&ids, |id| {
        tried.push(id.to_owned());
        if id == "beta" { Err("locked credential") } else { Ok(()) }
    });
    assert!(result.is_err_and(|error| error.contains("not fully cleared")));
    assert_eq!(tried, ids);
}

/// ts: reset clears dedicated stores before clearing every setup-owned store
#[test]
fn reset_clears_dedicated_stores_before_clearing_every_setup_owned_store() {
    let stores = Stores::default();
    assert_eq!(perform_onboarding_reset(&stores), Ok(()));
    assert_eq!(halves(&stores), every_store());
}

/// ts: reset attempts every cleanup and returns a retryable aggregate failure
#[test]
fn reset_attempts_every_cleanup_and_returns_a_retryable_aggregate_failure() {
    let stores = Stores { failing: vec!["credentials", "oauth"], ..Stores::default() };
    let error = perform_onboarding_reset(&stores).unwrap_err();
    assert!(error.to_string().contains("Retry Reset onboarding"));
    assert!(!error.to_string().contains("sentinel"));
    assert_eq!(error.failures, ["credentials sentinel", "oauth sentinel"]);
    assert_eq!(halves(&stores), every_store());
}
