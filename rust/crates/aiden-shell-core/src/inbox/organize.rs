//! Pure Inbox ordering, Earlier cap, and pointer/focus freeze (TS `renderer/lib/sidebar-inbox.ts`).

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use crate::inbox::state::{
    INBOX_RECENT_WINDOW_MS, INBOX_SECTIONS, InboxPlacement, InboxSection, InboxShelf, InboxSignals, inbox_state,
};

/// `INBOX_EARLIER_LIMIT`.
pub const INBOX_EARLIER_LIMIT: usize = 20;

/// One row passed into `organize_inbox`.
#[derive(Debug, Clone, PartialEq)]
pub struct InboxRow<D = ()> {
    /// `project_order_key(host_id, chat_id)`: unique across hosts, and the tie-break.
    pub key: String,
    pub signals: InboxSignals,
    pub data: D,
}

/// Options for `organize_inbox`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InboxOptions {
    pub recent_window_ms: f64,
    pub earlier_limit: usize,
    pub show_all_earlier: bool,
    pub include_triaged: bool,
}

impl Default for InboxOptions {
    fn default() -> Self {
        Self {
            recent_window_ms: INBOX_RECENT_WINDOW_MS,
            earlier_limit: INBOX_EARLIER_LIMIT,
            show_all_earlier: false,
            include_triaged: false,
        }
    }
}

/// Output of `organize_inbox`.
#[derive(Debug, Clone, PartialEq)]
pub struct InboxOrganization<D = ()> {
    pub needs_you: Vec<InboxRow<D>>,
    pub pinned: Vec<InboxRow<D>>,
    pub updates: Vec<InboxRow<D>>,
    pub earlier: Vec<InboxRow<D>>,
    pub working: Vec<InboxRow<D>>,
    pub hidden_count: usize,
    pub earlier_overflow: Vec<InboxRow<D>>,
    pub earlier_more_count: usize,
    pub needs_you_count: usize,
}

fn section_oldest_first(section: InboxSection) -> bool {
    matches!(section, InboxSection::NeedsYou | InboxSection::Working)
}

/// `organizeInbox(rows, now, options)`.
#[must_use]
pub fn organize_inbox<D: Clone>(rows: &[InboxRow<D>], now: f64, options: InboxOptions) -> InboxOrganization<D> {
    let mut needs_you: Vec<(InboxRow<D>, InboxPlacement)> = Vec::new();
    let mut pinned: Vec<(InboxRow<D>, InboxPlacement)> = Vec::new();
    let mut updates: Vec<(InboxRow<D>, InboxPlacement)> = Vec::new();
    let mut earlier_all: Vec<(InboxRow<D>, InboxPlacement)> = Vec::new();
    let mut working: Vec<(InboxRow<D>, InboxPlacement)> = Vec::new();
    let mut hidden_count = 0usize;
    let mut needs_you_count = 0usize;

    for row in rows {
        let placement = inbox_state(&row.signals, now, options.recent_window_ms, options.include_triaged);
        match placement.shelf {
            InboxShelf::Hidden => hidden_count += 1,
            InboxShelf::Section(section) => {
                if section == InboxSection::NeedsYou && row.signals.host_online {
                    needs_you_count += 1;
                }
                let bucket = match section {
                    InboxSection::NeedsYou => &mut needs_you,
                    InboxSection::Pinned => &mut pinned,
                    InboxSection::Updates => &mut updates,
                    InboxSection::Earlier => &mut earlier_all,
                    InboxSection::Working => &mut working,
                };
                bucket.push((row.clone(), placement));
            }
        }
    }

    let sort_bucket = |mut bucket: Vec<(InboxRow<D>, InboxPlacement)>, section: InboxSection| -> Vec<InboxRow<D>> {
        let oldest_first = section_oldest_first(section);
        bucket.sort_by(|(row_a, place_a), (row_b, place_b)| {
            place_a.tier.cmp(&place_b.tier).then_with(|| {
                let time_ord = if oldest_first {
                    place_a.sort_at.total_cmp(&place_b.sort_at)
                } else {
                    place_b.sort_at.total_cmp(&place_a.sort_at)
                };
                if time_ord == Ordering::Equal { row_a.key.cmp(&row_b.key) } else { time_ord }
            })
        });
        bucket.into_iter().map(|(row, _)| row).collect()
    };

    let sorted_earlier = sort_bucket(earlier_all, InboxSection::Earlier);
    let (earlier, earlier_overflow) = if options.show_all_earlier {
        (sorted_earlier, Vec::new())
    } else {
        cap_earlier(sorted_earlier, options.earlier_limit)
    };
    let earlier_more_count = earlier_overflow.len();

    InboxOrganization {
        needs_you: sort_bucket(needs_you, InboxSection::NeedsYou),
        pinned: sort_bucket(pinned, InboxSection::Pinned),
        updates: sort_bucket(updates, InboxSection::Updates),
        earlier,
        working: sort_bucket(working, InboxSection::Working),
        hidden_count,
        earlier_overflow,
        earlier_more_count,
        needs_you_count,
    }
}

