//! Inbox sidebar view (TS `renderer/components/sidebar/inbox-view.tsx` and the inbox layout of
//! `renderer/components/sidebar/chat-row.tsx`).
//!
//! Renders Needs you, Pinned, Updates, Earlier (capped at 20 with "Show N more"), and the
//! collapsible Working shelf. Uses only `aiden-theme` / `aiden-ui` tokens and components.

use std::collections::{HashMap, HashSet};

use aiden_icons::lucide;
use aiden_shell_core::inbox::{
    ClockFormat, FreezeInboxInput, HeldInboxOrder, INBOX_EARLIER_LIMIT, INBOX_RECENT_WINDOW_MS, InboxDisplayOrder,
    InboxEntry, InboxNeedsYouKind, InboxOptions, InboxRowActionKind, InboxRowStatus, InboxSection, InboxStatusTone,
    NEEDS_YOU_LEAVE_DEBOUNCE_MS, NeedsYouLeaveInput, debounce_needs_you_leave, freeze_inbox_order,
    held_earlier_more_count, inbox_display_order, inbox_row_action, inbox_row_description, inbox_row_status,
    inbox_shortcut_order, live_status_section, organize_inbox, released_inbox_order,
};
use aiden_theme::generated::RADII;
use aiden_ui::activity_mark::{self, ActivityMark, MarkProps};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::text::{BadgeColor, badge_colors};
use aiden_ui::pal::{CLEAR, Tone};
use aiden_ui::shape::ShapeExt;
use rune::{Current, El, PointerPress, ScrollSpec, col, el, icon, row, text};

use crate::chat_row::{RowAction, RowFocus, RowMenu};
use crate::look::Look;
use crate::parts::{section_header, section_header_with_accessory};

/// Element key for the Inbox root container (`[data-inbox-view]`).
pub const INBOX_ROOT_KEY: &str = "sidebar-inbox-view";
/// Element key for the Working shelf container when mounted apart (`shelfHost`).
pub const INBOX_WORKING_SHELF_KEY: &str = "inbox-section-working";
/// Maximum vertical offset (pt) for FLIP reorder slides.
pub const FLIP_MAX_OFFSET_PT: f32 = 40.0;
/// Maximum simultaneous moving rows animated by FLIP.
pub const FLIP_MAX_ROWS: usize = 40;

/// Main sections above the Working shelf.
pub const MAIN_SECTIONS: [InboxSection; 4] =
    [InboxSection::NeedsYou, InboxSection::Pinned, InboxSection::Updates, InboxSection::Earlier];

/// One rendered row in an Inbox section.
#[derive(Debug, Clone)]
pub struct ComputedInboxRow {
    pub key: String,
    pub entry: InboxEntry,
    pub section: InboxSection,
    pub status: InboxRowStatus,
    pub description: Option<String>,
    pub dimmed: bool,
    pub action: Option<InboxRowActionKind>,
}

/// Output of `InboxViewState::compute`.
#[derive(Debug, Clone)]
pub struct ComputedInboxView {
    pub frozen: bool,
    pub needs_you: Vec<ComputedInboxRow>,
    pub pinned: Vec<ComputedInboxRow>,
    pub updates: Vec<ComputedInboxRow>,
    pub earlier: Vec<ComputedInboxRow>,
    pub working: Vec<ComputedInboxRow>,
    pub needs_you_count: usize,
    pub more_count: usize,
    pub show_empty: bool,
    pub next_check_at: Option<f64>,
    pub shortcut_keys: Vec<String>,
}

impl ComputedInboxView {
    #[must_use]
    pub fn section(&self, section: InboxSection) -> &[ComputedInboxRow] {
        match section {
            InboxSection::NeedsYou => &self.needs_you,
            InboxSection::Pinned => &self.pinned,
            InboxSection::Updates => &self.updates,
            InboxSection::Earlier => &self.earlier,
            InboxSection::Working => &self.working,
        }
    }

    /// All visible row keys in top-to-bottom document order (respecting `working_collapsed`).
    #[must_use]
    pub fn visible_row_keys(&self, working_collapsed: bool) -> Vec<String> {
        let mut out = Vec::new();
        for sec in MAIN_SECTIONS {
            for r in self.section(sec) {
                out.push(r.key.clone());
            }
        }
        if !working_collapsed {
            for r in &self.working {
                out.push(r.key.clone());
            }
        }
        out
    }
}

/// Recorded FLIP slide animation for a moved row.
#[derive(Debug, Clone, PartialEq)]
pub struct RowSlide {
    pub row_key: String,
    pub from_y: f32,
    pub cancelled: bool,
}

