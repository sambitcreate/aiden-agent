//! port-of: main/services/onboarding-state-core.test.ts

use aiden_settings_core::onboarding::*;

fn provider() -> OnboardingProvider {
    OnboardingProvider { id: "openai".into(), models: vec!["gpt-test".into()], needs_key: true, has_key: Some(true) }
}

fn state(step: SatisfiedStep, selected: Option<&str>) -> OnboardingState {
    OnboardingState {
        outcome: OnboardingOutcome::Incomplete,
        last_satisfied_step: step,
        selected_provider_id: selected.map(str::to_owned),
    }
}

/// ts: provider readiness requires a chat model and the provider class's credential
#[test]
fn provider_readiness() {
    assert!(onboarding_provider_ready(&provider()));
    assert!(!onboarding_provider_ready(&OnboardingProvider { models: vec![], ..provider() }));
    assert!(!onboarding_provider_ready(&OnboardingProvider { has_key: Some(false), ..provider() }));
    assert!(onboarding_provider_ready(&OnboardingProvider {
        needs_key: false,
        has_key: Some(false),
        models: vec!["local".into()],
        ..provider()
    }));
}

/// ts: an ambient or stored credential cannot skip validation after relaunch
#[test]
fn ambient_credential_cannot_skip_validation() {
    let ambient = [OnboardingProvider { id: "groq".into(), models: vec!["static-model".into()], ..provider() }];
    assert_eq!(onboarding_evidence_provider(&ambient, Some(&state(SatisfiedStep::Profile, None))), None);
    assert_eq!(
        onboarding_evidence_provider(&ambient, Some(&state(SatisfiedStep::Provider, Some("groq"))))
            .map(|p| p.id.as_str()),
        Some("groq")
    );
}

/// ts: legacy completion reopens onboarding until current setup readiness is proven
#[test]
fn legacy_completion_reopens() {
    assert_eq!(legacy_onboarding_outcome(false, false), OnboardingOutcome::Incomplete);
    assert_eq!(legacy_onboarding_outcome(true, false), OnboardingOutcome::Incomplete);
    assert_eq!(legacy_onboarding_outcome(true, true), OnboardingOutcome::Completed);
    assert!(should_open_onboarding(legacy_onboarding_outcome(true, false)));
}

/// ts: legacy migration retains a matching usable provider and model without trusting stale selection
#[test]
fn legacy_migration_retains_matching_provider() {
    let configured = [provider()];
    let selected = legacy_onboarding_evidence_provider(&configured, Some("openai"), Some("gpt-test"));
    assert_eq!(selected.map(|p| p.id.as_str()), Some("openai"));
    assert!(!should_open_onboarding(legacy_onboarding_outcome(true, selected.is_some())));
    assert_eq!(legacy_onboarding_evidence_provider(&configured, Some("openai"), Some("removed-model")), None);
    let keyless = [OnboardingProvider { has_key: Some(false), ..provider() }];
    assert_eq!(legacy_onboarding_evidence_provider(&keyless, Some("openai"), Some("gpt-test")), None);
    assert_eq!(legacy_onboarding_evidence_provider(&configured, None, Some("gpt-test")), None);
}

/// ts: progress is versioned and completion is readiness-gated
#[test]
fn progress_versioned_completion_gated() {
    let ready =
        OnboardingReadiness { profile_ready: true, provider_ready: true, selected_provider_id: Some("openai".into()) };
    assert_eq!(
        onboarding_progress_state(OnboardingOutcome::Incomplete, &ready).to_value(),
        aiden_json::json!({"version": 2, "outcome": "incomplete", "lastSatisfiedStep": "provider", "selectedProviderId": "openai"})
    );
    assert_eq!(
        onboarding_progress_state(OnboardingOutcome::Deferred, &ready).to_value(),
        aiden_json::json!({"version": 2, "outcome": "deferred", "lastSatisfiedStep": "profile"})
    );
    assert!(assert_onboarding_can_complete(&ready).is_ok());
    let error = assert_onboarding_can_complete(&OnboardingReadiness { provider_ready: false, ..ready }).unwrap_err();
    assert!(error.contains("usable model provider"));
}

/// ts: completed state reopens when authoritative setup readiness is lost
#[test]
fn completed_reopens_when_readiness_lost() {
    let r = |profile_ready, provider_ready| OnboardingReadiness {
        profile_ready,
        provider_ready,
        selected_provider_id: None,
    };
    assert_eq!(
        reconcile_onboarding_outcome(OnboardingOutcome::Completed, &r(true, false)),
        OnboardingOutcome::Incomplete
    );
    assert_eq!(
        reconcile_onboarding_outcome(OnboardingOutcome::Completed, &r(true, true)),
        OnboardingOutcome::Completed
    );
    assert_eq!(reconcile_onboarding_outcome(OnboardingOutcome::Deferred, &r(true, true)), OnboardingOutcome::Deferred);
}

/// ts: the Bots step keeps the chosen provider as first-run evidence
#[test]
fn bots_step_keeps_provider_evidence() {
    let configured = [provider()];
    assert_eq!(
        onboarding_evidence_provider(&configured, Some(&state(SatisfiedStep::Bots, Some("openai")))),
        Some(&configured[0])
    );
    assert_eq!(onboarding_evidence_provider(&configured, Some(&state(SatisfiedStep::Profile, Some("openai")))), None);
}
