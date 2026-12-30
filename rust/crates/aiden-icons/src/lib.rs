//! Lucide glyphs generated offline from `lucide-react` 0.542.0, the Aiden mark, provider logos
//! and the marks of connectors.
//!
//! Every glyph is a `rune::Icon` static; `rust/tools/ts-fixtures/design/icons.mjs` regenerates
//! [`lucide`] and [`marks`] from the installed packages and renderer assets (no network).

#![forbid(unsafe_code)]

pub mod connectors;
#[rustfmt::skip]
pub mod lucide;
#[rustfmt::skip]
pub mod marks;

pub use marks::{AIDEN, IMAGE_MODEL_LOGOS, Logo, MEMORY_CARD, PROVIDER_LOGOS};
pub use rune::Icon;

/// Lucide's `Quote`. The renderer imports it since v0.75.0, so the next run of `icons.mjs` against
/// that renderer writes it into [`lucide`].
pub static QUOTE: Icon = Icon {
    name: "quote",
    view: 24.0,
    body: r#"<g fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M16 3a2 2 0 0 0-2 2v6a2 2 0 0 0 2 2 1 1 0 0 1 1 1v1a2 2 0 0 1-2 2 1 1 0 0 0-1 1v2a1 1 0 0 0 1 1 6 6 0 0 0 6-6V5a2 2 0 0 0-2-2z"/><path d="M5 3a2 2 0 0 0-2 2v6a2 2 0 0 0 2 2 1 1 0 0 1 1 1v1a2 2 0 0 1-2 2 1 1 0 0 0-1 1v2a1 1 0 0 0 1 1 6 6 0 0 0 6-6V5a2 2 0 0 0-2-2z"/></g>"#,
};

/// The glyph a React component name (`Check`, `ChevronDown`, alias `AlertTriangle`) draws.
pub fn by_component(name: &str) -> Option<&'static Icon> {
    lucide::BY_COMPONENT
        .binary_search_by(|(component, _)| (*component).cmp(name))
        .ok()
        .map(|i| lucide::BY_COMPONENT[i].1)
}

/// The glyph with a Lucide file name (`chevron-down`).
pub fn by_name(name: &str) -> Option<&'static Icon> {
    lucide::ALL.binary_search_by(|icon| icon.name.cmp(name)).ok().map(|i| lucide::ALL[i])
}

/// The provider logo for a `ProviderIconSlug`.
pub fn provider_logo(slug: &str) -> Option<&'static Logo> {
    PROVIDER_LOGOS.iter().find(|logo| logo.slug == slug)
}

/// The image-model maker logo for a slug.
pub fn image_model_logo(slug: &str) -> Option<&'static Logo> {
    IMAGE_MODEL_LOGOS.iter().find(|logo| logo.slug == slug)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ideogram_logo_uses_current_brand_symbol() {
        let logo = image_model_logo("ideogram").expect("ideogram logo present");
        assert_eq!(logo.icon.view_box(), Some([0.0, 0.0, 478.92, 438.63]));
        assert!(logo.icon.body.contains("M188.18,219.32"));
    }
}
