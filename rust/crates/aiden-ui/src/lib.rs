//! Design-system foundation: `Pal`, `Type`, `Motion`, shapes, focus, layers, presence, focus return,
//! input modality and the v0.1 component catalog (docs/plans/rust-rune-port/design.md 3.3).
//!
//! Behaviour that React spreads over hooks and DOM listeners is ported to plain state machines
//! ([`layers`], [`presence`], [`focus_return`], [`tooltip`], [`info_hint`], [`toast`],
//! [`modality`]) that tests drive without a GPU; [`components`] draws them with Rune and the
//! applied tokens.

#![forbid(unsafe_code)]

pub mod activity_mark;
pub mod bg_drop;
pub mod components;
pub mod dialog_enter;
pub mod focus;
pub mod focus_return;
pub mod image_budget;
pub mod info_hint;
pub mod layers;
pub mod live_guard;
pub mod modality;
pub mod motion;
pub mod pal;
pub mod platform;
pub mod presence;
pub mod scroll_into_view;
pub mod shape;
pub mod space;
pub mod toast;
pub mod tooltip;
pub mod typeahead;
pub mod typed_text;
pub mod typo;

pub use focus::FocusExt;
pub use motion::Motion;
pub use pal::Pal;
pub use shape::ShapeExt;
pub use typo::Type;
