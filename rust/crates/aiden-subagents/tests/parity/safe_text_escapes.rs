//! Text that only starts like a JavaScript escape. Rust only: main reads UTF-16 units, where no cut can fall inside a letter.

use aiden_subagents::safe_text::{sanitize_subagent_snapshot_text, sanitize_subagent_text};

/// rust-only: byte slices of the port
#[test]
fn an_escape_cut_short_by_a_letter_outside_ascii_is_ordinary_text() {
    for text in [r"C:\xé", r"C:\x4é files", r"C:\uécole", r"C:\u00é1", r"C:\u12日本", r"\x1日", r"\u{é}"] {
        assert_eq!(sanitize_subagent_text(text), text);
        let _ = sanitize_subagent_snapshot_text(text);
    }
}