fn cap_earlier<D>(all: Vec<InboxRow<D>>, limit: usize) -> (Vec<InboxRow<D>>, Vec<InboxRow<D>>) {
    if all.len() <= limit {
        return (all, Vec::new());
    }
    let open_past_cap_indices: Vec<usize> = if limit > 0 {
        all.iter().enumerate().skip(limit).filter(|(_, row)| row.signals.is_open).map(|(i, _)| i).collect()
    } else {
        Vec::new()
    };
    let kept = limit.saturating_sub(open_past_cap_indices.len());
    let mut chosen = HashSet::with_capacity(limit);
    for i in 0..kept {
        chosen.insert(i);
    }
    for &i in &open_past_cap_indices {
        chosen.insert(i);
    }
    let mut shown = Vec::with_capacity(chosen.len());
    let mut overflow = Vec::with_capacity(all.len().saturating_sub(chosen.len()));
    for (i, row) in all.into_iter().enumerate() {
        if chosen.contains(&i) {
            shown.push(row);
        } else {
            overflow.push(row);
        }
    }
    (shown, overflow)
}

/// `InboxDisplayOrder`: row keys per section, in display order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InboxDisplayOrder {
    pub needs_you: Vec<String>,
    pub pinned: Vec<String>,
    pub updates: Vec<String>,
    pub earlier: Vec<String>,
    pub working: Vec<String>,
}

impl InboxDisplayOrder {
    #[must_use]
    pub fn section(&self, section: InboxSection) -> &[String] {
        match section {
            InboxSection::NeedsYou => &self.needs_you,
            InboxSection::Pinned => &self.pinned,
            InboxSection::Updates => &self.updates,
            InboxSection::Earlier => &self.earlier,
            InboxSection::Working => &self.working,
        }
    }

    pub fn section_mut(&mut self, section: InboxSection) -> &mut Vec<String> {
        match section {
            InboxSection::NeedsYou => &mut self.needs_you,
            InboxSection::Pinned => &mut self.pinned,
            InboxSection::Updates => &mut self.updates,
            InboxSection::Earlier => &mut self.earlier,
            InboxSection::Working => &mut self.working,
        }
    }
}

/// `HeldInboxRow`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldInboxRow {
    pub key: String,
    pub leaving: bool,
    pub live_section: Option<InboxSection>,
}

/// `HeldInboxOrder`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HeldInboxOrder {
    pub needs_you: Vec<HeldInboxRow>,
    pub pinned: Vec<HeldInboxRow>,
    pub updates: Vec<HeldInboxRow>,
    pub earlier: Vec<HeldInboxRow>,
    pub working: Vec<HeldInboxRow>,
}

impl HeldInboxOrder {
    #[must_use]
    pub fn section(&self, section: InboxSection) -> &[HeldInboxRow] {
        match section {
            InboxSection::NeedsYou => &self.needs_you,
            InboxSection::Pinned => &self.pinned,
            InboxSection::Updates => &self.updates,
            InboxSection::Earlier => &self.earlier,
            InboxSection::Working => &self.working,
        }
    }

    pub fn section_mut(&mut self, section: InboxSection) -> &mut Vec<HeldInboxRow> {
        match section {
            InboxSection::NeedsYou => &mut self.needs_you,
            InboxSection::Pinned => &mut self.pinned,
            InboxSection::Updates => &mut self.updates,
            InboxSection::Earlier => &mut self.earlier,
            InboxSection::Working => &mut self.working,
        }
    }
}

/// `inboxDisplayOrder(organization)`.
#[must_use]
pub fn inbox_display_order<D>(organization: &InboxOrganization<D>) -> InboxDisplayOrder {
    let keys = |rows: &[InboxRow<D>]| rows.iter().map(|r| r.key.clone()).collect();
    InboxDisplayOrder {
        needs_you: keys(&organization.needs_you),
        pinned: keys(&organization.pinned),
        updates: keys(&organization.updates),
        earlier: keys(&organization.earlier),
        working: keys(&organization.working),
    }
}

