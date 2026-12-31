//! Brand logomarks for connector cards, configured connector rows and Bot suggestions
//! (`renderer/components/settings/mcp-preset-icons.tsx`). The marks themselves are in
//! [`aiden_icons::connectors`], which the Bots pages draw from too.

pub use aiden_icons::connectors::*;
use rune::{El, el, text};

use crate::Look;

/// Renders the decorative icon element for a connector card or configured connector row.
pub fn mcp_preset_icon(preset_id: &str, name: &str, size: f32, look: &Look) -> El {
    let p = &look.p;
    let t = &look.t;
    match connector_icon(preset_id) {
        Some(glyph) => el()
            .w(size)
            .h(size)
            .items_center()
            .justify_center()
            .child(rune::icon(glyph, size).color(p.text).a11y_hidden()),
        None => {
            // The letter takes the size of the tile around it (`text-heading1` on the 64 tiles,
            // `text-large-strong` on a directory card).
            let font = if size >= 32.0 {
                t.heading1
            } else if size >= 24.0 {
                t.large_plain
            } else {
                t.small_strong
            };
            el().w(size)
                .h(size)
                .items_center()
                .justify_center()
                .child(text(plugin_icon_initial(name)).font(font).color(p.text))
        }
    }
}
