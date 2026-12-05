//! Multi-select for a roving list (TS `renderer/lib/range-selection.ts`, `use-row-selection.ts`,
//! `bulk-delete.ts`). ⌘-click (Ctrl-click off macOS) adds or removes a row; Shift-click and
//! Shift+↑/↓ select a range from the anchor, and a second range from the same anchor replaces
//! the first, as in Finder; Escape clears. A bulk action runs one row at a time and stops at the
//! first failure, so the rows left untouched stay selected.

use std::collections::BTreeSet;

/// Where Shift ranges start and what they add to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Anchor {
    pub id: String,
    /// The selection when the anchor was set.
    pub base: Vec<String>,
}

/// TS `RangeSelection`: the chosen ids in the order they were chosen.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RangeSelection {
    pub ids: Vec<String>,
    pub anchor: Option<Anchor>,
}

/// TS `idsBetween`: the ids from `from` to `to` in `order`, both included, either direction.
pub fn ids_between(order: &[String], from: &str, to: &str) -> Vec<String> {
    let (Some(start), Some(end)) = (order.iter().position(|i| i == from), order.iter().position(|i| i == to)) else {
        return Vec::new();
    };
    order[start.min(end)..=start.max(end)].to_vec()
}

impl RangeSelection {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    pub fn len(&self) -> usize {
        self.ids.len()
    }

    pub fn contains(&self, id: &str) -> bool {
        self.ids.iter().any(|i| i == id)
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// TS `toggleSelection`: `id` added, or removed when chosen; it becomes the anchor.
    pub fn toggle(&mut self, id: &str) {
        if self.contains(id) {
            self.ids.retain(|i| i != id);
        } else {
            self.ids.push(id.to_owned());
        }
        self.anchor = Some(Anchor { id: id.to_owned(), base: self.ids.clone() });
    }

    /// TS `extendSelection`: the anchor's base plus every id between the anchor and `to`. With no
    /// anchor (or one no longer listed), `fallback_anchor` starts the range over the current ids.
    pub fn extend(&mut self, order: &[String], to: &str, fallback_anchor: Option<&str>) {
        let fallback = fallback_anchor.unwrap_or(to);
        let anchor = match &self.anchor {
            Some(a) if order.contains(&a.id) => a.clone(),
            _ => Anchor {
                id: if order.iter().any(|i| i == fallback) { fallback.to_owned() } else { to.to_owned() },
                base: self.ids.clone(),
            },
        };
        let kept: BTreeSet<&str> = anchor.base.iter().map(String::as_str).collect();
        let range: Vec<String> =
            ids_between(order, &anchor.id, to).into_iter().filter(|i| !kept.contains(i.as_str())).collect();
        let mut ids = anchor.base.clone();
        ids.extend(range);
        self.ids = ids;
        self.anchor = Some(anchor);
    }

    /// TS `retainSelection`: only the ids still listed. Returns whether anything changed.
    pub fn retain(&mut self, listed: &[String]) -> bool {
        let has = |id: &str| listed.iter().any(|l| l == id);
        let ids: Vec<String> = self.ids.iter().filter(|i| has(i)).cloned().collect();
        let anchor_listed = self.anchor.as_ref().is_none_or(|a| has(&a.id));
        if ids.len() == self.ids.len() && anchor_listed {
            return false;
        }
        if ids.is_empty() {
            self.clear();
            return true;
        }
        self.anchor = match (&self.anchor, anchor_listed) {
            (Some(a), true) => {
                Some(Anchor { id: a.id.clone(), base: a.base.iter().filter(|i| has(i)).cloned().collect() })
            }
            _ => None,
        };
        self.ids = ids;
        true
    }

    /// The selection bar's status text.
    pub fn count_label(&self) -> String {
        format!("{} selected", self.ids.len())
    }
}

/// TS `BulkResult`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BulkResult {
    /// The ids the call succeeded for, in order.
    pub done: Vec<String>,
    /// The failure that stopped the run.
    pub error: Option<String>,
}

/// TS `runInOrder`: `act` on each id in turn, stopping at the first failure.
pub fn run_in_order(ids: &[String], mut act: impl FnMut(&str) -> Result<(), String>) -> BulkResult {
    let mut done = Vec::new();
    for id in ids {
        if let Err(error) = act(id) {
            return BulkResult { done, error: Some(error) };
        }
        done.push(id.clone());
    }
    BulkResult { done, error: None }
}

/// TS `bulkFailureMessage`: "Deleted 2 of 5; <reason>".
pub fn bulk_failure_message(verb: &str, result: &BulkResult, total: usize, reason: &str) -> String {
    format!("{verb} {} of {total}; {reason}", result.done.len())
}