/// `releasedInboxOrder(next)`.
#[must_use]
pub fn released_inbox_order(next: &InboxDisplayOrder) -> HeldInboxOrder {
    let held = |keys: &[String]| {
        keys.iter().map(|key| HeldInboxRow { key: key.clone(), leaving: false, live_section: None }).collect()
    };
    HeldInboxOrder {
        needs_you: held(&next.needs_you),
        pinned: held(&next.pinned),
        updates: held(&next.updates),
        earlier: held(&next.earlier),
        working: held(&next.working),
    }
}

/// `FreezeInboxInput`.
pub struct FreezeInboxInput<'a> {
    pub previous: &'a HeldInboxOrder,
    pub next: &'a InboxDisplayOrder,
    pub touched: &'a HashSet<String>,
    pub present: &'a HashSet<String>,
    pub earlier_overflow: &'a [String],
    pub earlier_limit: Option<usize>,
}

/// `freezeInboxOrder(input)`.
#[must_use]
pub fn freeze_inbox_order(input: &FreezeInboxInput<'_>) -> HeldInboxOrder {
    let overflow: HashSet<&str> = input.earlier_overflow.iter().map(String::as_str).collect();
    let mut live_section: HashMap<&str, InboxSection> = HashMap::new();
    for &key in &overflow {
        live_section.insert(key, InboxSection::Earlier);
    }
    for section in INBOX_SECTIONS {
        for key in input.next.section(section) {
            live_section.insert(key.as_str(), section);
        }
    }

    let mut lists = HeldInboxOrder::default();
    let mut held: HashSet<String> = HashSet::new();

    for section in INBOX_SECTIONS {
        let out = lists.section_mut(section);
        for row in input.previous.section(section) {
            if !input.present.contains(&row.key) || input.touched.contains(&row.key) || held.contains(&row.key) {
                continue;
            }
            let live = live_section.get(row.key.as_str()).copied();
            held.insert(row.key.clone());
            out.push(match live {
                None => HeldInboxRow { key: row.key.clone(), leaving: true, live_section: None },
                Some(s) if s == section => HeldInboxRow { key: row.key.clone(), leaving: false, live_section: None },
                Some(s) => HeldInboxRow { key: row.key.clone(), leaving: false, live_section: Some(s) },
            });
        }
    }

    for section in INBOX_SECTIONS {
        let list = lists.section_mut(section);
        let mut appended: Vec<HeldInboxRow> = Vec::new();
        let order = input.next.section(section);
        for (index, key) in order.iter().enumerate() {
            if held.contains(key) {
                continue;
            }
            if !input.touched.contains(key) {
                appended.push(HeldInboxRow { key: key.clone(), leaving: false, live_section: None });
                continue;
            }
            let mut at = 0usize;
            for prev_idx in (0..index).rev() {
                if let Some(found) = list.iter().position(|r| r.key == order[prev_idx]) {
                    at = found + 1;
                    break;
                }
            }
            list.insert(at, HeldInboxRow { key: key.clone(), leaving: false, live_section: None });
            held.insert(key.clone());
        }
        let arrived: HashSet<String> = appended.iter().map(|r| r.key.clone()).collect();
        list.extend(appended);
        if section == InboxSection::Earlier
            && let Some(limit) = input.earlier_limit
        {
            drop_from_end(list, limit, |row| arrived.contains(&row.key));
            drop_from_end(list, limit, |row| overflow.contains(row.key.as_str()) && !input.touched.contains(&row.key));
        }
    }

    lists
}

fn drop_from_end(list: &mut Vec<HeldInboxRow>, limit: usize, droppable: impl Fn(&HeldInboxRow) -> bool) {
    let mut index = list.len();
    while index > 0 && list.len() > limit {
        index -= 1;
        if droppable(&list[index]) {
            list.remove(index);
        }
    }
}

/// `heldEarlierMoreCount(held, live)`.
#[must_use]
pub fn held_earlier_more_count(held: &HeldInboxOrder, live_earlier: &[String], live_overflow: &[String]) -> usize {
    let mut shown: HashSet<&str> = HashSet::new();
    for section in INBOX_SECTIONS {
        for row in held.section(section) {
            if !row.leaving {
                shown.insert(row.key.as_str());
            }
        }
    }
    live_earlier.iter().chain(live_overflow.iter()).filter(|key| !shown.contains(key.as_str())).count()
}
