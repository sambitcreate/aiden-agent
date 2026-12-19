//! Onboarding overlay, steps and the guided chooser host; `OnboardingHost`.
//!
//! Tier 2 Rune feature crate (docs/plans/rust-rune-port/settings.md §4): the first-run overlay of
//! `onboarding-flow.tsx` (Your name → Connect AI → Finish setup), its state machine
//! ([`machine`]), the local-provider helpers of `onboarding-provider.ts` ([`provider`]) and the
//! usage-data row. The guided provider chooser is drawn by the providers feature and mounted
//! through [`OnboardingHost::provider_chooser`], so no feature depends on another. The feature
//! gallery, the first-Bot step and the provider editor are v0.2.

#![forbid(unsafe_code)]

pub mod art;
pub mod bots_step;
pub mod fake;
pub mod gallery;
pub mod host;
pub mod machine;
pub mod provider;
pub mod view;

pub use host::{ChooserView, Connected, OnboardingHost, OnboardingUi, ProvidersState, UsageDataView};
pub use machine::Step;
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