/// Stateful controller for `InboxView` (freeze, debounce, Earlier cap, Working shelf collapse,
/// focus-follows-removal, shortcut order, and FLIP reorder tracking).
#[derive(Debug, Clone)]
pub struct InboxViewState {
    pub show_all_earlier: bool,
    pub working_collapsed: bool,
    pub pointer_inside: bool,
    pub focus_inside: bool,
    pub overlay_open: bool,
    pub window_active: bool,
    pub touched: HashSet<String>,
    pub held: Option<HeldInboxOrder>,
    pub shown_needs_you: Vec<String>,
    pub left_at: HashMap<String, f64>,
    pub last_reset_key: Option<String>,
    pub last_entries: HashMap<String, InboxEntry>,
    pub offline_since: HashMap<String, f64>,
    pub was_frozen: bool,
    pub shortcut_keys: Vec<String>,
    /// Last shortcut order that contained the active chat (for `⇧⌘[` / `⇧⌘]` after Done/Snooze).
    pub last_active_order: Vec<String>,
    /// Remembered focused row `(key, index)` for focus-follows-removal.
    pub focused_row: Option<(String, usize)>,
    /// Previous row index map for FLIP reorder slides.
    prev_positions: HashMap<String, usize>,
    /// Active FLIP slides recorded on reorder.
    pub slides: Vec<RowSlide>,
}

impl Default for InboxViewState {
    fn default() -> Self {
        Self {
            show_all_earlier: false,
            working_collapsed: false,
            pointer_inside: false,
            focus_inside: false,
            overlay_open: false,
            window_active: true,
            touched: HashSet::new(),
            held: None,
            shown_needs_you: Vec::new(),
            left_at: HashMap::new(),
            last_reset_key: None,
            last_entries: HashMap::new(),
            offline_since: HashMap::new(),
            was_frozen: false,
            shortcut_keys: Vec::new(),
            last_active_order: Vec::new(),
            focused_row: None,
            prev_positions: HashMap::new(),
            slides: Vec::new(),
        }
    }
}

impl InboxViewState {
    /// Whether the list is currently in use (pointer, keyboard focus, or open overlay).
    #[must_use]
    pub const fn in_use(&self) -> bool {
        self.window_active && (self.pointer_inside || self.focus_inside || self.overlay_open)
    }

    /// Whether the list order is currently frozen.
    #[must_use]
    pub const fn is_frozen(&self, searching: bool) -> bool {
        self.in_use() && !searching
    }

    /// Place `keys` at their live positions even while frozen (`handle.touch(keys)`).
    pub fn touch(&mut self, keys: &[String]) {
        for key in keys {
            self.touched.insert(key.clone());
        }
    }

    /// Mark a single key as touched (e.g. opened or acted on).
    pub fn touch_one(&mut self, key: &str) {
        self.touched.insert(key.to_owned());
    }

    /// Set pointer-inside state (from root or shelf hover).
    pub fn set_pointer_inside(&mut self, inside: bool) {
        self.pointer_inside = inside;
        if !self.in_use() {
            self.touched.clear();
        }
    }

    /// Set keyboard focus state on a specific row key.
    pub fn set_row_focused(&mut self, row_key: Option<(&str, usize)>) {
        match row_key {
            Some((k, idx)) => {
                self.focus_inside = true;
                self.focused_row = Some((k.to_owned(), idx));
            }
            None => {
                self.focus_inside = false;
                self.focused_row = None;
                if !self.in_use() {
                    self.touched.clear();
                }
            }
        }
    }

    /// Set whether a menu/dialog overlay is open.
    pub fn set_overlay_open(&mut self, open: bool) {
        self.overlay_open = open;
        if !self.in_use() {
            self.touched.clear();
        }
    }

