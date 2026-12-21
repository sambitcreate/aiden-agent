//! A list that takes one Tab stop (TS `renderer/lib/roving-rows.ts`): ↑ ↓ move between its rows,
//! Home and End jump to the ends, → and ← open and close a folder row (swapped right to left), ←
//! on a row inside a folder goes back to the folder, and typing a title's first letters moves to
//! it (a 500 ms typeahead) once the person moves through the list by keyboard. After a click,
//! typed letters stay with the message box.
//!
//! The DOM version reads rows from markup; here the view describes them as [`RovingItem`]s each
//! build, and [`RovingState`] keeps what the hook kept in closures: the preferred stop, how the
//! person arrived, and the typeahead query.

use rune::{Key, KeyEvent};

/// How long a typeahead query lasts after its last letter.
pub const TYPEAHEAD_TIMEOUT_MS: f64 = 500.0;

/// One row keys can move to (`data-roving-item`), in screen order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RovingItem {
    /// The row button's element key.
    pub key: String,
    /// What a person types to find it: its visible text without hidden parts (shortcut hints).
    pub label: String,
    /// `aria-current="page"`.
    pub current: bool,
    /// `aria-expanded` of a folder row.
    pub expanded: Option<bool>,
    /// The key of the folder row whose group holds this row (`data-roving-group`).
    pub folder: Option<String>,
}

impl RovingItem {
    pub fn new(key: impl Into<String>, label: impl Into<String>) -> Self {
        Self { key: key.into(), label: label.into(), current: false, expanded: None, folder: None }
    }

    pub fn current(mut self, current: bool) -> Self {
        self.current = current;
        self
    }

    pub fn expanded(mut self, expanded: bool) -> Self {
        self.expanded = Some(expanded);
        self
    }

    pub fn in_folder(mut self, folder: impl Into<String>) -> Self {
        self.folder = Some(folder.into());
        self
    }
}

/// How the person last reached the list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Arrival {
    #[default]
    Keyboard,
    Pointer,
}

/// What a key on a row asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RovingAction {
    /// Not the list's key.
    Ignored,
    /// Move focus to this row.
    Focus(String),
    /// Click the focused row (a folder opening or closing).
    Toggle(String),
    /// A typeahead letter with no match: taken, focus stays.
    Consumed,
}

/// The list's roving state (the hook's closure variables).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RovingState {
    preferred: Option<String>,
    arrival: Arrival,
    typeahead: bool,
    query: String,
    /// When the query's last letter came, in ms on the window clock.
    query_at: f64,
}

