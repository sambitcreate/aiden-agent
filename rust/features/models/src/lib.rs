//! Model trigger, popover list view, detail card and thinking control; `ModelsHost`.
//!
//! Tier 2 Rune feature crate (docs/plans/rust-rune-port/providers.md §2–§3.7): the composer's
//! `AgentModelPopover` (trigger, Agent Slider view, Other models list), the Bot `ModelPicker`,
//! the shared `ModelListPanel` with its detail card, and `ThinkingControl`. State lives in the
//! host (`ModelsHost::models_ui`); views are `fn(&H) -> El`.

#![forbid(unsafe_code)]

pub mod fake;
pub mod feature;
pub mod format;
pub mod host;
pub mod list;
pub mod popover;
pub mod slider;
pub mod slider_settings;
pub mod text_match;
pub mod thinking;

pub use host::{ModelSelection, ModelsHost, ModelsUi, PickerUi, PopoverUi, PopoverView};

/// The palette, type scale and motion one view renders with.
#[derive(Clone, Copy, Debug)]
pub struct Look {
    pub p: aiden_ui::Pal,
    pub t: aiden_ui::Type,
    pub m: aiden_ui::Motion,
}

impl Look {
    /// The fallback look for a scheme (tests and goldens).
    pub fn fallback(dark: bool) -> Self {
        let scheme = if dark { aiden_theme::Scheme::Dark } else { aiden_theme::Scheme::Light };
        Self { p: aiden_ui::Pal::fallback(scheme), t: aiden_ui::Type::at(14.0, 12.0), m: aiden_ui::Motion::new(true) }
    }
}