    /// Compute the rendered Inbox view for the current inputs and commit state for the next frame.
    #[allow(clippy::too_many_arguments)]
    pub fn compute(
        &mut self,
        entries: &[InboxEntry],
        unlisted: &HashMap<String, InboxEntry>,
        present_override: Option<&HashSet<String>>,
        searching: bool,
        reset_key: &str,
        active_key: Option<&str>,
        now: f64,
        utc_offset_ms: i64,
        clock: ClockFormat,
        remote_can_mark_read: bool,
        reduce_motion: bool,
    ) -> ComputedInboxView {
        if let Some(ak) = active_key
            && !self.touched.contains(ak)
            && self.is_frozen(searching)
        {
            self.touched.insert(ak.to_owned());
        }

        let frozen = self.is_frozen(searching);
        let full_reset_key = format!(
            "{reset_key}\0{}\0{}",
            if self.show_all_earlier { "all" } else { "capped" },
            if searching { "search" } else { "" }
        );
        let reset = self.last_reset_key.as_deref() != Some(full_reset_key.as_str());

        let entry_by_key: HashMap<&str, &InboxEntry> = entries.iter().map(|e| (e.key.as_str(), e)).collect();
        let computed_present: HashSet<String>;
        let present = match present_override {
            Some(p) => p,
            None => {
                computed_present =
                    entry_by_key.keys().map(|k| (*k).to_owned()).chain(unlisted.keys().cloned()).collect();
                &computed_present
            }
        };

        let rows: Vec<_> = entries.iter().cloned().map(InboxEntry::into_row).collect();
        let options = if searching {
            InboxOptions {
                recent_window_ms: f64::INFINITY,
                earlier_limit: INBOX_EARLIER_LIMIT,
                show_all_earlier: true,
                include_triaged: true,
            }
        } else {
            InboxOptions {
                recent_window_ms: INBOX_RECENT_WINDOW_MS,
                earlier_limit: INBOX_EARLIER_LIMIT,
                show_all_earlier: self.show_all_earlier,
                include_triaged: false,
            }
        };
        let organization = organize_inbox(&rows, now, options);
        let live: InboxDisplayOrder = inbox_display_order(&organization);
        let earlier_overflow: Vec<String> = organization.earlier_overflow.iter().map(|r| r.key.clone()).collect();

        let empty_prev: Vec<String> = Vec::new();
        let empty_left: HashMap<String, f64> = HashMap::new();
        let debounced = debounce_needs_you_leave(&NeedsYouLeaveInput {
            previous: if reset { &empty_prev } else { &self.shown_needs_you },
            next: &live,
            left_at: if reset { &empty_left } else { &self.left_at },
            present,
            touched: &self.touched,
            now,
            delay_ms: NEEDS_YOU_LEAVE_DEBOUNCE_MS,
        });

        let held = if frozen
            && !reset
            && let Some(prev) = self.held.as_ref()
        {
            freeze_inbox_order(&FreezeInboxInput {
                previous: prev,
                next: &debounced.order,
                touched: &self.touched,
                present,
                earlier_overflow: &earlier_overflow,
                earlier_limit: if self.show_all_earlier || searching { None } else { Some(INBOX_EARLIER_LIMIT) },
            })
        } else {
            released_inbox_order(&debounced.order)
        };

        let releasing = self.was_frozen && !frozen;
        let more_count = if searching || self.show_all_earlier {
            0
        } else {
            held_earlier_more_count(&held, &live.earlier, &earlier_overflow)
        };

        // Offline hosts stop their rows' clocks where they dropped.
        let offline_hosts: HashSet<&str> =
            entries.iter().filter(|e| !e.signals.host_online).map(|e| e.host_id.as_str()).collect();
        self.offline_since.retain(|h, _| offline_hosts.contains(h.as_str()));
        for h in offline_hosts {
            self.offline_since.entry(h.to_owned()).or_insert(now);
        }

        let resolve_entry = |key: &str| -> Option<InboxEntry> {
            entry_by_key
                .get(key)
                .map(|e| (*e).clone())
                .or_else(|| unlisted.get(key).cloned())
                .or_else(|| self.last_entries.get(key).cloned())
        };

        let build_section = |section: InboxSection| -> Vec<ComputedInboxRow> {
            held.section(section)
                .iter()
                .filter_map(|held_row| {
                    let entry = resolve_entry(&held_row.key)?;
                    let row_now = if entry.signals.host_online {
                        now
                    } else {
                        self.offline_since.get(&entry.host_id).copied().unwrap_or(now)
                    };
                    let status_sec = live_status_section(&entry, row_now);
                    let status = inbox_row_status(&entry, status_sec, row_now, utc_offset_ms, clock);
                    let description = inbox_row_description(&entry, &status);
                    let action = inbox_row_action(&entry, section, &status, remote_can_mark_read);
                    Some(ComputedInboxRow {
                        key: held_row.key.clone(),
                        dimmed: held_row.leaving || !entry.signals.host_online,
                        entry,
                        section,
                        status,
                        description,
                        action,
                    })
                })
                .collect()
        };

        let needs_you = build_section(InboxSection::NeedsYou);
        let pinned = build_section(InboxSection::Pinned);
        let updates = build_section(InboxSection::Updates);
        let earlier = build_section(InboxSection::Earlier);
        let working = build_section(InboxSection::Working);

        let shortcut_keys: Vec<String> = inbox_shortcut_order(&held, !self.working_collapsed)
            .into_iter()
            .filter(|k| resolve_entry(k).is_some())
            .collect();

        if let Some(ak) = active_key
            && shortcut_keys.iter().any(|k| k == ak)
        {
            self.last_active_order = shortcut_keys.clone();
        }
        self.shortcut_keys = shortcut_keys.clone();

        // Commit state for next frame.
        let mut kept = HashMap::new();
        for list in [&needs_you, &pinned, &updates, &earlier, &working] {
            for r in list {
                kept.insert(r.key.clone(), r.entry.clone());
            }
        }
        self.last_entries = kept;
        self.held = Some(held);
        self.shown_needs_you = debounced.order.needs_you;
        self.left_at = debounced.left_at;
        self.last_reset_key = Some(full_reset_key);
        self.was_frozen = frozen;
        if !frozen && !self.touched.is_empty() {
            self.touched.clear();
        }

        let main_empty = needs_you.is_empty() && pinned.is_empty() && updates.is_empty() && earlier.is_empty();
        let show_empty = main_empty && (!searching || working.is_empty());

        let computed = ComputedInboxView {
            frozen,
            needs_you,
            pinned,
            updates,
            earlier,
            working,
            needs_you_count: organization.needs_you_count,
            more_count,
            show_empty,
            next_check_at: debounced.next_check_at,
            shortcut_keys,
        };

        // Focus-follows-removal: if the focused row disappeared, move focus to the row now in its place.
        let visible_keys = computed.visible_row_keys(self.working_collapsed);
        if let Some((ref fkey, fidx)) = self.focused_row.clone()
            && !visible_keys.iter().any(|k| k == fkey)
        {
            if visible_keys.is_empty() {
                self.focused_row = None;
                self.focus_inside = false;
            } else {
                let next_idx = fidx.min(visible_keys.len() - 1);
                self.focused_row = Some((visible_keys[next_idx].clone(), next_idx));
            }
        }

        // FLIP reorder tracking (32pt row pitch, skipped on reset, release, >40 rows, or reduce_motion).
        let mut next_positions = HashMap::new();
        for (idx, k) in visible_keys.iter().enumerate() {
            next_positions.insert(k.clone(), idx);
        }
        let mut moves: Vec<(String, f32)> = Vec::new();
        for (k, &after_idx) in &next_positions {
            if let Some(&before_idx) = self.prev_positions.get(k)
                && before_idx != after_idx
            {
                let delta = (before_idx as f32 - after_idx as f32) * 32.0;
                let clamped = delta.clamp(-FLIP_MAX_OFFSET_PT, FLIP_MAX_OFFSET_PT);
                moves.push((k.clone(), clamped));
            }
        }
        self.prev_positions = next_positions;
        if !moves.is_empty() {
            let animate = !reset && !releasing && moves.len() <= FLIP_MAX_ROWS && !reduce_motion;
            for (row_key, from_y) in moves {
                for existing in &mut self.slides {
                    if existing.row_key == row_key {
                        existing.cancelled = true;
                    }
                }
                if animate && from_y.abs() >= 1.0 {
                    self.slides.push(RowSlide { row_key, from_y, cancelled: false });
                }
            }
        }

        computed
    }
}

