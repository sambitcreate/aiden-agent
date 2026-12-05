//! port-of: renderer/shared/onboarding.test.ts

use aiden_json::json;
use aiden_settings_core::onboarding::*;

/// ts: onboarding state accepts only the current bounded non-secret contract
#[test]
fn accepts_only_current_contract() {
    let value =
        json!({"version": 2, "outcome": "deferred", "lastSatisfiedStep": "profile", "selectedProviderId": "openai"});
    let parsed = parse_onboarding_state(&value).unwrap();
    assert_eq!(
        parsed,
        OnboardingState {
            outcome: OnboardingOutcome::Deferred,
            last_satisfied_step: SatisfiedStep::Profile,
            selected_provider_id: Some("openai".into()),
        }
    );
    assert_eq!(parsed.to_value(), value);
    assert_eq!(parse_onboarding_state(&json!({"version": 1, "outcome": "completed"})), None);
    assert_eq!(
        parse_onboarding_state(
            &json!({"version": 2, "outcome": "completed", "lastSatisfiedStep": "tour", "selectedProviderId": "x".repeat(129)})
        ),
        None
    );
}

fn snapshot(
    step: SatisfiedStep,
    selected: Option<&str>,
    profile_ready: bool,
    provider_ready: bool,
) -> OnboardingSnapshot {
    OnboardingSnapshot {
        state: OnboardingState {
            outcome: OnboardingOutcome::Incomplete,
            last_satisfied_step: step,
            selected_provider_id: selected.map(str::to_owned),
        },
        profile_ready,
        provider_ready,
    }
}

/// ts: resume position is derived from authoritative readiness
#[test]
fn resume_position_from_readiness() {
    assert_eq!(onboarding_step_index(&snapshot(SatisfiedStep::None, None, false, false)), 0);
    assert_eq!(onboarding_step_index(&snapshot(SatisfiedStep::None, None, true, false)), 1);
    assert_eq!(onboarding_step_index(&snapshot(SatisfiedStep::None, None, true, true)), 2);
    assert_eq!(
        onboarding_step_index(&snapshot(SatisfiedStep::Bots, None, true, false)),
        2,
        "deferring a provider and choosing a Bot resumes at Finish"
    );
    assert_eq!(
        onboarding_step_index(&snapshot(SatisfiedStep::Bots, Some("removed"), true, false)),
        1,
        "an unavailable prior connection needs repair"
    );
}

/// ts: only incomplete setup opens onboarding automatically
#[test]
fn only_incomplete_opens() {
    assert!(should_open_onboarding(OnboardingOutcome::Incomplete));
    assert!(!should_open_onboarding(OnboardingOutcome::Deferred));
    assert!(!should_open_onboarding(OnboardingOutcome::Completed));
}

/// ts: the Bots step is a persisted progress marker between provider and tour
#[test]
fn bots_step_is_persisted_marker() {
    let value = json!({"version": 2, "outcome": "incomplete", "lastSatisfiedStep": "bots"});
    assert_eq!(parse_onboarding_state(&value).unwrap().to_value(), value);
    assert_eq!(
        parse_onboarding_state(&json!({"version": 2, "outcome": "incomplete", "lastSatisfiedStep": "bot"})),
        None
    );
}
