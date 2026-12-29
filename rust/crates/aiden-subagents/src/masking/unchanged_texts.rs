//! Which texts the filters of helper text leave as they are.
//!
//! The history of helper runs is filtered whenever it is read and checked again at every save. A long
//! answer takes milliseconds each time, and there can be hundreds. What a filter leaves as it is
//! depends on nothing but the text, so it is read once.

use std::collections::HashSet;
use std::sync::{LazyLock, Mutex, PoisonError};

use sha2::{Digest as _, Sha256};

use crate::masking::main_filter::Surface;

/// Shorter texts are read as fast as they are looked up.
const MIN_BYTES: usize = 256;
/// More than the long texts of a full history, under each filter.
const MAX_TEXTS: usize = 8_192;

type Fingerprint = [u8; 32];

/// What was read lately, and what was read before that. The older half goes when the newer is full.
#[derive(Default)]
struct Unchanged {
    newer: HashSet<Fingerprint>,
    older: HashSet<Fingerprint>,
}

impl Unchanged {
    fn contains(&mut self, text: &Fingerprint) -> bool {
        if self.newer.contains(text) {
            return true;
        }
        let known = self.older.remove(text);
        if known {
            self.insert(*text);
        }
        known
    }

    fn insert(&mut self, text: Fingerprint) {
        if self.newer.len() >= MAX_TEXTS {
            self.older = std::mem::take(&mut self.newer);
        }
        self.newer.insert(text);
    }
}

/// Fingerprints only: a text itself is never kept.
static UNCHANGED: LazyLock<Mutex<Unchanged>> = LazyLock::new(Mutex::default);

/// The rules that read a text.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Rules {
    Main,
    Both,
}

fn fingerprint(text: &str, rules: Rules, surface: Surface) -> Fingerprint {
    let kind = [matches!(rules, Rules::Both), surface.saved, surface.hide_paths].map(u8::from);
    Sha256::new().chain_update(kind).chain_update(text).finalize().into()
}

/// What `filter` makes of `text`; `is_same` says whether that is the text itself. `None` when it is
/// known to be, without another look.
pub(crate) fn filter_once<T>(
    text: &str,
    rules: Rules,
    surface: Surface,
    filter: impl FnOnce() -> T,
    is_same: impl FnOnce(&T) -> bool,
) -> Option<T> {
    if text.len() < MIN_BYTES {
        return Some(filter());
    }
    let key = fingerprint(text, rules, surface);
    if UNCHANGED.lock().unwrap_or_else(PoisonError::into_inner).contains(&key) {
        return None;
    }
    let filtered = filter();
    if is_same(&filtered) {
        UNCHANGED.lock().unwrap_or_else(PoisonError::into_inner).insert(key);
    }
    Some(filtered)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAVED: Surface = Surface { saved: true, hide_paths: true };
    const REPORT: Surface = Surface { saved: false, hide_paths: true };

    /// How often the filter reads `text` when it is asked `times` times and answers `answer`.
    fn reads(text: &str, rules: Rules, surface: Surface, answer: &str, times: usize) -> usize {
        let mut reads = 0;
        for _ in 0..times {
            let filter = || {
                reads += 1;
                answer.to_owned()
            };
            let shown = filter_once(text, rules, surface, filter, |shown| shown == text);
            assert_eq!(shown.as_deref().unwrap_or(text), answer);
        }
        reads
    }

    // rust-only: main reads every text again.
    #[test]
    fn only_a_text_that_its_own_filter_left_as_it_is_is_not_read_again() {
        let text = "The remembered text of this test. ".repeat(20);
        assert_eq!(reads(&text, Rules::Main, SAVED, &text, 3), 1);
        assert_eq!(reads(&text, Rules::Both, SAVED, "[REDACTED]", 3), 3, "another filter, which changes it");
        assert_eq!(reads(&text, Rules::Main, REPORT, "[REDACTED]", 2), 2, "the same rules for another place");
        assert_eq!(reads(&format!("{text}."), Rules::Main, SAVED, "[REDACTED]", 2), 2, "another text");
    }

    #[test]
    fn the_oldest_half_goes_and_what_is_still_used_stays() {
        let mut unchanged = Unchanged::default();
        let text = |n: usize| fingerprint(&n.to_string(), Rules::Main, SAVED);
        for n in 0..MAX_TEXTS * 3 {
            unchanged.insert(text(n));
            assert!(unchanged.contains(&text(0)), "still used after {n}");
        }
        assert!(!unchanged.contains(&text(1)));
        assert!(unchanged.newer.len() + unchanged.older.len() <= MAX_TEXTS * 2);
    }
}
