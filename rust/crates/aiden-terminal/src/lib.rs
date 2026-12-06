#![forbid(unsafe_code)]
//! Workspace terminal emulator core (`integrations.md` §1.3, §3.3):
//! pure safe Rust VT parser + screen grid + scrollback + DEC 2026 synchronized output +
//! mouse tracking + selection + links + find + OSC 133 marks + cursor blink +
//! context attachment formatting + bounded history + local PTY sessions.

pub mod context;
pub mod find;
pub mod history;
pub mod links;
pub mod marks;
pub mod pty;
pub mod vt;

pub use context::{
    MAX_TERMINAL_CONTEXT_CHARACTERS, TERMINAL_CONTEXT_UNAVAILABLE, TerminalContextSelection, terminal_context_filename,
    terminal_context_text,
};
pub use find::{FindMatch, TerminalFindState, find_matches_in_screen};
pub use history::{
    HistoryLog, MAX_HISTORY_CHARS, MAX_HISTORY_LINES, SanitizedChunk, TerminalHistoryStore, append_history,
    cap_history, history_file_path, incomplete_utf8_tail, read_history, sanitize_terminal_history_chunk,
};
pub use links::{
    TerminalLinkKind, TerminalLinkMatch, TerminalLinkRange, TerminalLinkWithRange, extract_terminal_links,
    is_terminal_link_activatable, is_terminal_link_pointer_gesture, is_terminal_url, terminal_link_at_position,
    terminal_link_at_viewport_position,
};
pub use marks::{PromptMark, PromptMarkKind, parse_osc_133};
pub use pty::{
    FOREGROUND_POLL_MS, LocalPty, PtyEvent, PtySpec, TerminalPhase, default_shell_candidates, foreground_command_name,
    parse_foreground_command_from_ps, parse_pty_device, resolve_shell,
};
pub use vt::{
    CURSOR_BLINK_MS, Cell, CellColor, CellPoint, CellStyle, MAX_COLS, MAX_ROWS, MAX_SCROLLBACK_LINES, MIN_COLS,
    MIN_ROWS, SYNCHRONIZED_OUTPUT_TIMEOUT_MS, ScreenLine, SelectionRange, VtScreen, WIDE_CONTINUATION, char_width,
    should_blink_terminal_cursor,
};
