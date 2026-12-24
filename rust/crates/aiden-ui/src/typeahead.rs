//! Finding a row by typing the start of its name (TS `renderer/lib/roving-rows.ts` `typeaheadMatch`
//! and the typeahead of Radix's Select and Menu, which follow the same rule).

/// How long Radix's Select and Menu keep the letters typed so far.
pub const MENU_TYPEAHEAD_MS: f64 = 1000.0;

/// The letters typed so far, forgotten after a pause.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Typeahead {
    query: String,
    /// When the last letter came, in whole ms on the window clock.
    at_ms: u64,
}

impl Typeahead {
    pub const fn new() -> Self {
        Self { query: String::new(), at_ms: 0 }
    }

    /// Adds `text` and returns what to look for, or `None` when it is no letter to look for: more
    /// than one character, a control character, or a space with nothing typed before it (a space
    /// presses the row then, and otherwise continues “New p”).
    pub fn push(&mut self, text: &str, now_ms: f64, timeout_ms: f64) -> Option<&str> {
        let mut chars = text.chars();
        let (Some(letter), None) = (chars.next(), chars.next()) else { return None };
        if letter.is_control() {
            return None;
        }
        let now = now_ms.max(0.0) as u64;
        if now.saturating_sub(self.at_ms) as f64 >= timeout_ms {
            self.query.clear();
        }
        if letter.is_whitespace() && self.query.is_empty() {
            return None;
        }
        self.query.push(letter);
        self.at_ms = now;
        Some(&self.query)
    }

    /// Forgets the letters.
    pub fn clear(&mut self) {
        self.query.clear();
    }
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
pub fn typeahead_match<L: AsRef<str>>(labels: &[L], current: Option<usize>, query: &str) -> Option<usize> {
    let folded = fold(query);
    let first = folded.chars().next()?;
    let starts: Vec<String> = labels.iter().map(|l| fold(l.as_ref())).collect();
    let repeated = folded.chars().count() > 1 && folded.chars().all(|c| c == first);
    let search = if repeated && !starts.iter().any(|l| l.starts_with(&folded)) { first.to_string() } else { folded };
    let current = current.map_or(-1, |c| c as isize);
    let from = if search.chars().count() == 1 { current + 1 } else { current.max(0) };
    let count = starts.len() as isize;
    (0..count).map(|offset| ((from + offset) % count) as usize).find(|i| starts[*i].starts_with(&search))
}
