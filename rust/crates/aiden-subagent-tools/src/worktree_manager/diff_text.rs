//! How much of a helper worktree's diff is read before it is masked and shown.

use super::MAX_SUBAGENT_WORKTREE_DIFF_CHARS;

/// The most bytes of one diff line that are shown. The filter behind it takes quadratic time on a line, and
/// a minified file is one line.
const MAX_DIFF_LINE_BYTES: usize = 2 * 1024;

/// The part of a diff that can be shown, with its long lines cut, and whether anything is missing. The
/// filter would otherwise read megabytes to show the first [`MAX_SUBAGENT_WORKTREE_DIFF_CHARS`].
pub(super) fn shorten_diff(raw: &str) -> (String, bool) {
    let (mut out, mut shortened) = (String::new(), false);
    for line in raw.split_inclusive('\n') {
        if out.len() > 4 * MAX_SUBAGENT_WORKTREE_DIFF_CHARS {
            return (out, true);
        }
        if line.len() <= MAX_DIFF_LINE_BYTES {
            out.push_str(line);
            continue;
        }
        // Between two words, so that no half of a credential is left.
        let head = &line[..line.floor_char_boundary(MAX_DIFF_LINE_BYTES)];
        let end = head.rfind([' ', '\t', ',', ';']).unwrap_or(line.floor_char_boundary(1));
        out.push_str(&head[..end]);
        out.push_str(" ... [line shortened]\n");
        shortened = true;
    }
    (out, shortened)
}
