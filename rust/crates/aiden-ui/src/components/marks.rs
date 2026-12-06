//! `ProviderIcon`, `AidenIcon`, `MemoryCardIcon`.

use rune::{El, el, icon};

use crate::pal::Pal;

/// A provider's logo at `size`: multicolour logos keep their colours, monochrome ones take the ink.
pub fn provider_icon(slug: &str, size: f32, p: &Pal) -> Option<El> {
    let logo = aiden_icons::provider_logo(slug)?;
    let e = icon(&logo.icon, size);
    Some(if logo.multicolor { e } else { e.color(p.text) })
}

/// Custom provider artwork (`ProviderIcon` with `artwork`): keeps its original RGBA pixels instead
/// of becoming a monochrome mask (`data-provider-icon="custom"`).
pub fn custom_provider_artwork(pixels: &rune::Pixels, size: f32) -> El {
    el().key("provider-icon-custom").size(size, size).pixels(pixels).a11y_hidden()
}

/// The Aiden mark.
pub fn aiden_icon(size: f32, p: &Pal) -> El {
    icon(&aiden_icons::marks::AIDEN, size).color(p.text)
}

/// The memory-card glyph.
pub fn memory_card_icon(size: f32, p: &Pal) -> El {
    icon(&aiden_icons::marks::MEMORY_CARD, size).color(p.text)
}