/// Element key for an Inbox row wrapper (`[data-inbox-row="<key>"]`).
#[must_use]
pub fn inbox_row_wrapper_key(row_key: &str) -> String {
    format!("inbox-row-{row_key}")
}

/// Element key for an Inbox row's main button.
#[must_use]
pub fn inbox_row_button_key(row_key: &str) -> String {
    format!("inbox-row-btn-{row_key}")
}

/// Element key for an Inbox row's status span (`[data-inbox-status]`).
#[must_use]
pub fn inbox_row_status_key(row_key: &str) -> String {
    format!("inbox-status-{row_key}")
}

/// Element key for an Inbox row's quick action button (`[data-inbox-action]`).
#[must_use]
pub fn inbox_row_action_key(row_key: &str) -> String {
    format!("inbox-action-{row_key}")
}

/// Build the accessible name of an Inbox row: `"<title>, <meta>, <spoken_or_label>[, <wait>][, Unread]"`.
#[must_use]
pub fn inbox_row_accessible_name(row: &ComputedInboxRow) -> String {
    let mut parts: Vec<&str> = Vec::with_capacity(5);
    parts.push(&row.entry.title);
    parts.push(&row.entry.project);
    let status_text = row.status.spoken.as_deref().unwrap_or(&row.status.label);
    if !status_text.is_empty() {
        parts.push(status_text);
    }
    if let Some(wait) = &row.status.wait {
        parts.push(wait);
    }
    if row.entry.signals.unread && !row.entry.signals.is_open {
        parts.push("Unread");
    }
    parts.join(", ")
}

