//! Appearance types, presets, normalize, strict parse, the 69-token resolver, sRGB mixes, statics
//! and intent: the headless half of Aiden's design system (docs/plans/rust-rune-port/design.md 3.2).
//!
//! No Rune dependency, so the server and Remote API layer can parse and validate appearance
//! payloads, and these tests run on any runner without a GPU. Static tokens are generated from
//! the TS sources into [`generated`] (`cargo xtask parity fixtures design`), never retyped.

#![forbid(unsafe_code)]

pub mod apply;
pub mod color;
pub mod config;
pub mod font_metrics;
#[rustfmt::skip]
pub mod generated;
pub mod intent;
pub mod mixes;
pub mod normalize;
pub mod pill_appearance;
pub mod resolve;
pub mod safety;
pub mod statics;
pub mod tokens;

pub use apply::{AppliedAppearance, SystemAppearance, apply, effective_scheme, prefers_reduced_motion, reduce_motion};
pub use color::{contrast_ratio, is_hex_color};
pub use config::{
    AppearanceConfig, AppearanceMode, BusySend, ChatViewStyle, ChatWidth, CodeFont, CollapseTiming, DiffMarkers,
    DockIcon, InlineVisuals, LinuxTitleBar, PresetId, ReduceMotionPref, Scheme, ThemeSelection, ThemeVariant, UiFont,
    WorkDetails, WorkspacePathFormat, preserve_unknown_appearance_fields, preset_variant,
};
pub use generated::PRESETS;
pub use normalize::{
    AppearanceError, normalize, normalize_config, parse_strict, parse_theme_variant_json, serialize_theme_variant,
};
pub use resolve::{RESOLVED_TOKEN_COUNT, ResolvedTokens, code_font_stack, resolve_theme_tokens, ui_font_stack};
pub use safety::theme_variant_safety_issues;
pub use tokens::{Palette, Preset, Rgba, ShadowSpec};
