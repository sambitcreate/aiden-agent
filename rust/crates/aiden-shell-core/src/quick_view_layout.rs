//! `renderer/lib/quick-view-layout.ts`: the order of the Quick View cards, which ones are open, and
//! which ones have something to show. Device-local, per person, not per workspace.

use std::collections::{BTreeMap, BTreeSet};

use aiden_json::{Object, Value};

/// Quick View card identifiers (`QuickViewSectionId`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum QuickViewSectionId {
    Environment,
    Changes,
    Context,
    Subagents,
}

impl QuickViewSectionId {
    pub const ALL: [Self; 4] = [Self::Environment, Self::Changes, Self::Context, Self::Subagents];

    pub const fn id_str(self) -> &'static str {
        match self {
            Self::Environment => "environment",
            Self::Changes => "changes",
            Self::Context => "context",
            Self::Subagents => "subagents",
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            Self::Environment => "Environment",
            Self::Changes => "Changes",
            Self::Context => "Context",
            Self::Subagents => "Subagents",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "environment" => Some(Self::Environment),
            "changes" => Some(Self::Changes),
            "context" => Some(Self::Context),
            "subagents" => Some(Self::Subagents),
            _ => None,
        }
    }

    /// The element keys of this card, its header and its grip.
    pub fn section_key(self) -> String {
        format!("quick-view-section-{}", self.id_str())
    }

    pub fn header_key(self) -> String {
        match self {
            Self::Environment => "qv-card-environment".to_owned(),
            Self::Changes => "qv-card-changes".to_owned(),
            _ => format!("quick-view-header-{}", self.id_str()),
        }
    }

    pub fn grip_key(self) -> String {
        format!("quick-view-grip-{}", self.id_str())
    }
}

/// Saved Quick View card order and expanded set (`QuickViewLayout`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuickViewLayout {
    pub order: Vec<QuickViewSectionId>,
    pub expanded: BTreeSet<QuickViewSectionId>,
}

impl Default for QuickViewLayout {
    fn default() -> Self {
        Self { order: QuickViewSectionId::ALL.to_vec(), expanded: BTreeSet::new() }
    }
}

impl QuickViewLayout {
    pub fn parse(raw: Option<&str>) -> Self {
        let Some(raw) = raw else { return Self::default() };
        let Ok(value) = aiden_json::parse(raw) else { return Self::default() };
        let Some(obj) = value.as_object() else { return Self::default() };
        let mut order = Vec::new();
        if let Some(arr) = obj.get("order").and_then(Value::as_array) {
            for item in arr {
                if let Some(id) = item.as_str().and_then(QuickViewSectionId::parse)
                    && !order.contains(&id)
                {
                    order.push(id);
                }
            }
        }
        for id in QuickViewSectionId::ALL {
            if !order.contains(&id) {
                order.push(id);
            }
        }
        let mut expanded = BTreeSet::new();
        if let Some(exp) = obj.get("expanded").and_then(Value::as_object) {
            for (k, v) in exp {
                if v.as_bool() == Some(true)
                    && let Some(id) = QuickViewSectionId::parse(k)
                {
                    expanded.insert(id);
                }
            }
        }
        Self { order, expanded }
    }

    pub fn serialize(&self) -> String {
        let mut obj = Object::new();
        obj.insert("order".to_owned(), Value::Array(self.order.iter().map(|id| Value::from(id.id_str())).collect()));
        let mut exp = Object::new();
        for id in &self.expanded {
            exp.insert(id.id_str().to_owned(), Value::Bool(true));
        }
        obj.insert("expanded".to_owned(), Value::Object(exp));
        aiden_json::to_string(&Value::Object(obj))
    }

    pub fn is_expanded(&self, id: QuickViewSectionId) -> bool {
        self.expanded.contains(&id)
    }

    pub fn toggle_expanded(&mut self, id: QuickViewSectionId) {
        if !self.expanded.remove(&id) {
            self.expanded.insert(id);
        }
    }

    /// `moveSection`: moves `id` to `to_visible_index` among `visible`, keeping hidden followers
    /// attached to the visible section they followed.
    pub fn move_section(
        &self,
        id: QuickViewSectionId,
        to_visible_index: usize,
        visible: &[QuickViewSectionId],
    ) -> Self {
        let is_slot = |entry: QuickViewSectionId| entry == id || visible.contains(&entry);
        let mut leading = Vec::new();
        let mut followers: BTreeMap<QuickViewSectionId, Vec<QuickViewSectionId>> = BTreeMap::new();
        let mut anchor: Option<QuickViewSectionId> = None;
        for &entry in &self.order {
            if is_slot(entry) {
                anchor = Some(entry);
                followers.insert(entry, Vec::new());
            } else if let Some(a) = anchor {
                followers.entry(a).or_default().push(entry);
            } else {
                leading.push(entry);
            }
        }
        let mut shown: Vec<QuickViewSectionId> =
            self.order.iter().copied().filter(|&entry| is_slot(entry) && entry != id).collect();
        let index = to_visible_index.min(shown.len());
        shown.insert(index, id);
        let mut order = leading;
        for entry in shown {
            order.push(entry);
            if let Some(rest) = followers.remove(&entry) {
                order.extend(rest);
            }
        }
        Self { order, expanded: self.expanded.clone() }
    }
}

/// `dragTargetIndex` (`quick-view-layout.ts`).
#[must_use]
pub fn drag_target_index(rects: &[(f32, f32)], from: usize, dy: f32) -> usize {
    let Some(&(self_top, self_height)) = rects.get(from) else { return from };
    let top = self_top + dy;
    let bottom = top + self_height;
    for (index, &(r_top, r_height)) in rects.iter().enumerate().take(from) {
        if top < r_top + r_height / 2.0 {
            return index;
        }
    }
    let mut target = from;
    for (index, &(r_top, r_height)) in rects.iter().enumerate().skip(from + 1) {
        if bottom > r_top + r_height / 2.0 {
            target = index;
        }
    }
    target
}

/// `QuickViewVisibilityInput`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct QuickViewVisibility {
    /// The Changes rule holds: a Git repo with working changes, commits ahead, or this chat's PR.
    pub changes_visible: bool,
    /// A commit or push dialog is open, or the Git operation it started is still running.
    pub changes_held: bool,
    /// Changes was on screen in the last frame.
    pub changes_was_shown: bool,
    /// The chat has a context projection (after its first message).
    pub has_context_pressure: bool,
    pub subagents_enabled: bool,
    /// Runs this chat has started, finished ones included.
    pub subagent_run_count: usize,
}

/// `quickViewVisibleSections`: the cards to show, in saved order. Environment always shows. A
/// Changes card that owns an open dialog or a running Git operation stays until that finishes.
#[must_use]
pub fn quick_view_visible_sections(
    order: &[QuickViewSectionId],
    input: &QuickViewVisibility,
) -> Vec<QuickViewSectionId> {
    let shown = |id: &QuickViewSectionId| match id {
        QuickViewSectionId::Environment => true,
        QuickViewSectionId::Changes => input.changes_visible || (input.changes_held && input.changes_was_shown),
        QuickViewSectionId::Context => input.has_context_pressure,
        QuickViewSectionId::Subagents => input.subagents_enabled && input.subagent_run_count > 0,
    };
    order.iter().copied().filter(shown).collect()
}