/// Lucide glyph for each Needs-you status pill (`chat-row.tsx` `InboxStatusIcon`).
#[must_use]
pub fn inbox_needs_you_icon(kind: InboxNeedsYouKind) -> &'static rune::Icon {
    match kind {
        InboxNeedsYouKind::Approval => &lucide::SHIELD_ALERT,
        InboxNeedsYouKind::Question => &lucide::MESSAGE_CIRCLE_QUESTION_MARK,
        InboxNeedsYouKind::Failed => &lucide::CIRCLE_ALERT,
        InboxNeedsYouKind::Interrupted | InboxNeedsYouKind::Unavailable => &lucide::UNPLUG,
        InboxNeedsYouKind::NeedsYou => &lucide::BELL_DOT,
    }
}

/// Compact gray `Beta` pill shown beside the Inbox header (`chat-sidebar.tsx` `headerAccessory`):
/// `<Badge color="gray" size="compact" className="text-tertiary">`, so the gray badge's
/// `bg-control` fill with the tertiary ink instead of the gray badge's secondary one.
pub fn inbox_beta_badge(look: &Look) -> El {
    let (fill, _) = badge_colors(BadgeColor::Gray, &look.p);
    // `Badge size="compact"`: min-h-4.5 gap-1 px-1.5 py-0.5 text-mini font-medium, rounded-pill.
    row()
        .key("inbox-beta-badge")
        .items_center()
        .min_h(18.0)
        .px(6.0)
        .py(2.0)
        .gap(4.0)
        .radius(RADII.pill)
        .fill(fill)
        .child(
            text("Beta")
                .font(rune::TextStyle { weight: aiden_ui::typo::weight::MEDIUM, ..look.t.mini })
                .color(look.p.text3)
                .nowrap(),
        )
}

/// Build a compact two-line Inbox row (`data-chat-row-layout="inbox"`).
///
/// Line 1: `meta` (`project`) on the left, status pill (Needs you) or tertiary text on the right
/// (swapping for `shortcut_hint` while `shortcuts_revealed` is true).
/// Line 2: `title`, medium weight while unread.
#[allow(clippy::too_many_arguments)]
pub fn inbox_row_el<S: 'static>(
    item: &ComputedInboxRow,
    selected: bool,
    tab_stop: bool,
    shortcut_hint: Option<&str>,
    shortcuts_revealed: bool,
    on_open: RowAction<S>,
    on_action: Option<RowAction<S>>,
    on_menu: Option<RowMenu<S>>,
    on_focus: Option<RowFocus<S>>,
    look: &Look,
) -> El {
    inbox_row_el_timed(
        item,
        selected,
        tab_stop,
        shortcut_hint,
        shortcuts_revealed,
        0.0,
        on_open,
        on_action,
        on_menu,
        on_focus,
        look,
    )
}