/// TS `fold`: NFD without combining marks, lower case, whitespace collapsed and trimmed.
pub fn fold(text: &str) -> String {
    let decomposed = icu_normalizer::DecomposingNormalizerBorrowed::new_nfd().normalize(text);
    let stripped: String = decomposed.chars().filter(|c| !is_mark(*c)).collect();
    let lower = stripped.to_lowercase();
    lower.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `\p{M}` for the marks NFD leaves after a base letter.
fn is_mark(c: char) -> bool {
    matches!(c as u32,
        0x0300..=0x036F | 0x0483..=0x0489 | 0x0591..=0x05BD | 0x0610..=0x061A | 0x064B..=0x065F
        | 0x0E31 | 0x0E34..=0x0E3A | 0x0E47..=0x0E4E
        | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0x3099..=0x309A | 0xFE20..=0xFE2F)
}

/// TS `typeaheadMatch`: the index of the label `query` lands on, searching from the row after
/// `current` for a first letter and from `current` for a longer query, wrapping round. Repeating
/// one letter steps through the labels that start with it, unless a label starts with the repeat.
pub fn typeahead_match(labels: &[String], current: Option<usize>, query: &str) -> Option<usize> {
    let folded = fold(query);
    let first = folded.chars().next()?;
    let starts: Vec<String> = labels.iter().map(|l| fold(l)).collect();
    let repeated = folded.chars().count() > 1 && folded.chars().all(|c| c == first);
    let search = if repeated && !starts.iter().any(|l| l.starts_with(&folded)) { first.to_string() } else { folded };
    let current = current.map_or(-1, |c| c as isize);
    let from = if search.chars().count() == 1 { current + 1 } else { current.max(0) };
    let count = starts.len() as isize;
    (0..count).map(|offset| ((from + offset) % count) as usize).find(|i| starts[*i].starts_with(&search))
}

impl RovingState {
    pub fn new() -> Self {
        Self::default()
    }

    /// The currently preferred row key, if any.
    pub fn preferred(&self) -> Option<&str> {
        self.preferred.as_deref()
    }

    /// TS `syncRovingTabStops`: the row that holds the Tab stop. The preferred row while listed,
    /// else the open row, else the first.
    pub fn stop<'a>(&self, items: &'a [RovingItem]) -> Option<&'a str> {
        let preferred = self.preferred.as_deref().and_then(|p| items.iter().find(|i| i.key == p));
        preferred.or_else(|| items.iter().find(|i| i.current)).or_else(|| items.first()).map(|i| i.key.as_str())
    }

    /// The typeahead takes letters (`data-typeahead="on"`).
    pub fn typeahead_on(&self) -> bool {
        self.typeahead
    }

    /// How the person last reached the list.
    pub fn arrival(&self) -> Arrival {
        self.arrival
    }

    /// A pointer pressed in the list: letters go to the message box.
    pub fn pointer_down(&mut self) {
        self.arrival = Arrival::Pointer;
        self.typeahead = false;
        self.query.clear();
    }

    /// A row took focus. `modality` is the app's input modality when it knows it (Tab, F6 or a
    /// click); focus that script moves keeps the last arrival.
    pub fn focus_in(&mut self, key: &str, modality: Option<Arrival>) {
        if let Some(m) = modality {
            self.arrival = m;
        }
        self.typeahead = self.arrival == Arrival::Keyboard;
        if self.preferred.as_deref() != Some(key) {
            self.preferred = Some(key.to_owned());
        }
    }

    /// Focus left the list: coming back lands on the open row again.
    pub fn focus_out(&mut self) {
        self.typeahead = false;
        self.query.clear();
        self.preferred = None;
    }

    /// A key on the row `current` (its element key), at `now_ms` on the window clock. `rtl` swaps
    /// → and ←. Modifier keys other than Shift are the system's; Shift belongs to selection.
    pub fn key(&mut self, items: &[RovingItem], current: &str, ev: &KeyEvent, rtl: bool, now_ms: f64) -> RovingAction {
        if ev.mods.alt || ev.mods.ctrl || ev.mods.cmd || ev.mods.logo {
            return RovingAction::Ignored;
        }
        let Some(index) = items.iter().position(|i| i.key == current) else { return RovingAction::Ignored };
        if let Some(action) = self.typeahead(items, index, ev, now_ms) {
            return action;
        }
        if ev.mods.shift {
            return RovingAction::Ignored;
        }
        let item = &items[index];
        let mut key = ev.key.clone();
        if rtl {
            key = match key {
                Key::Right => Key::Left,
                Key::Left => Key::Right,
                other => other,
            };
        }
        let target = match key {
            Key::Down => Some(items.get(index + 1).unwrap_or(item).key.clone()),
            Key::Up => Some(if index == 0 { item.key.clone() } else { items[index - 1].key.clone() }),
            Key::Home => items.first().map(|i| i.key.clone()),
            Key::End => items.last().map(|i| i.key.clone()),
            Key::Right if item.expanded == Some(false) => return self.moved(RovingAction::Toggle(item.key.clone())),
            Key::Right => None,
            Key::Left if item.expanded == Some(true) => return self.moved(RovingAction::Toggle(item.key.clone())),
            Key::Left => item
                .folder
                .as_deref()
                .filter(|f| *f != item.key && items.iter().any(|i| i.key == *f))
                .map(str::to_owned),
            _ => None,
        };
        match target {
            Some(key) => self.moved(RovingAction::Focus(key)),
            None => RovingAction::Ignored,
        }
    }

    fn moved(&mut self, action: RovingAction) -> RovingAction {
        self.arrival = Arrival::Keyboard;
        self.typeahead = true;
        self.query.clear();
        action
    }

    fn typeahead(&mut self, items: &[RovingItem], index: usize, ev: &KeyEvent, now_ms: f64) -> Option<RovingAction> {
        let Key::Text(text) = &ev.key else { return None };
        if !self.typeahead || text.chars().count() != 1 {
            return None;
        }
        if now_ms - self.query_at >= TYPEAHEAD_TIMEOUT_MS {
            self.query.clear();
        }
        // Space continues a query ("New p") and otherwise presses the row.
        if text == " " && self.query.is_empty() {
            return None;
        }
        self.query.push_str(text);
        self.query_at = now_ms;
        let labels: Vec<String> = items.iter().map(|i| i.label.clone()).collect();
        Some(match typeahead_match(&labels, Some(index), &self.query) {
            Some(i) => RovingAction::Focus(items[i].key.clone()),
            None => RovingAction::Consumed,
        })
    }
}
