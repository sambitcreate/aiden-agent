//! Onboarding state: `renderer/shared/onboarding.ts` (the persisted v2 contract and resume
//! position), `main/services/onboarding-state-core.ts` (readiness, evidence, migration and
//! completion gates) and `renderer/lib/onboarding-state.ts` (the retired renderer marker, kept
//! in `rust-ui-state.json` per D12).

use aiden_json::{Object, Value};

/// `ONBOARDING_COMPLETE_STORAGE_KEY`.
pub const ONBOARDING_COMPLETE_STORAGE_KEY: &str = "aiden:onboarding:v1:complete";
/// `ONBOARDING_STATE_VERSION`.
pub const ONBOARDING_STATE_VERSION: u32 = 2;
const MAX_PROVIDER_ID: usize = 128;

/// `OnboardingOutcome`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnboardingOutcome {
    Incomplete,
    Deferred,
    Completed,
}

impl OnboardingOutcome {
    /// The wire string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Incomplete => "incomplete",
            Self::Deferred => "deferred",
            Self::Completed => "completed",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        [Self::Incomplete, Self::Deferred, Self::Completed].into_iter().find(|o| o.as_str() == value)
    }
}

/// `OnboardingSatisfiedStep`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SatisfiedStep {
    None,
    Profile,
    Provider,
    Bots,
    Tour,
}

impl SatisfiedStep {
    /// The wire string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Profile => "profile",
            Self::Provider => "provider",
            Self::Bots => "bots",
            Self::Tour => "tour",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        [Self::None, Self::Profile, Self::Provider, Self::Bots, Self::Tour].into_iter().find(|s| s.as_str() == value)
    }
}

/// `OnboardingState` (version 2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OnboardingState {
    pub outcome: OnboardingOutcome,
    pub last_satisfied_step: SatisfiedStep,
    pub selected_provider_id: Option<String>,
}

impl OnboardingState {
    /// The state as stored, in TS key order.
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut o = Object::new();
        o.insert("version", Value::Number(f64::from(ONBOARDING_STATE_VERSION)));
        o.insert("outcome", Value::from(self.outcome.as_str()));
        o.insert("lastSatisfiedStep", Value::from(self.last_satisfied_step.as_str()));
        if let Some(id) = &self.selected_provider_id {
            o.insert("selectedProviderId", Value::from(id.as_str()));
        }
        Value::Object(o)
    }
}

/// `OnboardingSnapshot`: state plus authoritative readiness.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OnboardingSnapshot {
    pub state: OnboardingState,
    pub profile_ready: bool,
    pub provider_ready: bool,
}

/// `shouldOpenOnboarding`: only incomplete setup opens automatically.
#[must_use]
pub fn should_open_onboarding(outcome: OnboardingOutcome) -> bool {
    outcome == OnboardingOutcome::Incomplete
}

/// `parseOnboardingState`: only the current bounded, non-secret contract.
#[must_use]
pub fn parse_onboarding_state(value: &Value) -> Option<OnboardingState> {
    let o = value.as_object()?;
    if o.get("version").and_then(Value::as_f64) != Some(f64::from(ONBOARDING_STATE_VERSION)) {
        return None;
    }
    let outcome = OnboardingOutcome::parse(o.get("outcome")?.as_str()?)?;
    let last_satisfied_step = SatisfiedStep::parse(o.get("lastSatisfiedStep")?.as_str()?)?;
    let selected_provider_id = match o.get("selectedProviderId") {
        None => None,
        Some(v) => {
            let id = v.as_str()?;
            let len = id.encode_utf16().count();
            if len == 0 || len > MAX_PROVIDER_ID {
                return None;
            }
            Some(id.to_owned())
        }
    };
    Some(OnboardingState { outcome, last_satisfied_step, selected_provider_id })
}

/// `onboardingStepIndex`: 0 profile, 1 provider, 2 finish.
#[must_use]
pub fn onboarding_step_index(snapshot: &OnboardingSnapshot) -> usize {
    if !snapshot.profile_ready {
        return 0;
    }
    if snapshot.state.last_satisfied_step == SatisfiedStep::Bots && snapshot.state.selected_provider_id.is_none() {
        return 2;
    }
    if !snapshot.provider_ready {
        return 1;
    }
    2
}

/// The provider fields onboarding readiness reads (`Provider` in `main/services/types.ts`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OnboardingProvider {
    pub id: String,
    pub models: Vec<String>,
    pub needs_key: bool,
    pub has_key: Option<bool>,
}

/// `OnboardingReadiness`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OnboardingReadiness {
    pub profile_ready: bool,
    pub provider_ready: bool,
    pub selected_provider_id: Option<String>,
}