/// [`inbox_row_el`] with the live animation clock (`mark_time`) for the Working activity mark.
#[allow(clippy::too_many_arguments)]
pub fn inbox_row_el_timed<S: 'static>(
    item: &ComputedInboxRow,
    selected: bool,
    tab_stop: bool,
    shortcut_hint: Option<&str>,
    shortcuts_revealed: bool,
    mark_time: f64,
    on_open: RowAction<S>,
    on_action: Option<RowAction<S>>,
    on_menu: Option<RowMenu<S>>,
    on_focus: Option<RowFocus<S>>,
    look: &Look,
) -> El {
    let p = &look.p;
    let t = &look.t;
    let unread = item.entry.signals.unread && !item.entry.signals.is_open;
    // `chat-row.tsx`: the whole first line is `text-small text-quaternary`; dimmed rows step down
    // only the title (`text-tertiary` instead of `text-primary`).
    let quaternary = p.text4;
    let title_color = if item.dimmed { p.text3 } else { p.text };
    let small_line = t.small.line_height;
    let tabular = |style: rune::TextStyle| rune::TextStyle { features: aiden_ui::typo::TABULAR, ..style };

    let status_el = if shortcuts_revealed && let Some(hint) = shortcut_hint {
        // `<kbd data-chat-shortcut-hint>`: min-w-7 rounded-pill bg-control px-1 text-mini
        // font-medium tabular-nums text-tertiary.
        row()
            .key(inbox_row_status_key(&item.key))
            .min_h(small_line)
            .min_w(28.0)
            .px(4.0)
            .items_center()
            .justify_center()
            .radius(RADII.pill)
            .fill(p.control)
            .child(
                text(hint.to_owned())
                    .font(tabular(rune::TextStyle { weight: aiden_ui::typo::weight::MEDIUM, ..t.mini }))
                    .color(p.text3),
            )
    } else if let Some(kind) = item.status.needs_you {
        // `InboxRowStatus`: the pill (gap-0.5 px-1.5 font-medium, status surface + ink + 12pt icon),
        // then the wait in the line's quaternary text.
        let tone = if item.status.tone == InboxStatusTone::Danger { Tone::Red } else { Tone::Warning };
        let st = p.status(tone);
        let pill = row()
            .items_center()
            .gap(2.0)
            .px(6.0)
            .min_h(small_line)
            .radius(RADII.pill)
            .fill(st.surface)
            .child(
                icon(inbox_needs_you_icon(kind), 12.0)
                    .key(format!("inbox-status-icon-{}", item.key))
                    .color(st.ink)
                    .a11y_hidden(),
            )
            .child(text(item.status.label.clone()).font(t.small_strong).color(st.ink));
        let mut status = row().key(inbox_row_status_key(&item.key)).items_center().gap(4.0).child(pill);
        if let Some(wait) = &item.status.wait {
            status = status.child(text(wait.clone()).font(tabular(t.small)).color(quaternary));
        }
        status
    } else if item.status.tone == InboxStatusTone::Working {
        // `InboxStatusIcon`: `AidenActivityMark mark="quad-shuffle" size={12} className="shrink-0 opacity-75"`.
        let mark = activity_mark::view(
            MarkProps { mark: ActivityMark::QuadShuffle, size: 12.0, active: true, level: None },
            quaternary,
            look.reduced,
            mark_time,
        )
        .key(format!("inbox-status-mark-{}", item.key))
        .opacity(0.75);
        row()
            .key(inbox_row_status_key(&item.key))
            .items_center()
            .gap(4.0)
            .child(mark)
            .child(text(item.status.label.clone()).font(tabular(t.small)).color(quaternary))
    } else {
        text(item.status.label.clone()).key(inbox_row_status_key(&item.key)).font(tabular(t.small)).color(quaternary)
    };

    let line1 = row()
        .w_full()
        .min_h(small_line)
        .items_center()
        .gap(6.0)
        .child(text(item.entry.project.clone()).font(t.small).color(quaternary).truncate().grow(1.0).min_w(0.0))
        .child(status_el);

    // `text-[calc(var(--ui-font-size)-1px)] leading-(--text-small--line-height)`, medium when unread.
    let title_style = rune::TextStyle {
        size: t.ui_font_size - 1.0,
        line_height: small_line,
        weight: if unread { aiden_ui::typo::weight::MEDIUM } else { aiden_ui::typo::weight::REGULAR },
        ..t.regular
    };
    let line2 = text(item.entry.title.clone())
        .key(format!("inbox-title-{}", item.key))
        .font(title_style)
        .color(title_color)
        .truncate()
        .w_full();

    let mut button = col()
        .key(inbox_row_button_key(&item.key))
        .role("button")
        .label(inbox_row_accessible_name(item))
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .px(10.0)
        .py(6.0)
        .button_shape()
        .fill(if selected { p.list_selection } else { CLEAR })
        .hover_fill(if selected { p.list_selection } else { p.list_hover })
        .press_fill(p.list_selection)
        .focus_fill(p.list_selection)
        .focusable(true)
        .press_on_return()
        .tab_index(if tab_stop { 0 } else { -1 })
        .child(line1)
        .child(line2)
        .on_press(move |s: &mut S, tx: &mut rune::Tx| on_open(s, tx));

    if selected {
        button = button.current(Current::Page);
    }
    if let Some(desc) = &item.description {
        button = button.description(desc.clone()).help(desc.clone());
    }
    if let Some(focus_cb) = on_focus {
        button = button.on_focus_change(move |s: &mut S, focused, tx| focus_cb(s, focused, tx));
    }
    if let Some(menu) = &on_menu {
        let menu = menu.clone();
        button = button.on_secondary_press(move |s: &mut S, ev: PointerPress, tx| {
            menu(s, false, Some((ev.x, ev.y)), tx);
        });
    }

    // `group/chat-row relative`: the pointer or keyboard focus inside the row reveals its hover
    // controls, which sit over the row's right edge (`OVERFLOW_TRIGGER_CLASS`).
    let mut wrapper = el().key(inbox_row_wrapper_key(&item.key)).w_full().hover_group().child(button);
    // `overflowShown = menu && !shortcutsRevealed`; a dimmed row, or one showing shortcuts, has no action.
    let on_menu = on_menu.filter(|_| !shortcuts_revealed);
    let overflow_shown = on_menu.is_some();
    let action = item.action.filter(|_| !shortcuts_revealed && !item.dimmed);
    // `top-1/2 -translate-y-1/2 size-7`: centred on the row (py-1.5, two small lines, gap-0.5).
    let control_top = (6.0 * 2.0 + 2.0 + 2.0 * small_line - 28.0) / 2.0;

    if let (Some(kind), Some(act_cb)) = (action, on_action) {
        let glyph = match kind {
            InboxRowActionKind::MarkRead => &lucide::CHECK_CHECK,
            InboxRowActionKind::Acknowledge => &lucide::CHECK,
        };
        let label = kind.accessible_label(&item.entry.title);
        // `title={CHAT_ROW_INBOX_ACTIONS[kind].label}`: the tooltip is the bare verb.
        let tip = label.split_once(':').map_or(label.as_str(), |(verb, _)| verb).to_owned();
        let right = if overflow_shown { 36.0 } else { 6.0 };
        wrapper = wrapper.child(
            Button::<S>::new(inbox_row_action_key(&item.key), label)
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(glyph)
                .icon_only()
                .on_press(move |s: &mut S, tx| act_cb(s, tx))
                .build(p, t)
                .help(tip)
                .tab_index(-1)
                .pin(None, Some(control_top), Some(right), None)
                .group_opacity(0.0, 1.0),
        );
    }

    if let Some(menu) = on_menu {
        let label = format!("More for {}", item.entry.title);
        wrapper = wrapper.child(
            Button::<S>::new(format!("inbox-more-{}", item.key), label.clone())
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&lucide::ELLIPSIS)
                .icon_only()
                .on_press(move |s: &mut S, tx| menu(s, tx.focus_visible(), None, tx))
                .build(p, t)
                .press_on_return()
                .has_popup(rune::HasPopup::Menu)
                .help(label)
                .tab_index(-1)
                .pin(None, Some(control_top), Some(6.0), None)
                .group_opacity(0.0, 1.0),
        );
    }

    wrapper
}

