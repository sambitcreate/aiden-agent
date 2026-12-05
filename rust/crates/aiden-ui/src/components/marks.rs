//! `ProviderIcon`, `AidenIcon`, `MemoryCardIcon`.

use rune::{El, icon};

use crate::pal::Pal;

/// A provider's logo at `size`: multicolour logos keep their colours, monochrome ones take the ink.
pub fn provider_icon(slug: &str, size: f32, p: &Pal) -> Option<El> {
    let logo = aiden_icons::provider_logo(slug)?;
    let e = icon(&logo.icon, size);
    Some(if logo.multicolor { e } else { e.color(p.text) })
}

/// The Aiden mark.
pub fn aiden_icon(size: f32, p: &Pal) -> El {
    icon(&aiden_icons::marks::AIDEN, size).color(p.text)
}

/// The memory-card glyph.
pub fn memory_card_icon(size: f32, p: &Pal) -> El {
    icon(&aiden_icons::marks::MEMORY_CARD, size).color(p.text)
}
