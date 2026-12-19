//! UI-free logic behind Create Images (`renderer/images/*-core.ts`).

pub mod editor;
pub mod flow_adapter;
pub mod gallery;
pub mod library;
pub mod node_dimensions;
pub mod run_view;
pub mod session;
pub mod viewer;

/// The first `max` UTF-16 units of `text`, as `String.prototype.slice` counts them, never splitting
/// a character.
pub(crate) fn utf16_prefix(text: &str, max: usize) -> &str {
    let mut units = 0;
    for (index, character) in text.char_indices() {
        units += character.len_utf16();
        if units > max {
            return &text[..index];
        }
    }
    text
}
