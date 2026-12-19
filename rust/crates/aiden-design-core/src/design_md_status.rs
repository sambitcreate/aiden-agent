//! Fixed words for each `DESIGN.md` reader status (`renderer/shared/design-canvas/design-md-status.ts`).

/// The most bytes of `DESIGN.md` that are read and linted (spec R3).
pub const DESIGN_MD_MAX_BYTES: usize = 65_536;

/// Fixed words for each status that carries no findings.
pub const STATUS_WORDS: [(&str, &str); 8] = [
    ("missing", "There's no DESIGN.md for this app yet. design_system with action draft can start one."),
    ("invalid", "That DESIGN.md can't be used: it's outside the workspace or its path isn't safe."),
    ("too-large", "This DESIGN.md is over 64 KiB, so it isn't checked."),
    ("unreadable", "This DESIGN.md can't be read."),
    ("timed-out", "Checking this DESIGN.md took too long."),
    ("lint-failed", "The DESIGN.md linter failed on this file."),
    ("linter-unavailable", "The DESIGN.md linter isn't available right now."),
    ("busy", "The DESIGN.md linter is busy. Try again in a moment."),
];

/// The words for `status`, or `None` for `ok` and for a status this build doesn't know.
pub fn design_md_status_words(status: &str) -> Option<&'static str> {
    STATUS_WORDS.iter().find(|(k, _)| *k == status).map(|(_, v)| *v)
}
