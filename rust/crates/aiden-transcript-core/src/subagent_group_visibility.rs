//! Which transcript subagent cards are on screen right now (`renderer/lib/subagent-group-visibility.ts`).
//! The composer pill reads this so it shows only while a batch's card has scrolled out of view:
//! one indicator at a time, never the card and the pill together.
//!
//! Rune has no `IntersectionObserver`; the transcript card's `on_visible`/`on_screen_layout`
//! reports stand in for the observer's entries, and the observer "generation" stands in for the
//! rebuilt observer (a new generation re-watches every registered card with the new root margin).

use indexmap::{IndexMap, IndexSet};

/// The shared observer state: registered cards, their group keys, and the composer inset.
#[derive(Debug, Clone, Default)]
pub struct SubagentGroupVisibility {
    /// On-screen card elements per group key (a generation id).
    visible_elements_by_group: IndexMap<String, IndexSet<String>>,
    /// Registered card element -> group key (`groupByElement`).
    group_by_element: IndexMap<String, String>,
    /// Elements the current observer watches.
    observed: IndexSet<String>,
    /// How much of the window's bottom the composer covers.
    bottom_inset: f32,
    /// Bumped every time the observer is rebuilt (`new IntersectionObserver`).
    observer_generation: u64,
    /// Whether an observer exists yet (`sharedObserver` created lazily).
    observer_live: bool,
    /// Bumped on every change listeners must see (`emit`).
    version: u64,
}

impl SubagentGroupVisibility {
    fn shared_observer(&mut self) {
        if !self.observer_live {
            self.observer_live = true;
            self.observer_generation += 1;
        }
    }

    fn set_visible(&mut self, element: &str, visible: bool) {
        let Some(group_key) = self.group_by_element.get(element).cloned() else { return };
        let mut shown = self.visible_elements_by_group.get(&group_key).cloned().unwrap_or_default();
        if shown.contains(element) == visible {
            return;
        }
        if visible {
            shown.insert(element.to_owned());
        } else {
            shown.shift_remove(element);
        }
        if shown.is_empty() {
            self.visible_elements_by_group.shift_remove(&group_key);
        } else {
            self.visible_elements_by_group.insert(group_key, shown);
        }
        self.version += 1;
    }

    /// `setSubagentGroupBottomInset`: small drift (< 8 px) is ignored; a real change rebuilds the
    /// observer around every card. Returns whether the observer was rebuilt.
    pub fn set_bottom_inset(&mut self, px: f32) -> bool {
        let next = px.max(0.0);
        if (next - self.bottom_inset).abs() < 8.0 {
            return false;
        }
        self.bottom_inset = next;
        if !self.observer_live {
            return false;
        }
        self.observed.clear();
        self.observer_live = false;
        self.shared_observer();
        let elements: Vec<String> = self.group_by_element.keys().cloned().collect();
        self.observed.extend(elements);
        true
    }

    /// The current observer's root margin (`0px 0px -<inset>px 0px`).
    pub fn root_margin(&self) -> String {
        format!("0px 0px {}px 0px", -(self.bottom_inset.round() as i64))
    }

    pub fn bottom_inset(&self) -> f32 {
        self.bottom_inset
    }

    pub fn observer_generation(&self) -> u64 {
        self.observer_generation
    }

    pub fn is_observed(&self, element: &str) -> bool {
        self.observed.contains(element)
    }

    pub fn observed_count(&self) -> usize {
        self.observed.len()
    }

    /// Change counter for subscribers (`useSyncExternalStore` re-render trigger).
    pub fn version(&self) -> u64 {
        self.version
    }

    /// `observeSubagentGroup`: tracks one card element for its group. An empty group key is not
    /// tracked. Call [`Self::unobserve`] as the cleanup.
    pub fn observe(&mut self, element: &str, group_key: &str) {
        if group_key.is_empty() {
            return;
        }
        self.shared_observer();
        self.group_by_element.insert(element.to_owned(), group_key.to_owned());
        self.observed.insert(element.to_owned());
    }

    /// Every card element the current observer watches, with its group key.
    pub fn observed_elements(&self) -> impl Iterator<Item = (&str, &str)> {
        self.observed.iter().filter_map(|e| self.group_by_element.get(e).map(|g| (e.as_str(), g.as_str())))
    }

    /// The cleanup `observeSubagentGroup` returns: unobserved from the CURRENT observer.
    pub fn unobserve(&mut self, element: &str) {
        self.observed.shift_remove(element);
        self.set_visible(element, false);
        self.group_by_element.shift_remove(element);
    }

    /// The observer callback: these elements are on (`true`) or off screen. Elements the current
    /// observer does not watch are ignored.
    pub fn report(&mut self, changes: &[(&str, bool)]) {
        for (element, visible) in changes {
            if self.observed.contains(*element) {
                self.set_visible(element, *visible);
            }
        }
    }

    /// `isAnySubagentGroupOnScreen`.
    pub fn is_any_on_screen<'a>(&self, group_keys: impl IntoIterator<Item = &'a str>) -> bool {
        group_keys.into_iter().any(|key| self.visible_elements_by_group.contains_key(key))
    }

    /// `onScreenSubagentGroupElement`: the first on-screen card of these groups.
    pub fn on_screen_element<'a>(&self, group_keys: impl IntoIterator<Item = &'a str>) -> Option<&str> {
        group_keys
            .into_iter()
            .find_map(|key| self.visible_elements_by_group.get(key).and_then(|set| set.first()).map(String::as_str))
    }

    /// Groups that have at least one card on screen.
    pub fn on_screen_groups(&self) -> impl Iterator<Item = &str> {
        self.visible_elements_by_group.keys().map(String::as_str)
    }
}

/// `useSubagentGroupOnScreen`: a subscriber's cached answer, re-computed when the store's
/// version or the watched keys change.
#[derive(Debug, Clone, Default)]
pub struct SubagentGroupOnScreenHook {
    keys: Vec<String>,
    seen_version: Option<u64>,
    value: bool,
    renders: u64,
}

impl SubagentGroupOnScreenHook {
    /// Re-reads the snapshot; returns the current value. Counts a render when the answer changes.
    pub fn read(&mut self, store: &SubagentGroupVisibility, keys: &[&str]) -> bool {
        let keys_changed = self.keys.iter().map(String::as_str).ne(keys.iter().copied());
        if keys_changed || self.seen_version != Some(store.version()) {
            self.keys = keys.iter().map(|k| (*k).to_owned()).collect();
            self.seen_version = Some(store.version());
            let next = store.is_any_on_screen(keys.iter().copied());
            if next != self.value || self.renders == 0 {
                self.renders += 1;
            }
            self.value = next;
        }
        self.value
    }
}
