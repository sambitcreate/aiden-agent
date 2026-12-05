//! Focus that stays in a list when its focused row leaves (TS `renderer/lib/focus-recovery.ts`):
//! focus goes to the row that took its place (the next one), or the previous one when it was
//! last, or the list's Tab stop, or the list itself. Focus something else took on purpose stays.
//!
//! The DOM version watches mutations; here the host tells [`FocusRecovery`] when focus enters a
//! row or leaves the list and when the rows change, and moves focus to what it answers.

use std::collections::BTreeSet;

/// TS `focusAfterRemoval`: the first row after the last removed one that is still `available`,
/// else the nearest one before the first removed one, else `None`.
pub fn focus_after_removal<'a>(
    before: &'a [String],
    removed: &BTreeSet<&str>,
    available: impl Fn(&str) -> bool,
) -> Option<&'a str> {
    let indexes: Vec<usize> =
        before.iter().enumerate().filter(|(_, r)| removed.contains(r.as_str())).map(|(i, _)| i).collect();
    let (first, last) = (*indexes.first()?, *indexes.last()?);
    let keep = |r: &&String| !removed.contains(r.as_str()) && available(r);
    before[last + 1..].iter().find(keep).or_else(|| before[..first].iter().rev().find(keep)).map(String::as_str)
}

/// Where focus goes after the focused row left.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Recovery {
    /// A row (its key).
    Row(String),
    /// The list itself, focusable until it loses focus.
    Container,
}

/// TS `watchFocusRecovery`'s state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FocusRecovery {
    holder: Option<String>,
    snapshot: Vec<String>,
    container_focusable: bool,
}

impl FocusRecovery {
    pub fn new() -> Self {
        Self::default()
    }

    /// A row (or a row's own button, mapped to its row) took focus; `rows` is the list now.
    pub fn focus_in(&mut self, row: &str, rows: &[String]) {
        self.holder = Some(row.to_owned());
        self.snapshot = rows.to_vec();
    }

    /// Focus moved outside the list on purpose. A row that left reports a blur too, so only a
    /// holder that is still listed lets go.
    pub fn focus_left(&mut self, rows: &[String]) {
        if self.holder.as_ref().is_some_and(|h| rows.contains(h)) {
            self.holder = None;
        }
        self.container_focusable = false;
    }

    /// The container may take focus (`tabindex="-1"`): only after recovery fell back to it, until
    /// it loses focus.
    pub fn container_focusable(&self) -> bool {
        self.container_focusable
    }

    /// The rows changed. `focus_lost` says whether nothing holds focus now (the holder went with
    /// its row); `tab_stop` is the list's current stop. Returns where focus goes, if anywhere.
    pub fn rows_changed(&mut self, rows: &[String], focus_lost: bool, tab_stop: Option<&str>) -> Option<Recovery> {
        let holder = self.holder.clone()?;
        if rows.contains(&holder) {
            self.snapshot = rows.to_vec();
            return None;
        }
        self.holder = None;
        if !focus_lost {
            return None;
        }
        let removed: BTreeSet<&str> = [holder.as_str()].into_iter().collect();
        let next = focus_after_removal(&self.snapshot, &removed, |r| rows.iter().any(|x| x == r))
            .map(str::to_owned)
            .or_else(|| tab_stop.map(str::to_owned));
        Some(match next {
            Some(row) => {
                self.holder = Some(row.clone());
                self.snapshot = rows.to_vec();
                Recovery::Row(row)
            }
            None => {
                self.container_focusable = true;
                Recovery::Container
            }
        })
    }
}
