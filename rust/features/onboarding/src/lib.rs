//! Onboarding overlay, steps, post-onboarding Get started strip and the guided chooser host;
//! `OnboardingHost`.
//!
//! Tier 2 Rune feature crate (docs/plans/rust-rune-port/settings.md §4): the 3-step first-run
//! overlay of `onboarding-flow.tsx` (Identity & Theme → Connect AI → Project & Safety), its state
//! machine ([`machine`]), the local-provider helpers of `onboarding-provider.ts` ([`provider`]),
//! the post-onboarding `Get started` strip & Capability Studio dialog ([`get_started`]), and the
//! usage-data row. The guided provider chooser is drawn by the providers feature and mounted
//! through [`OnboardingHost::provider_chooser`], so no feature depends on another.

#![forbid(unsafe_code)]

pub mod art;
pub mod bots_step;
pub mod fake;
pub mod gallery;
pub mod get_started;
pub mod host;
pub mod machine;
pub mod provider;
pub mod view;
mod view_provider;

pub use host::{
    BotAccessDisclosure, ChooserView, Connected, InlineAuthEvent, InlineAuthOption, InlineAuthQuestion,
    InlineBuiltinAuth, LocalServerModels, OnboardingEndpointDiscovery, OnboardingHost, OnboardingUi,
    OnboardingWorkspaceSummary, PendingOnboardingRequest, ProvidersState, StarterWorkspaceApprovalPatch,
    StarterWorkspaceSafetyChoice, UsageDataView, ValidatedHostedKey,
};
pub use machine::Step;
pub use provider::OnboardingProviderChoice;
pub use view::view;

/// The palette, type scale and motion one view renders with.
#[derive(Clone, Copy, Debug)]
pub struct Look {
    pub p: aiden_ui::Pal,
    pub t: aiden_ui::Type,
    pub m: aiden_ui::Motion,
}

impl Look {
    /// The fallback look for a scheme at the default 14 pt UI size (tests and goldens).
    pub fn fallback(dark: bool) -> Self {
        let scheme = if dark { aiden_theme::Scheme::Dark } else { aiden_theme::Scheme::Light };
        Self { p: aiden_ui::Pal::fallback(scheme), t: aiden_ui::Type::at(14.0, 12.0), m: aiden_ui::Motion::new(true) }
    }

    /// The look of an applied appearance.
    pub fn applied(applied: &aiden_theme::AppliedAppearance, reduced_motion: bool) -> Self {
        Self {
            p: aiden_ui::Pal::new(applied),
            t: aiden_ui::Type::of(applied),
            m: aiden_ui::Motion::new(reduced_motion),
        }
    }
}
