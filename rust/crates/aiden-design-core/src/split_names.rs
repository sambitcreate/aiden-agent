//! Names for split Checks rows and chips (`renderer/shared/design-canvas/split-names.ts`):
//! shortest differing field excerpts and guaranteed-unique rendered names.

use std::collections::{HashMap, HashSet};

use indexmap::IndexMap;

use crate::design_tokens::{OffScaleNearest, TokenSource};

/// Maximum characters shown for one field's value in a split name (`SPLIT_VALUE_CHARS`).
pub const SPLIT_VALUE_CHARS: usize = 64;

const HEAD: usize = 12;
const BEFORE: usize = 8;

/// Format `text` in at most `cap` Unicode scalar values, keeping in view where it first differs
/// from any of `others`.
pub fn excerpt(text: &str, others: &[&str], cap: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= cap {
        return text.to_owned();
    }
    let mut at = chars.len();
    for &other in others {
        if other == text {
            continue;
        }
        let theirs: Vec<char> = other.chars().collect();
        let mut index = 0usize;
        while index < chars.len() && index < theirs.len() && chars[index] == theirs[index] {
            index += 1;
        }
        at = at.min(index);
    }
    if at < cap.saturating_sub(1) {
        let mut out: String = chars[..cap.saturating_sub(1)].iter().collect();
        out.push('…');
        return out;
    }
    let start = HEAD.max(at.saturating_sub(BEFORE));
    let room = cap.saturating_sub(HEAD + 2);
    let end = chars.len().min(start + room);
    let mut out: String = chars[..HEAD.min(chars.len())].iter().collect();
    out.push('…');
    out.extend(chars[start..end].iter());
    if end < chars.len() {
        out.push('…');
    }
    out
}

fn source_words(source: TokenSource) -> &'static str {
    match source {
        TokenSource::DesignMd => "DESIGN.md scale",
        TokenSource::CssVars => "CSS variable scale",
        TokenSource::Frequency => "most-used scale",
        TokenSource::None => "no scale",
    }
}

/// One field of a split key: extract full value and format shown excerpt.
pub struct SplitField<T> {
    /// Extract the full value string to compare across siblings.
    pub of: fn(&T) -> String,
    /// Render the words for this field given the item and its excerpted value.
    pub words: fn(&T, &str) -> String,
}

/// For each item, return the suffix words of every field in `fields` whose full value differs among
/// items sharing the same base name.
pub fn split_suffixes<T>(items: &[T], name_of: impl Fn(&T) -> String, fields: &[SplitField<T>]) -> Vec<Vec<String>> {
    let mut by_name: IndexMap<String, Vec<usize>> = IndexMap::new();
    let names: Vec<String> = items.iter().map(&name_of).collect();
    for (idx, name) in names.iter().enumerate() {
        by_name.entry(name.clone()).or_default().push(idx);
    }
    items
        .iter()
        .enumerate()
        .map(|(idx, item)| {
            let Some(siblings) = by_name.get(&names[idx]) else {
                return Vec::new();
            };
            if siblings.len() < 2 {
                return Vec::new();
            }
            let mut out = Vec::new();
            for field in fields {
                let sibling_values: Vec<String> = siblings.iter().map(|&s| (field.of)(&items[s])).collect();
                let distinct: HashSet<&str> = sibling_values.iter().map(String::as_str).collect();
                if distinct.len() > 1 {
                    let my_val = (field.of)(item);
                    let refs: Vec<&str> = sibling_values.iter().map(String::as_str).collect();
                    let shown = excerpt(&my_val, &refs, SPLIT_VALUE_CHARS);
                    out.push((field.words)(item, &shown));
                }
            }
            out
        })
        .collect()
}

/// Make rendered names unique: identical strings become `"name (1 of n)"` .. `"name (n of n)"`,
/// avoiding collisions with other names or `reserved`.
pub fn unique_names(names: &[String], reserved: &[&str]) -> Vec<String> {
    let mut total: HashMap<&str, usize> = HashMap::new();
    for name in names {
        *total.entry(name.as_str()).or_insert(0) += 1;
    }
    let reserved_set: HashSet<&str> = reserved.iter().copied().collect();
    let mut taken: HashSet<String> = reserved.iter().map(|s| (*s).to_owned()).collect();
    for name in names {
        if total.get(name.as_str()).copied() == Some(1) {
            taken.insert(name.clone());
        }
    }
    let mut seen: HashMap<&str, usize> = HashMap::new();
    names
        .iter()
        .map(|name| {
            let count = total.get(name.as_str()).copied().unwrap_or(1);
            if count == 1 && !reserved_set.contains(name.as_str()) {
                return name.clone();
            }
            let position = {
                let entry = seen.entry(name.as_str()).or_insert(0);
                *entry += 1;
                *entry
            };
            let mut unique = format!("{name} ({position} of {count})");
            while taken.contains(&unique) {
                unique = format!("{unique} ({position} of {count})");
            }
            taken.insert(unique.clone());
            unique
        })
        .collect()
}

/// Fields used to disambiguate split drift chips / rows (`DRIFT_FIELDS`).
#[derive(Debug, Clone)]
pub struct DriftSplitKey {
    /// CSS custom property name.
    pub css_var: String,
    /// Live value reported by the app.
    pub live_value: String,
    /// Value declared in `DESIGN.md`.
    pub design_value: String,
    /// App root path.
    pub app_root: String,
}

/// Canonical split fields for drifts (`DRIFT_FIELDS`).
pub const DRIFT_FIELDS: [SplitField<DriftSplitKey>; 4] = [
    SplitField { of: |d| d.css_var.clone(), words: |_, shown| shown.to_owned() },
    SplitField { of: |d| d.live_value.clone(), words: |_, shown| format!("app {shown}") },
    SplitField { of: |d| d.design_value.clone(), words: |_, shown| format!("DESIGN.md {shown}") },
    SplitField { of: |d| d.app_root.clone(), words: |_, shown| format!("in {shown}") },
];

/// Fields used to disambiguate split off-scale groups (`GROUP_FIELDS`).
#[derive(Debug, Clone)]
pub struct GroupSplitKey {
    /// App root path.
    pub app_root: String,
    /// Scale source.
    pub source: TokenSource,
    /// Optional nearest token.
    pub nearest: Option<OffScaleNearest>,
}

/// Canonical split fields for off-scale groups (`GROUP_FIELDS`).
pub const GROUP_FIELDS: [SplitField<GroupSplitKey>; 3] = [
    SplitField {
        of: |g| g.nearest.as_ref().map(|n| format!("{} {}", n.name, n.text)).unwrap_or_default(),
        words: |g, shown| {
            if g.nearest.is_some() { format!("nearest {shown}") } else { "no nearest token".to_owned() }
        },
    },
    SplitField {
        of: |g| match g.source {
            TokenSource::DesignMd => "design-md".to_owned(),
            TokenSource::CssVars => "css-vars".to_owned(),
            TokenSource::Frequency => "frequency".to_owned(),
            TokenSource::None => "none".to_owned(),
        },
        words: |g, _| source_words(g.source).to_owned(),
    },
    SplitField { of: |g| g.app_root.clone(), words: |_, shown| format!("in {shown}") },
];
