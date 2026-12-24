//! What both greps share: their limits, the files and folders still to search, and what a search that
//! stopped early says about them.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::subagent_coding::relative_posix;

/// Directory entries one search may look at.
pub(crate) const MAX_SEARCH_ENTRIES: usize = 50_000;
/// Hits one search returns.
pub(crate) const MAX_GREP_MATCHES: usize = 200;
/// Bytes read over a whole search; only one file is held in memory at a time.
pub(crate) const MAX_GREP_BYTES: usize = 256 * 1024 * 1024;
/// Larger files are skipped, and the result says so.
pub(crate) const MAX_GREP_FILE_BYTES: usize = 2 * 1024 * 1024;

/// `GREP_PATH_PARAMETER`.
pub(crate) const GREP_PATH_DESCRIPTION: &str = "Folder or file to limit the search to (default root).";

const MAX_UNSEARCHED_NAMES: usize = 8;

/// `PendingGrepItem`: one path a search has not finished.
pub(crate) struct PendingItem {
    pub(crate) full: PathBuf,
    pub(crate) is_file: bool,
}

/// `isBinarySample`.
pub(crate) fn is_binary_sample(bytes: &[u8]) -> bool {
    bytes[..bytes.len().min(8_192)].contains(&0)
}

/// The lines of one file. A final newline ends the last line; it does not start another.
pub(crate) fn searched_lines(text: &str) -> impl Iterator<Item = &str> {
    text.split_terminator('\n')
}

/// `stopped`: part of the tree was never looked at, so finding nothing proves nothing.
pub(crate) fn no_matches(stopped: bool) -> &'static str {
    if stopped { "[no matches in the part searched]" } else { "[no matches]" }
}

/// `describeUnsearched`: names what a stopped search did not finish, so the next one can go there.
pub(crate) fn describe_unsearched(root: &Path, start: &Path, pending: &[PendingItem]) -> String {
    let relative = |path: &Path| relative_posix(root, path);
    let mut places = BTreeSet::new();
    for item in pending.iter().filter(|item| item.full != start) {
        let folder = if item.is_file { item.full.parent().unwrap_or(&item.full) } else { &item.full };
        // Naming the folder just searched would not narrow the next search.
        let place = if folder == start { relative(&item.full) } else { format!("{}/", relative(folder)) };
        places.insert((place.split('/').count(), place));
    }
    if places.is_empty() {
        return "… [set path to a subdirectory to search the rest]".to_owned();
    }
    let more = places.len().saturating_sub(MAX_UNSEARCHED_NAMES);
    let more = if more > 0 { format!(" and {more} more") } else { String::new() };
    let named = places.into_iter().take(MAX_UNSEARCHED_NAMES).map(|(_, place)| place).collect::<Vec<_>>().join(", ");
    format!("… [not fully searched: {named}{more}; set path to search one]")
}