/// Build the collapsible Working shelf section (`[data-inbox-section="working"]`).
pub fn inbox_working_shelf_el<S: 'static>(
    rows: &[ComputedInboxRow],
    working_collapsed: bool,
    on_toggle: RowAction<S>,
    render_row: &dyn Fn(&ComputedInboxRow) -> El,
    look: &Look,
) -> Option<El> {
    inbox_working_shelf_el_bounded(rows, working_collapsed, None, on_toggle, render_row, look)
}

/// [`inbox_working_shelf_el`] capped at `max_height` (React's `Math.round(sidebarHeight * 0.4)` /
/// `40vh`) with a vertically scrolling rows region when expanded.
pub fn inbox_working_shelf_el_bounded<S: 'static>(
    rows: &[ComputedInboxRow],
    working_collapsed: bool,
    max_height: Option<f32>,
    on_toggle: RowAction<S>,
    render_row: &dyn Fn(&ComputedInboxRow) -> El,
    look: &Look,
) -> Option<El> {
    if rows.is_empty() {
        return None;
    }
    let head = el().w_full().min_h(24.0).px(10.0).items_center().child(section_header::<S>(
        "inbox-working-header",
        "Working",
        Some(rows.len()),
        Some((!working_collapsed, on_toggle)),
        None,
        look,
    ));
    let mut shelf =
        col().key(INBOX_WORKING_SHELF_KEY).role("group").label("Working").w_full().min_h(0.0).pt(4.0).child(head);
    if let Some(limit) = max_height
        && limit > 0.0
    {
        shelf = shelf.max_h(limit);
    }
    if !working_collapsed {
        let mut body =
            col().key("inbox-working-rows").w_full().min_h(0.0).gap(2.0).scroll(ScrollSpec { stick_bottom: false });
        for item in rows {
            body = body.child(render_row(item));
        }
        shelf = shelf.child(body);
    }
    Some(shelf)
}