/// `onboardingProviderReady`: a chat model and the provider class's credential.
#[must_use]
pub fn onboarding_provider_ready(provider: &OnboardingProvider) -> bool {
    !provider.models.is_empty() && (!provider.needs_key || provider.has_key == Some(true))
}

/// `onboardingEvidenceProvider`: structural auth alone is not first-run evidence.
#[must_use]
pub fn onboarding_evidence_provider<'p>(
    providers: &'p [OnboardingProvider],
    state: Option<&OnboardingState>,
) -> Option<&'p OnboardingProvider> {
    let state = state?;
    let satisfied =
        matches!(state.last_satisfied_step, SatisfiedStep::Provider | SatisfiedStep::Bots | SatisfiedStep::Tour);
    let selected = state.selected_provider_id.as_deref().filter(|id| !id.is_empty())?;
    if !satisfied {
        return None;
    }
    providers.iter().find(|p| p.id == selected && onboarding_provider_ready(p))
}

/// `legacyOnboardingEvidenceProvider`: one-time migration from the legacy model selection.
#[must_use]
pub fn legacy_onboarding_evidence_provider<'p>(
    providers: &'p [OnboardingProvider],
    last_provider_id: Option<&str>,
    last_model: Option<&str>,
) -> Option<&'p OnboardingProvider> {
    let provider_id = last_provider_id.filter(|s| !s.is_empty())?;
    let model = last_model.filter(|s| !s.is_empty())?;
    providers
        .iter()
        .find(|p| p.id == provider_id && p.models.iter().any(|m| m == model) && onboarding_provider_ready(p))
}

/// `legacyOnboardingOutcome`.
#[must_use]
pub fn legacy_onboarding_outcome(legacy_complete: bool, setup_ready: bool) -> OnboardingOutcome {
    if legacy_complete && setup_ready { OnboardingOutcome::Completed } else { OnboardingOutcome::Incomplete }
}

/// `onboardingProgressState`.
#[must_use]
pub fn onboarding_progress_state(outcome: OnboardingOutcome, ready: &OnboardingReadiness) -> OnboardingState {
    if outcome == OnboardingOutcome::Deferred {
        return OnboardingState {
            outcome,
            last_satisfied_step: if ready.profile_ready { SatisfiedStep::Profile } else { SatisfiedStep::None },
            selected_provider_id: None,
        };
    }
    let last_satisfied_step = if !ready.profile_ready {
        SatisfiedStep::None
    } else if ready.provider_ready {
        SatisfiedStep::Provider
    } else {
        SatisfiedStep::Profile
    };
    OnboardingState {
        outcome,
        last_satisfied_step,
        selected_provider_id: ready.selected_provider_id.clone().filter(|s| !s.is_empty()),
    }
}

/// `assertOnboardingCanComplete`'s error.
pub const ONBOARDING_INCOMPLETE_MESSAGE: &str = "Finish your profile and connect a usable model provider first.";

/// `assertOnboardingCanComplete`.
///
/// # Errors
/// [`ONBOARDING_INCOMPLETE_MESSAGE`] until profile and provider are ready.
pub fn assert_onboarding_can_complete(ready: &OnboardingReadiness) -> Result<(), &'static str> {
    if ready.profile_ready && ready.provider_ready { Ok(()) } else { Err(ONBOARDING_INCOMPLETE_MESSAGE) }
}

/// `reconcileOnboardingOutcome`: completed reopens when readiness is lost.
#[must_use]
pub fn reconcile_onboarding_outcome(outcome: OnboardingOutcome, ready: &OnboardingReadiness) -> OnboardingOutcome {
    if outcome == OnboardingOutcome::Completed && (!ready.profile_ready || !ready.provider_ready) {
        OnboardingOutcome::Incomplete
    } else {
        outcome
    }
}

/// A string key-value store (the renderer's `localStorage`; `rust-ui-state.json` in the port).
pub trait UiStateStorage {
    fn get_item(&self, key: &str) -> Option<String>;
    fn set_item(&mut self, key: &str, value: &str);
    fn remove_item(&mut self, key: &str);
}

/// `shouldShowOnboarding`: shown until the exact completion marker is set.
#[must_use]
pub fn should_show_onboarding(storage: &dyn UiStateStorage) -> bool {
    storage.get_item(ONBOARDING_COMPLETE_STORAGE_KEY).as_deref() != Some("true")
}

/// `markOnboardingComplete`.
pub fn mark_onboarding_complete(storage: &mut dyn UiStateStorage) {
    storage.set_item(ONBOARDING_COMPLETE_STORAGE_KEY, "true");
}

/// `clearLegacyOnboardingCompletion`: non-destructive re-entry.
pub fn clear_legacy_onboarding_completion(storage: &mut dyn UiStateStorage) {
    storage.remove_item(ONBOARDING_COMPLETE_STORAGE_KEY);
}