/// Build the full Inbox view element (`[data-inbox-view]`), returning `(main_el, separate_working_shelf)`.
///
/// When `separate_shelf` is `true`, the Working shelf is returned as the second tuple element
/// so the sidebar can pin it below the scrolling list (`shelfHost`).
#[allow(clippy::too_many_arguments)]
pub fn inbox_view_el<S: 'static>(
    computed: &ComputedInboxView,
    searching: bool,
    working_collapsed: bool,
    separate_shelf: bool,
    header_actions: Option<El>,
    on_show_more: RowAction<S>,
    on_toggle_working: RowAction<S>,
    render_row: &dyn Fn(&ComputedInboxRow) -> El,
    look: &Look,
) -> (El, Option<El>) {
    inbox_view_el_with_shelf_max_height(
        computed,
        searching,
        working_collapsed,
        separate_shelf,
        None,
        header_actions,
        on_show_more,
        on_toggle_working,
        render_row,
        look,
    )
}

/// [`inbox_view_el`] with an explicit Working shelf `max_height` (`round(sidebar_height * 0.4)`).
#[allow(clippy::too_many_arguments)]
pub fn inbox_view_el_with_shelf_max_height<S: 'static>(
    computed: &ComputedInboxView,
    searching: bool,
    working_collapsed: bool,
    separate_shelf: bool,
    working_max_height: Option<f32>,
    header_actions: Option<El>,
    on_show_more: RowAction<S>,
    on_toggle_working: RowAction<S>,
    render_row: &dyn Fn(&ComputedInboxRow) -> El,
    look: &Look,
) -> (El, Option<El>) {
    let p = &look.p;
    let t = &look.t;

    let head = el().w_full().min_h(24.0).px(10.0).items_center().child(section_header_with_accessory::<S>(
        "inbox-header",
        "Inbox",
        None,
        Some(inbox_beta_badge(look)),
        None,
        header_actions,
        look,
    ));

    let mut root = col().key(INBOX_ROOT_KEY).w_full().child(head);

    if computed.show_empty {
        let title = if searching { "No matches" } else { "Nothing needs you" };
        let desc =
            if searching { "Try a different search." } else { "Chats that wait on you or have news show up here." };
        // `<EmptyState inline title description />`.
        root = root.child(
            aiden_ui::components::text::empty_state(title, Some(desc.to_owned()), None, true, p, t)
                .key("inbox-empty")
                .label(title)
                .w_full(),
        );
    } else {
        let mut first = true;
        for sec in MAIN_SECTIONS {
            let rows = computed.section(sec);
            let show_more = sec == InboxSection::Earlier && computed.more_count > 0;
            if rows.is_empty() && !show_more {
                continue;
            }
            let count = (sec == InboxSection::NeedsYou).then_some(computed.needs_you_count);
            let sec_head = el().w_full().min_h(24.0).px(10.0).items_center().child(section_header::<S>(
                &format!("inbox-header-{}", sec.as_str()),
                sec.label(),
                count,
                None,
                None,
                look,
            ));
            let mut body = col().w_full().gap(2.0);
            for item in rows {
                body = body.child(render_row(item));
            }
            if show_more {
                let more_label = format!("Show {} more", computed.more_count);
                let cb = on_show_more.clone();
                body = body.child(
                    row()
                        .key("inbox-show-more")
                        .role("button")
                        .label(more_label.clone())
                        .w_full()
                        .min_h(28.0)
                        .items_center()
                        .px(10.0)
                        .py(4.0)
                        .button_shape()
                        .fill(CLEAR)
                        .hover_fill(p.list_hover)
                        // `active:bg-list-selection`, and a visible keyboard focus like the rows'.
                        .press_fill(p.list_selection)
                        .focus_fill(p.list_selection)
                        .focusable(true)
                        .press_on_return()
                        .child(text(more_label).font(t.small).color(p.text3))
                        .on_press(move |s: &mut S, tx: &mut rune::Tx| cb(s, tx)),
                );
            }
            let mut section_el = col()
                .key(format!("inbox-section-{}", sec.as_str()))
                .role("group")
                .label(sec.label())
                .w_full()
                .child(sec_head)
                .child(body);
            if !first {
                section_el = section_el.pt(8.0);
            }
            first = false;
            root = root.child(section_el);
        }
    }

    let shelf = inbox_working_shelf_el_bounded(
        &computed.working,
        working_collapsed,
        working_max_height,
        on_toggle_working,
        render_row,
        look,
    );
    if separate_shelf {
        (root, shelf)
    } else {
        if let Some(s) = shelf {
            root = root.child(s);
        }
        (root, None)
    }
}
