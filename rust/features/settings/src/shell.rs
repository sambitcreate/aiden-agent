//! The Settings shell (`settings-view.tsx`, `settings-sidebar.tsx`, `settings-page.tsx`):
//! the split view's compact sidebar with Back to app, All settings, the search field (with nested
//! matched tabs/anchors, `MatchText` highlights, listbox/option semantics, polite live count, and
//! row-level hits), roving sidebar navigation, and the content scroll area with the single shared
//! `<h1>` page heading, tab strip, and active page.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use aiden_core::Platform;
use aiden_settings_core::copy::{self, settings_description};
use aiden_settings_core::section::{
    SettingsLocation, available_settings_pages, declared_page_tabs, is_settings_anchor, matching_settings_sections,
    page_for, settings_location, settings_tab_for, settings_tab_label,
};
use aiden_settings_core::{SETTINGS_GROUPS, SettingsPage, SettingsPageId, SettingsSection};
use aiden_shell::roving::{Arrival, RovingAction, RovingItem};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::field::{Focus, ListSearch};
use aiden_ui::components::shell::{SplitEffect, SplitEvent};
use aiden_ui::focus::RING_REACH;
use aiden_ui::typo::weight;
use aiden_ui::{FocusExt, ShapeExt};
use rune::{Cx, El, Key, LiveRegion, ScrollSpec, Span, Tx, col, el, icon, row, text};

use crate::Look;
use crate::host::SettingsHost;
use crate::widgets::{SelectSection, option_key, page_heading};

/// Element keys.
pub const SPLIT_KEY: &str = "settings";
/// The window root (fills the window base) and the leading cluster portaled past the traffic
/// lights (`SplitView`'s `data-leading-cluster`).
pub const SHELL_KEY: &str = "settings-shell";
pub const LEADING_KEY: &str = "settings-leading-cluster";
pub const TOGGLE_KEY: &str = "settings-sidebar-toggle";
pub const HISTORY_BACK_KEY: &str = "settings-history-back";
pub const HISTORY_FORWARD_KEY: &str = "settings-history-forward";
pub const BACK_KEY: &str = "settings-back";
pub const SEARCH_KEY: &str = "settings-search";
pub const SEARCH_LISTBOX_KEY: &str = "settings-search-results";
pub const SEARCH_LIVE_KEY: &str = "settings-search-live";
pub const NAV_KEY: &str = "settings-nav";
/// The sidebar's scroll viewport (back, search and the grouped nav).
pub const SIDEBAR_SCROLL_KEY: &str = "settings-sidebar-scroll";
pub const CONTENT_KEY: &str = aiden_ui::components::settings_subpage::SETTINGS_CONTENT_KEY;
pub const HEADER_KEY: &str = "settings-header";
pub const PAGE_KEY: &str = "settings-page";
pub const PAGE_HEADING_KEY: &str = "settings-page-heading";
pub const PAGE_HEADING_TITLE_KEY: &str = "settings-page-heading-title";
pub const TABS_KEY: &str = "settings-tabs";
pub const PANEL_KEY: &str = "settings-tabpanel";
pub const EMPTY_KEY: &str = "settings-no-match";

/// The top band every column shares (`h-13`).
const HEADER_BAND: f32 = 52.0;

/// `scrollbar-gutter: stable` with `scrollbar-width: thin`: the reserved gutter Chromium leaves
/// in a `ScrollArea` (11 on macOS, 10 on Linux).
const SCROLL_GUTTER: f32 = aiden_ui::components::shell::SCROLLBAR_GUTTER;

const SCROLL_FADE: f32 = aiden_ui::components::shell::SCROLL_EDGE_FADE;
/// Shared split storage keys (`storageKey="aiden-agent"` in `settings-view.tsx` and `chat-layout.tsx`).
pub const SIDEBAR_WIDTH_KEY: &str = "aiden-agent.sidebar-width";
pub const SIDEBAR_COLLAPSED_KEY: &str = "aiden-agent.sidebar-collapsed";

/// A nav row's key.
pub fn nav_key(page: SettingsPageId) -> String {
    format!("settings-nav-{}", page.id())
}

/// A search listbox option's key (`{listboxId}-option-{pageId}-{target}`).
pub fn search_option_key(page: SettingsPageId, target: SettingsSection) -> String {
    format!("{SEARCH_LISTBOX_KEY}-option-{}-{}", page.id(), target.id())
}

/// `NAV_ICONS` (`settings-sidebar.tsx:43-56`): lucide at 18 (`size-4.5`); Memory is the SD-card mark.
pub fn nav_icon(page: SettingsPageId) -> &'static rune::Icon {
    use aiden_icons::lucide as l;
    match page {
        SettingsPageId::Models => &l::BOT,
        SettingsPageId::Subagents => &l::USERS,
        SettingsPageId::Memory => &aiden_icons::MEMORY_CARD,
        SettingsPageId::SkillsConnectors => &l::PUZZLE,
        SettingsPageId::WebMedia => &l::GLOBE,
        SettingsPageId::VoiceSpeech => &l::MIC,
        SettingsPageId::Approvals => &l::ZAP,
        SettingsPageId::DevicesBots => &l::MONITOR_SMARTPHONE,
        SettingsPageId::Connections => &l::LINK_2,
        SettingsPageId::Preferences => &l::SETTINGS,
        SettingsPageId::Notifications => &l::BELL,
        SettingsPageId::StorageAbout => &l::INFO,
    }
}

/// Quiet context cues shown in search mode so similar page titles read clearly at a glance
/// (`SEARCH_SUBTITLES` in `settings-sidebar.tsx:59-62`).
#[must_use]
pub const fn search_subtitle(page: SettingsPageId) -> Option<&'static str> {
    match page {
        SettingsPageId::SkillsConnectors => Some("Skills, MCP connectors & hooks"),
        SettingsPageId::Connections => Some("Paired devices & local apps"),
        _ => None,
    }
}

/// `searchTargetLabel` (`settings-sidebar.tsx:68-71`).
#[must_use]
pub fn search_target_label(page: &SettingsPage, target: SettingsSection) -> &'static str {
    if page.tabs.len() > 1 || is_settings_anchor(target) {
        return settings_tab_label(target);
    }
    target.destination().title
}

/// One sidebar row: a page, its primary section, and every matching tab/anchor for search mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavRow {
    pub page: SettingsPage,
    pub target: SettingsSection,
    pub targets: Vec<SettingsSection>,
}

/// One keyboard-selectable option in the Settings sidebar search listbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SidebarSearchOption {
    pub page_id: SettingsPageId,
    pub target: SettingsSection,
}

impl SidebarSearchOption {
    /// Element key / DOM id for this option.
    #[must_use]
    pub fn key(self) -> String {
        search_option_key(self.page_id, self.target)
    }
}

/// The sidebar's rows for a search (`rows` in `settings-view.tsx:244-247`): every available page,
/// or those a search matches along with all matching tabs and anchors in priority order.
pub fn nav_rows(pages: &[SettingsPage], search: &str, platform: Platform) -> Vec<NavRow> {
    let describe = |s: SettingsSection| settings_description(s, platform);
    let query = search.trim();
    pages
        .iter()
        .filter_map(|page| {
            let targets = matching_settings_sections(page, query, &describe);
            let target = *targets.first()?;
            Some(NavRow { page: page.clone(), target, targets })
        })
        .collect()
}

fn shows_sub_targets(page: &SettingsPage, targets: &[SettingsSection], is_searching: bool) -> bool {
    is_searching
        && targets.iter().any(|&target| is_settings_anchor(target) || search_target_label(page, target) != page.title)
}

/// Flattened `role="option"` sequence for sidebar search keyboard navigation (`searchOptions` in
/// `settings-sidebar.tsx:142-160`), in grouped display order.
#[must_use]
pub fn sidebar_search_options(pages: &[SettingsPage], search: &str, platform: Platform) -> Vec<SidebarSearchOption> {
    if search.trim().is_empty() {
        return Vec::new();
    }
    let rows = nav_rows(pages, search, platform);
    let mut options = Vec::new();
    for group in SETTINGS_GROUPS {
        for item in rows.iter().filter(|r| r.page.group == group) {
            if shows_sub_targets(&item.page, &item.targets, true) {
                for &target in &item.targets {
                    options.push(SidebarSearchOption { page_id: item.page.id, target });
                }
            } else {
                options.push(SidebarSearchOption { page_id: item.page.id, target: item.target });
            }
        }
    }
    options
}

/// Polite screen-reader live announcement for Settings search (`liveAnnouncement` in
/// `settings-sidebar.tsx:183-189`), reporting the total visible matches across pages/tabs/anchors
/// and deduplicated setting rows.
#[must_use]
pub fn search_live_announcement(is_searching: bool, option_count: usize, row_hit_count: usize) -> String {
    if !is_searching {
        return String::new();
    }
    let count = option_count + row_hit_count;
    match count {
        0 => "0 matching settings".to_owned(),
        1 => "1 matching setting".to_owned(),
        n => format!("{n} matching settings"),
    }
}

/// Case-insensitive merged byte ranges in `haystack` for every whitespace-separated term of
/// `query` (`titleRanges` in `renderer/lib/text-match.ts`).
#[must_use]
pub fn title_match_ranges(haystack: &str, query: &str) -> Vec<(usize, usize)> {
    let terms: Vec<String> = query.split_whitespace().map(str::to_lowercase).filter(|t| !t.is_empty()).collect();
    if terms.is_empty() || haystack.is_empty() {
        return Vec::new();
    }
    let chars: Vec<(usize, char)> = haystack.char_indices().collect();
    let lower_chars: Vec<String> = chars.iter().map(|&(_, ch)| ch.to_lowercase().collect()).collect();
    let mut lowered = String::new();
    let mut lower_to_orig_start = Vec::new();
    let mut lower_to_orig_end = Vec::new();
    for (idx, &(orig_start, ch)) in chars.iter().enumerate() {
        let orig_end = orig_start + ch.len_utf8();
        let piece = &lower_chars[idx];
        for _ in 0..piece.len() {
            lower_to_orig_start.push(orig_start);
            lower_to_orig_end.push(orig_end);
        }
        lowered.push_str(piece);
    }
    let mut raw: Vec<(usize, usize)> = Vec::new();
    for term in &terms {
        let mut from = 0;
        while let Some(rel) = lowered[from..].find(term.as_str()) {
            let start_l = from + rel;
            let end_l = start_l + term.len();
            if let (Some(&s), Some(&e)) =
                (lower_to_orig_start.get(start_l), end_l.checked_sub(1).and_then(|i| lower_to_orig_end.get(i)))
                && s < e
            {
                raw.push((s, e));
            }
            from = start_l + term.len().max(1);
        }
    }
    if raw.is_empty() {
        return raw;
    }
    raw.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(raw.len());
    for (start, end) in raw {
        if let Some(last) = merged.last_mut()
            && start <= last.1
        {
            last.1 = last.1.max(end);
        } else {
            merged.push((start, end));
        }
    }
    merged
}

/// Renders `label` with `<MatchText>` bold/accented spans for matched query terms.
fn match_text_el(label: &str, query: &str, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let ranges = title_match_ranges(label, query);
    if ranges.is_empty() {
        return text(label.to_owned()).font(t.regular).color(p.text).truncate().min_w(0.0);
    }
    let spans: Vec<Span> =
        ranges.into_iter().map(|(s, e)| Span::new(s, e).weight(weight::SEMIBOLD).color(p.match_text)).collect();
    rune::rich(label.to_owned(), spans).font(t.regular).color(p.text).truncate().min_w(0.0)
}

/// The page that holds `section` on this host (or the first page).
pub fn active_page(pages: &[SettingsPage], section: SettingsSection) -> Option<&SettingsPage> {
    let id = page_for(section).id;
    pages.iter().find(|p| p.id == id).or_else(|| pages.first())
}

/// `open(target)`: moves Settings to a section, replacing the history entry, and puts the
/// content back at the top.
pub fn open_section(host: &mut dyn SettingsHost, section: SettingsSection, tx: &mut Tx) {
    enter_section(host, section);
    // A page opens at its top. Anchored spots (Bot bubbles on Bots, Links and Experiments on Preferences)
    // scroll themselves into view instead once mounted, and in one commit Rune's explicit offset
    // would win over that jump.
    let anchors = [
        crate::bot_bubbles::bubbles_anchor_key(host),
        crate::appearance::links_anchor_key(host),
        crate::appearance::experiments_anchor_key(host),
    ];
    if anchors.iter().all(Option::is_none) {
        tx.scroll_to_instant(CONTENT_KEY, 0.0, 0.0);
    }
}

/// Selects a destination from the sidebar: opens the section, and if the sidebar is currently a
/// compact overlay drawer, collapses it and moves focus to the destination page's `<h1>` heading
/// (`handleSelect` + `focusHeadingAfterCompactClose` in `settings-sidebar.tsx` / `settings-view.tsx`).
pub fn select_from_sidebar(host: &mut dyn SettingsHost, section: SettingsSection, tx: &mut Tx) {
    let was_compact_open = host.settings_ui().split.compact_open();
    open_section(host, section, tx);
    if was_compact_open {
        split_event(host, SplitEvent::SetCollapsed(true), tx);
        tx.focus(PAGE_HEADING_TITLE_KEY, false);
    }
}

/// Opens `section` without moving the content: what [`open_section`], a jump to a row and a
/// navigation to a Settings route share. The section that was open is left first.
pub fn enter_section(host: &mut dyn SettingsHost, section: SettingsSection) {
    let location: SettingsLocation = settings_location(section, true, host.now_ms());
    if host.settings_ui().section == section {
        let ui = host.settings_ui_mut();
        // Choosing the section again returns to its page (`#1073` M3, #1189).
        ui.close_subpages();
        ui.workspace_return = None;
        ui.reveal.clear();
        ui.open_select = None;
        ui.memory_workspace_menu_open = false;
        ui.open_hint.close();
    } else {
        crate::leave_section(host);
    }
    let ui = host.settings_ui_mut();
    ui.section = section;
    ui.anchor = location.anchor;
    if section == SettingsSection::Limits {
        // `SettingsDisclosure defaultOpen`: saved model budgets open the form on mount.
        crate::limits::sync_disclosure(host);
    }
    host.settings_navigated(location);
}

fn search_access<H: SettingsHost>(host: &mut H) -> &mut rune::TextEdit {
    &mut host.settings_ui_mut().search
}

fn set_search_focus(host: &mut dyn SettingsHost, on: bool) {
    host.settings_ui_mut().search_focused = on;
}

/// Applies a split event and its effects: persistence through the host, focus moves.
pub fn split_event(s: &mut dyn SettingsHost, event: SplitEvent, tx: &mut Tx) {
    let ui = s.settings_ui_mut();
    let effects = ui.split.step(&mut ui.layers, event);
    for effect in effects {
        match effect {
            SplitEffect::PersistCollapsed(c) => {
                s.persist_sidebar(SIDEBAR_COLLAPSED_KEY, if c { "1" } else { "0" }.to_owned());
            }
            SplitEffect::PersistWidth(w) => s.persist_sidebar(SIDEBAR_WIDTH_KEY, format!("{}", w.round())),
            SplitEffect::FocusToggle | SplitEffect::FocusFirstControl => tx.focus_when_shown(SEARCH_KEY, true),
            SplitEffect::RestoreFocus => tx.return_focus(BACK_KEY, tx.focus_visible()),
        }
    }
}

/// The window resized: updates the Settings split view's compact breakpoint.
pub fn set_viewport(s: &mut dyn SettingsHost, viewport_w: f32, tx: &mut Tx) {
    split_event(s, SplitEvent::Viewport(viewport_w), tx);
}

/// The shell: `view(host, cx)` for the app's root.
pub fn view<H: SettingsHost + 'static>(host: &H, cx: &Cx<H>) -> El {
    let look = host.settings_look_for_cx(cx.system_contrast(), cx.render_tier());
    shell(host, &look)
}

/// The shell with an explicit look.
pub fn shell<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let ui = host.settings_ui();
    let on_event: aiden_ui::components::shell::SplitHandler<H> =
        Rc::new(|s: &mut H, event: SplitEvent, tx: &mut Tx| split_event(s, event, tx));
    let split = ui.split.view(SPLIT_KEY, sidebar(host, look), content(host, look), on_event, &look.m, &look.p);
    // The window base under the split (`html, body { background: var(--window-base) }`), and the
    // leading cluster `SplitView` portals after the page: sidebar toggle, back and forward.
    let mut root =
        col().key(SHELL_KEY).w_full().h_full().fill(look.p.window_base).child(split).child(leading_cluster(host, look));
    let viewport = (host.viewport_width(), host.settings_viewport_height());
    root = root.children(crate::about::diagnostics_overlays(host, look, viewport));
    root = root.children(crate::about::reset_overlay(host, look, viewport));
    root = root.children(crate::approval_rules::overlays(host, look, viewport));
    root = root.children(crate::app_controls::overlays(host, look));
    root = root.children(crate::computer_use::overlays(host, look, viewport));
    root = root.children(crate::hooks::overlays(host, look));
    root = root.children(crate::mcp::view::overlays(host, look));
    root = root.children(crate::skills::overlays(host, look));
    root = root.children(section_overlays(host, look));
    root = root.children(crate::image_generation::overlays(host, look, viewport));
    if let Some(sheet) = crate::about::usage_sheet_overlay(host, look, viewport) {
        root = root.child(sheet);
    }
    root
}

fn hash_look_color(h: &mut impl Hasher, c: rune::Color) {
    [c.r.to_bits(), c.g.to_bits(), c.b.to_bits(), c.a.to_bits()].hash(h);
}

fn hash_settings_look(h: &mut impl Hasher, look: &Look) {
    let p = &look.p;
    p.dark.hash(h);
    p.settled_software.hash(h);
    for c in [
        p.text,
        p.toolbar_icon,
        p.text2,
        p.text3,
        p.text4,
        p.background,
        p.sidebar,
        p.popover,
        p.context_bar,
        p.control,
        p.control_hover,
        p.control_active,
        p.input,
        p.well,
        p.list_hover,
        p.list_selection,
        p.border_field,
        p.separator,
        p.accent,
        p.accent_text,
        p.accent_foreground,
        p.match_text,
        p.fill_accent.rest,
        p.fill_accent.foreground,
        p.fill_accent.hover,
        p.fill_accent.active,
        p.focus_ring,
        p.glass,
        p.window_base,
    ] {
        hash_look_color(h, c);
    }
    look.t.ui_font_size.to_bits().hash(h);
    for s in [&look.t.regular, &look.t.large_strong, &look.t.small, &look.t.small_strong, &look.t.button, &look.t.mini]
    {
        s.size.to_bits().hash(h);
        s.weight.to_bits().hash(h);
        s.line_height.to_bits().hash(h);
        std::mem::discriminant(&s.family).hash(h);
    }
    look.m.reduced.hash(h);
}

fn settings_leading_cluster_stamp<H: SettingsHost + 'static>(host: &H, look: &Look) -> u64 {
    let mut h = DefaultHasher::new();
    hash_settings_look(&mut h, look);
    host.settings_ui().split.state().collapsed.hash(&mut h);
    host.history().hash(&mut h);
    std::mem::discriminant(&host.platform()).hash(&mut h);
    h.finish()
}

fn settings_sidebar_stamp<H: SettingsHost + 'static>(host: &H, look: &Look) -> u64 {
    let mut h = DefaultHasher::new();
    hash_settings_look(&mut h, look);
    let ui = host.settings_ui();
    ui.search.hash(&mut h);
    ui.search_focused.hash(&mut h);
    ui.search_active_index.hash(&mut h);
    ui.workspace_return.hash(&mut h);
    ui.split.compact_open().hash(&mut h);
    std::mem::discriminant(&ui.section).hash(&mut h);
    let caps = host.settings_capabilities();
    (caps.computer_use, caps.devices, caps.bot_computers, caps.hooks, caps.mcp_server, caps.gemini_live, caps.bots)
        .hash(&mut h);
    for page in available_settings_pages(&caps) {
        std::mem::discriminant(&page.id).hash(&mut h);
        page.tabs.len().hash(&mut h);
        page.anchors.len().hash(&mut h);
    }
    std::mem::discriminant(&host.platform()).hash(&mut h);
    if !ui.search.text.trim().is_empty() {
        // The matching rows list the shortcuts this host has.
        use aiden_keymap::CommandCapability as C;
        [C::DesignMode, C::DesignLive, C::CreateImages].map(|c| host.command_capability(c)).hash(&mut h);
    }
    h.finish()
}

/// The leading cluster past the traffic lights: the sidebar toggle (`aria-pressed` while open),
/// then history back/forward. Reaching an end leaves the button disabled, as React's router
/// history does.
fn leading_cluster<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let stamp = settings_leading_cluster_stamp(host, look);
    rune::region_with(LEADING_KEY, stamp, || leading_cluster_body(host, look))
}

fn leading_cluster_body<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let collapsed = host.settings_ui().split.state().collapsed;
    let (back, forward) = host.history();
    let label = if collapsed { "Show sidebar" } else { "Hide sidebar" };
    let (p, t) = (&look.p, &look.t);
    let toggle = Button::<H>::new(TOGGLE_KEY, label)
        .variant(Variant::Bar)
        .size(Size::Small)
        .icon(&aiden_icons::lucide::PANEL_LEFT)
        .icon_only()
        .reduced(look.m.reduced)
        .on_press(|s: &mut H, tx: &mut Tx| split_event(s, SplitEvent::Toggle, tx))
        .build(p, t)
        .checked(!collapsed)
        .help(format!("Toggle sidebar ({})", if host.platform() == Platform::MacOs { "⌘B" } else { "Ctrl+B" }));
    let history = |key: &str, label: &str, glyph: &'static rune::Icon, available: bool, direction: i32| {
        Button::<H>::new(key.to_owned(), label)
            .variant(Variant::Bar)
            .size(Size::Small)
            .icon(glyph)
            .icon_only()
            .reduced(look.m.reduced)
            .disabled(!available)
            .on_press(move |s: &mut H, tx: &mut Tx| s.traverse(direction, tx))
            .build(p, t)
            .help(label.to_owned())
    };
    row()
        .key(LEADING_KEY)
        .absolute(if host.platform() == Platform::MacOs { 90.0 } else { 12.0 }, 0.0)
        .h(HEADER_BAND)
        .items_center()
        .gap(2.0)
        .paint_order(40)
        .child(toggle)
        .child(history(HISTORY_BACK_KEY, "Go back", &aiden_icons::lucide::ARROW_LEFT, back, -1))
        .child(history(HISTORY_FORWARD_KEY, "Go forward", &aiden_icons::lucide::ARROW_RIGHT, forward, 1))
}

/// The sidebar column (`px-2.5 pb-3` compact layout per #1140/#1138).
pub fn sidebar<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let stamp = settings_sidebar_stamp(host, look);
    rune::region_with("settings-sidebar", stamp, || sidebar_body(host, look))
}

fn sidebar_body<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = host.settings_ui();
    let caps = host.settings_capabilities();
    let pages = available_settings_pages(&caps);
    let query = ui.search.text.trim();
    let is_searching = !query.is_empty();
    let rows = nav_rows(&pages, query, host.platform());
    let active = active_page(&pages, ui.section).map(|p| p.id);

    let search_options = sidebar_search_options(&pages, query, host.platform());
    let index = is_searching.then(|| crate::search::search_index(host));
    let row_results = index.as_ref().map(|idx| idx.search(query));
    let dup_skip = crate::search::duplicate_row_keys(&search_options, &pages);
    let deduped_rows = row_results
        .as_ref()
        .map(|res| crate::search::deduped_row_hits(res, &search_options, &pages))
        .unwrap_or_default();
    let unified_count = search_options.len() + deduped_rows.len();
    let active_opt_idx = if is_searching && !search_options.is_empty() && unified_count > 0 {
        let idx = if ui.search_active_query == query { ui.search_active_index } else { 0 };
        Some(idx.min(unified_count - 1))
    } else {
        None
    };
    let active_opt_key = active_opt_idx.map(|idx| {
        if idx < search_options.len() {
            search_options[idx].key()
        } else {
            crate::search::hit_key(&deduped_rows[idx - search_options.len()])
        }
    });

    let back_label =
        ui.workspace_return.as_ref().map_or_else(|| copy::shell::BACK_TO_APP.to_owned(), |ctx| ctx.back_label());
    let back = row()
        .key(BACK_KEY)
        .role("button")
        .label(back_label.clone())
        .focusable(true)
        .items_center()
        .gap(10.0)
        .min_h(32.0)
        .px(8.0)
        .mb(4.0)
        .button_shape()
        .hover_fill(p.control_hover)
        .press_fill(p.control_active)
        .focus_default(p)
        .child(icon(&aiden_icons::lucide::CHEVRON_LEFT, 18.0).color(p.text2))
        .child(text(back_label).font(t.regular).color(p.text2).truncate().min_w(0.0))
        .on_press(|s: &mut H, tx: &mut Tx| {
            let return_ctx = s.settings_ui_mut().workspace_return.take();
            crate::leave_section(s);
            s.leave_settings(tx);
            if let Some(ctx) = return_ctx {
                s.reopen_workspace_settings(ctx, tx);
            }
        });

    let header = row()
        .items_center()
        .gap(10.0)
        .min_h(32.0)
        .px(8.0)
        .mb(10.0)
        .child(icon(&aiden_icons::lucide::LIST_FILTER, 18.0).color(p.text))
        .child(text(copy::shell::ALL_SETTINGS).font(t.large_strong).color(p.text));

    // The page, tab and anchor results are the listbox; without one, nothing is expanded.
    let has_listbox = is_searching && !rows.is_empty();
    let listbox_binding = has_listbox.then_some((SEARCH_LISTBOX_KEY, active_opt_key.as_deref()));
    let search = ListSearch {
        key: SEARCH_KEY,
        noun: copy::shell::SEARCH_NOUN,
        placeholder: Some(copy::shell::SEARCH_PLACEHOLDER),
        aria_label: None,
        edit: &ui.search,
        access: search_access::<H>,
        full_width: true,
        clearable: true,
        clear_label: None,
        focus: Focus { focused: ui.search_focused, set: |host: &mut H, value: bool| set_search_focus(host, value) },
    }
    .build_combobox(listbox_binding, p, t);
    // The input's keys, not the Clear button's: Escape clears the query and leaves the field; the
    // arrows and Enter drive the results. Home and End stay with the text.
    let search = col().mb(14.0).child(search).on_key_preview(|s: &mut H, ev: &rune::KeyEvent, tx: &mut Tx| {
        if !s.settings_ui().search_focused {
            return false;
        }
        if ev.key != Key::Escape {
            return crate::search::search_field_key(s, ev, tx);
        }
        let ui = s.settings_ui_mut();
        ui.search.clear();
        ui.search_active_index = 0;
        ui.search_active_query.clear();
        tx.blur();
        true
    });

    let unified_hits_binding = (!search_options.is_empty()).then_some((search_options.len(), active_opt_idx));
    let hits =
        row_results.as_ref().and_then(|res| crate::search::hits::<H>(res, &dup_skip, unified_hits_binding, look));
    let (listbox_hits, trailing_hits) = if has_listbox { (hits, None) } else { (None, hits) };

    let live_text = search_live_announcement(is_searching, search_options.len(), deduped_rows.len());
    let live_region =
        text(live_text).key(SEARCH_LIVE_KEY).role("status").live_region(LiveRegion::Polite).size(0.0, 0.0).opacity(0.0);

    let mut nav = col().key(NAV_KEY).role("navigation").label(copy::shell::NAV_LABEL).w_full();
    if has_listbox {
        let mut listbox =
            col().key(SEARCH_LISTBOX_KEY).role("listbox").label("Settings search results").w_full().gap(14.0);
        let mut opt_cursor = 0usize;
        for group in SETTINGS_GROUPS {
            let items: Vec<&NavRow> = rows.iter().filter(|r| r.page.group == group).collect();
            if items.is_empty() {
                continue;
            }
            let mut list = col().w_full().gap(2.0);
            for item in items {
                let sub = shows_sub_targets(&item.page, &item.targets, true);
                if sub {
                    list = list.child(search_parent_with_subtargets::<H>(
                        item,
                        query,
                        ui.section,
                        &mut opt_cursor,
                        active_opt_idx,
                        look,
                    ));
                } else {
                    let my_idx = opt_cursor;
                    let is_active = active_opt_idx == Some(my_idx);
                    opt_cursor += 1;
                    list = list.child(search_single_option::<H>(
                        item,
                        query,
                        active == Some(item.page.id),
                        my_idx,
                        is_active,
                        look,
                    ));
                }
            }
            listbox = listbox.child(
                col()
                    .role("group")
                    .label(group.title())
                    .w_full()
                    .child(text(group.title()).font(t.small_strong).color(p.text3).px(10.0).mb(6.0))
                    .child(list),
            );
        }
        nav = nav.child(listbox.children(listbox_hits));
    } else if !is_searching {
        let nav_order: Rc<[RovingItem]> = SETTINGS_GROUPS
            .iter()
            .flat_map(|g| rows.iter().filter(move |r| r.page.group == *g))
            .map(|r| RovingItem::new(nav_key(r.page.id), r.page.title).current(active == Some(r.page.id)))
            .collect();
        let mut groups_col =
            col().w_full().gap(14.0).focus_group().on_focus_within_change(|s: &mut H, inside: bool, _tx: &mut Tx| {
                if !inside {
                    s.settings_ui_mut().nav_roving.focus_out();
                }
            });
        for group in SETTINGS_GROUPS {
            let items: Vec<&NavRow> = rows.iter().filter(|r| r.page.group == group).collect();
            if items.is_empty() {
                continue;
            }
            let mut list = col().w_full().gap(2.0);
            for item in items {
                let selected = active == Some(item.page.id);
                list = list.child(nav_row::<H>(item, selected, nav_order.clone(), look));
            }
            groups_col = groups_col.child(
                col()
                    .w_full()
                    .child(text(group.title()).font(t.small_strong).color(p.text3).px(10.0).mb(6.0))
                    .child(list),
            );
        }
        nav = nav.child(groups_col);
    }

    if rows.is_empty() && trailing_hits.is_none() {
        nav =
            nav.child(col().key(EMPTY_KEY).w_full().px(10.0).py(8.0).child(
                text(copy::shell::no_match(query)).font(t.small.lh(t.small.size * 1.625)).color(p.text3).wrap(),
            ));
    }

    col().key("settings-sidebar").w_full().h_full().child(row().h(HEADER_BAND).w_full()).child(
        p.apply_scroll_edge_fade(
            col().key(SIDEBAR_SCROLL_KEY).w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec { stick_bottom: false }),
            SCROLL_FADE,
        )
        .pr(SCROLL_GUTTER)
        // `-mt-1 pt-1`: room for Back to app's focus ring.
        .mt(-RING_REACH)
        .pt(RING_REACH)
        .child(
            col()
                .w_full()
                .px(10.0)
                .pb(12.0)
                .child(back)
                .child(header)
                .child(search)
                .child(live_region)
                .child(nav)
                .children(trailing_hits),
        ),
    )
}

fn nav_row<H: SettingsHost + 'static>(item: &NavRow, selected: bool, nav_order: Rc<[RovingItem]>, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let target = item.target;
    let (key, focused_key) = (nav_key(item.page.id), nav_key(item.page.id));
    let mut r = row()
        .key(key.clone())
        .role("button")
        .label(item.page.title)
        .focus_selected(selected)
        .focusable(true)
        .w_full()
        .min_h(36.0)
        .items_center()
        .gap(10.0)
        .px(10.0)
        .py(6.0)
        .button_shape()
        .fill(if selected { p.list_selection } else { aiden_ui::pal::CLEAR })
        .hover_fill(if selected { p.list_selection } else { p.list_hover })
        .press_fill(p.list_selection)
        .focus_fill(p.list_selection)
        .no_focus_ring()
        .child(icon(nav_icon(item.page.id), 18.0).color(p.text2))
        .child(text(item.page.title).font(t.regular).color(p.text).truncate().min_w(0.0))
        .on_press(move |s: &mut H, tx: &mut Tx| {
            if !tx.focus_visible() {
                s.settings_ui_mut().nav_roving.pointer_down();
            }
            select_from_sidebar(s, target, tx);
        })
        .on_focus_change(move |s: &mut H, on: bool, tx: &mut Tx| {
            if on {
                let modality = tx.focus_visible().then_some(Arrival::Keyboard);
                s.settings_ui_mut().nav_roving.focus_in(&focused_key, modality);
            }
        })
        // `useRovingRows`: arrows stop at the ends, Home and End jump, letters find a page.
        .on_key(move |s: &mut H, ev: &rune::KeyEvent, tx: &mut Tx| {
            let now = tx.clock() * 1_000.0;
            match s.settings_ui_mut().nav_roving.key(&nav_order, &key, ev, false, now) {
                RovingAction::Ignored | RovingAction::Toggle(_) => false,
                RovingAction::Consumed => true,
                RovingAction::Focus(next) => {
                    tx.scroll_into_view(next.clone());
                    tx.focus(next, true);
                    true
                }
            }
        });
    if selected {
        r = r.current(rune::Current::Page);
    }
    r
}

fn search_page_label_col(page: &SettingsPage, query: &str, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let mut col_el = col().min_w(0.0).grow(1.0).child(match_text_el(page.title, query, look));
    if let Some(subtitle) = search_subtitle(page.id) {
        col_el = col_el.child(text(subtitle).font(t.small).color(p.text2).truncate().min_w(0.0));
    }
    col_el
}

fn search_single_option<H: SettingsHost + 'static>(
    item: &NavRow,
    query: &str,
    is_current_page: bool,
    option_index: usize,
    is_keyboard_active: bool,
    look: &Look,
) -> El {
    let p = &look.p;
    let target = item.target;
    let mut btn = row()
        .key(search_option_key(item.page.id, target))
        .role("option")
        .label(item.page.title)
        .a11y_selected(is_keyboard_active)
        .tab_index(-1)
        .w_full()
        .min_h(36.0)
        .items_center()
        .gap(10.0)
        .px(10.0)
        .py(6.0)
        .button_shape()
        .fill(if is_keyboard_active { p.list_selection } else { aiden_ui::pal::CLEAR })
        .hover_fill(if is_keyboard_active { p.list_selection } else { p.list_hover })
        .press_fill(p.list_selection)
        .focus_fill(p.list_selection)
        .no_focus_ring()
        .child(icon(nav_icon(item.page.id), 18.0).color(p.text2))
        .child(search_page_label_col(&item.page, query, look))
        .on_hover(move |s: &mut H| {
            let ui = s.settings_ui_mut();
            ui.search_active_query = ui.search.text.trim().to_owned();
            ui.search_active_index = option_index;
        })
        .on_press(move |s: &mut H, tx: &mut Tx| select_from_sidebar(s, target, tx));
    if let Some(subtitle) = search_subtitle(item.page.id) {
        btn = btn.description(subtitle);
    }
    if is_current_page {
        btn = btn.current(rune::Current::Page);
    }
    btn
}

fn search_parent_with_subtargets<H: SettingsHost + 'static>(
    item: &NavRow,
    query: &str,
    active_section: SettingsSection,
    opt_cursor: &mut usize,
    active_opt_idx: Option<usize>,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let primary = item.target;
    // A heading for its options that still opens the page's first match on a click.
    let parent = row()
        .key(nav_key(item.page.id))
        .w_full()
        .min_h(36.0)
        .items_center()
        .gap(10.0)
        .px(10.0)
        .py(6.0)
        .button_shape()
        .hover_fill(p.list_hover)
        .press_fill(p.list_selection)
        .child(icon(nav_icon(item.page.id), 18.0).color(p.text2))
        .child(search_page_label_col(&item.page, query, look))
        .on_press(move |s: &mut H, tx: &mut Tx| select_from_sidebar(s, primary, tx))
        .role("presentation")
        .focusable(false);

    let mut sub_list = col().w_full().pl(20.0).gap(2.0);
    for &target in &item.targets {
        let my_idx = *opt_cursor;
        let is_keyboard_active = active_opt_idx == Some(my_idx);
        *opt_cursor += 1;
        let is_current = active_section == target;
        let label = search_target_label(&item.page, target);
        let is_anchor = is_settings_anchor(target);
        let is_tab = !is_anchor && item.page.tabs.len() > 1;
        let badge_text = if is_tab { "Tab" } else { "Section" };
        let glyph = if is_tab { &aiden_icons::lucide::PANEL_TOP } else { &aiden_icons::lucide::HASH };
        let glyph_ink = if is_keyboard_active { p.accent_text } else { p.text3 };
        let mut opt = row()
            .key(search_option_key(item.page.id, target))
            .role("option")
            .label(format!("{}: {label}, {badge_text}", item.page.title))
            .a11y_selected(is_keyboard_active)
            .tab_index(-1)
            .w_full()
            .min_h(32.0)
            .items_center()
            .justify_between()
            .gap(8.0)
            .px(10.0)
            .py(6.0)
            .button_shape()
            .fill(if is_keyboard_active { p.list_selection } else { aiden_ui::pal::CLEAR })
            .hover_fill(if is_keyboard_active { p.list_selection } else { p.list_hover })
            .press_fill(p.list_selection)
            .focus_fill(p.list_selection)
            .no_focus_ring()
            .child(
                row()
                    .min_w(0.0)
                    .grow(1.0)
                    .items_center()
                    .gap(8.0)
                    .child(icon(glyph, 14.0).color(glyph_ink).a11y_hidden())
                    .child(match_text_el(label, query, look)),
            )
            .child(text(badge_text).font(t.mini).color(p.text3).nowrap())
            .on_hover(move |s: &mut H| {
                let ui = s.settings_ui_mut();
                ui.search_active_query = ui.search.text.trim().to_owned();
                ui.search_active_index = my_idx;
            })
            .on_press(move |s: &mut H, tx: &mut Tx| select_from_sidebar(s, target, tx));
        if let Some(subtitle) = search_subtitle(item.page.id) {
            opt = opt.description(subtitle);
        }
        if is_current {
            opt = opt.current(rune::Current::Page);
        }
        sub_list = sub_list.child(opt);
    }
    col().w_full().gap(2.0).child(parent).child(sub_list)
}

/// The content scroll area (`max-w-5xl px-5 py-6`, scroll title “Settings”): the `h-13` toolbar
/// with the “Settings” heading over a `ScrollArea` that reserves the thin scrollbar's gutter.
pub fn content<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let caps = host.settings_capabilities();
    let pages = available_settings_pages(&caps);
    let section = host.settings_ui().section;
    let body = match active_page(&pages, section) {
        Some(page) => settings_page(host, page, section, look),
        None => el(),
    };
    let header = row().key(HEADER_KEY).h(HEADER_BAND).w_full().items_center().gap(12.0).px(16.0).child(row()).child(
        text(copy::shell::SCROLL_TITLE)
            .role("heading")
            .level(1)
            .label(copy::shell::SCROLL_TITLE)
            .font(t.strong_plain)
            .color(p.text)
            .truncate(),
    );
    let scroll = look
        .p
        .apply_scroll_edge_fade(
            col().key(CONTENT_KEY).w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec { stick_bottom: false }),
            SCROLL_FADE,
        )
        .pr(SCROLL_GUTTER)
        .child(col().w_full().items_center().child(col().w_full().max_w(1024.0).px(20.0).py(24.0).child(body)));
    col().w_full().h_full().child(header).child(scroll)
}

/// Whether a subpage is open: a connector, the search providers, or one a registered page has.
pub fn subpage_open<H: SettingsHost>(host: &H, section: SettingsSection) -> bool {
    match section {
        SettingsSection::Mcp => crate::mcp::open_connector(host).is_some(),
        SettingsSection::Websearch => crate::web_search::view::providers_open(host),
        _ => host.page_registry().is_some_and(|registry| registry.subpage_open(host, section)),
    }
}

/// `SettingsPage`: owns the single shared `<h1>` heading and description catalog for every
/// destination (#1137), followed by the tab strip and active section body. An open subpage has its
/// own heading and takes the place of all three (#1189).
pub fn settings_page<H: SettingsHost + 'static>(
    host: &H,
    page: &SettingsPage,
    section: SettingsSection,
    look: &Look,
) -> El {
    let active_tab = settings_tab_for(&page.tabs, section);
    let description = settings_description(active_tab, host.platform());
    let select: SelectSection<H> = Rc::new(|s: &mut H, next, tx| open_section(s, next, tx));
    let body = section_body(host, page, section, look);
    let column = col().key(PAGE_KEY).w_full().min_w(0.0).pb(28.0);
    let column = if subpage_open(host, section) {
        column.child(body)
    } else {
        column
            .child(page_heading(PAGE_HEADING_KEY, page.title, Some(&description), look))
            .child(page_tabs(page, section, body, select, look))
    };
    column.children(crate::reveal::light(host, look))
}

/// The active section's page (`origin/main` 12-page dispatch).
pub fn section_body<H: SettingsHost + 'static>(
    host: &H,
    page: &SettingsPage,
    section: SettingsSection,
    look: &Look,
) -> El {
    let from_registry =
        |id: SettingsPageId| host.page_registry().and_then(|r| r.get(id)).map(|v| v(host, section, look));
    match page.id {
        SettingsPageId::Models => match section {
            SettingsSection::Limits => {
                from_registry(SettingsPageId::Models).unwrap_or_else(|| crate::limits::page(host, look))
            }
            _ => from_registry(SettingsPageId::Models).unwrap_or_else(el),
        },
        SettingsPageId::Subagents => match section {
            SettingsSection::SubagentModels => crate::subagents::models_page(host, look),
            SettingsSection::Subagents => crate::subagents::agents_body(host, look),
            SettingsSection::SubagentWatchdog => crate::subagents::watchdog_page(host, look),
            _ => crate::subagents::models_page(host, look),
        },
        SettingsPageId::Memory => {
            from_registry(SettingsPageId::Memory).unwrap_or_else(|| crate::memory::page(host, look))
        }
        SettingsPageId::SkillsConnectors => match section {
            SettingsSection::Mcp => crate::mcp::page(host, look),
            SettingsSection::Hooks => crate::hooks::page(host, look),
            _ => crate::skills::page(host, look),
        },
        SettingsPageId::WebMedia => match section {
            SettingsSection::ImageGeneration => crate::image_generation::page(host, look),
            _ => crate::web_search::body(host, look),
        },
        SettingsPageId::VoiceSpeech => from_registry(SettingsPageId::VoiceSpeech).unwrap_or_else(el),
        SettingsPageId::Approvals => match section {
            SettingsSection::AppControls => crate::app_controls::page(host, look),
            SettingsSection::ScheduledTasks => from_registry(SettingsPageId::Approvals).unwrap_or_else(el),
            _ => crate::approvals::page(host, look),
        },
        SettingsPageId::DevicesBots => match section {
            SettingsSection::ComputerUse => crate::computer_use::page(host, look),
            SettingsSection::Bots | SettingsSection::BotBubbles => crate::bot_bubbles::page(host, look),
            SettingsSection::BotComputers => crate::bot_computers::body(host, look),
            SettingsSection::Simulator => from_registry(SettingsPageId::DevicesBots).unwrap_or_else(el),
            _ => crate::computer_use::page(host, look),
        },
        SettingsPageId::Connections => match section {
            SettingsSection::PeerHosts => crate::remote_access::peer_hosts_body(host, look),
            SettingsSection::OtherApps => from_registry(SettingsPageId::Connections).unwrap_or_else(el),
            _ => crate::remote_access::body(host, look),
        },
        SettingsPageId::Preferences => match section {
            SettingsSection::Shortcut => crate::shortcuts::page(host, look),
            _ => crate::appearance::page(host, look),
        },
        SettingsPageId::Notifications => crate::notifications::page(host, look),
        SettingsPageId::StorageAbout => match section {
            SettingsSection::Storage => from_registry(SettingsPageId::StorageAbout).unwrap_or_else(el),
            _ => crate::about::page(host, look),
        },
    }
}

/// The dialogs of the section on screen whose page leaves them to the shell.
fn section_overlays<H: SettingsHost + 'static>(host: &H, look: &Look) -> Vec<El> {
    let pages = available_settings_pages(&host.settings_capabilities());
    let section = host.settings_ui().section;
    if active_page(&pages, section).is_none() {
        return Vec::new();
    }
    match section {
        SettingsSection::Subagents => crate::subagents::agents_overlays(host, look),
        SettingsSection::Websearch => crate::web_search::overlays(host, look).into_iter().collect(),
        SettingsSection::BotComputers => crate::bot_computers::overlays(host, look),
        SettingsSection::PeerHosts => crate::remote_access::peer_hosts_overlays(host, look),
        SettingsSection::RemoteAccess => crate::remote_access::overlays(host, look),
        _ => Vec::new(),
    }
}

/// `SettingsPageTabs`: a merged page's tablist (named by the page, looping arrows, selection
/// following focus) and the selected panel, named by its tab; a page with one tab renders only
/// its content.
pub fn page_tabs<S: 'static>(
    page: &SettingsPage,
    section: SettingsSection,
    body: El,
    select: SelectSection<S>,
    look: &Look,
) -> El {
    if page.tabs.len() < 2 {
        if declared_page_tabs(page.id).len() > 1 {
            return col().key(PANEL_KEY).role("tabpanel").label(settings_tab_label(page.tabs[0])).w_full().child(body);
        }
        return body;
    }
    let (p, t) = (&look.p, &look.t);
    let tab = settings_tab_for(&page.tabs, section);
    let tabs: Rc<[SettingsSection]> = page.tabs.iter().copied().collect();
    let mut list = row()
        .key(TABS_KEY)
        .role("tablist")
        .label(page.title)
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .mb(28.0)
        .flex_wrap()
        .focus_group();
    for (i, item) in page.tabs.iter().copied().enumerate() {
        let selected = item == tab;
        let sel = select.clone();
        let keys = tabs.clone();
        let roving = select.clone();
        let mut trigger = el()
            .key(option_key(TABS_KEY, item.id()))
            .role("tab")
            .label(settings_tab_label(item))
            .focus_selected(selected)
            .focusable(true)
            .h(28.0)
            .px(12.0)
            .items_center()
            .button_shape()
            .fill(if selected { p.control } else { aiden_ui::pal::CLEAR })
            .hover_fill(p.control)
            .focus_default(p)
            .child(text(settings_tab_label(item)).font(t.button).color(if selected { p.text } else { p.text2 }))
            .on_press(move |s: &mut S, tx: &mut Tx| sel(s, item, tx))
            .on_key(move |s: &mut S, ev: &rune::KeyEvent, tx: &mut Tx| {
                let n = keys.len();
                if ev.mods.cmd || ev.mods.alt || ev.mods.ctrl {
                    return false;
                }
                let next = match ev.key {
                    Key::Right => (i + 1) % n,
                    Key::Left => (i + n - 1) % n,
                    Key::Home => 0,
                    Key::End => n - 1,
                    _ => return false,
                };
                roving(s, keys[next], tx);
                tx.focus(option_key(TABS_KEY, keys[next].id()), true);
                true
            });
        if selected {
            trigger = trigger.controls(PANEL_KEY);
        }
        list = list.child(trigger);
    }
    col()
        .w_full()
        .child(list)
        .child(col().key(PANEL_KEY).role("tabpanel").label(settings_tab_label(tab)).w_full().child(body))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn look_stamp(look: &Look) -> u64 {
        let mut h = DefaultHasher::new();
        hash_settings_look(&mut h, look);
        h.finish()
    }

    #[test]
    fn title_match_ranges_merges_overlapping_terms() {
        assert_eq!(title_match_ranges("Skills & Connectors", "connect skills"), vec![(0, 6), (9, 16)]);
        assert_eq!(title_match_ranges("Bot bubbles", "bot bub"), vec![(0, 3), (4, 7)]);
        assert!(title_match_ranges("Memory", "   ").is_empty());
    }

    #[test]
    fn search_live_announcement_formats_singular_plural_and_zero() {
        assert_eq!(search_live_announcement(false, 5, 5), "");
        assert_eq!(search_live_announcement(true, 0, 0), "0 matching settings");
        assert_eq!(search_live_announcement(true, 1, 0), "1 matching setting");
        assert_eq!(search_live_announcement(true, 3, 1), "4 matching settings");
        assert_eq!(search_live_announcement(true, 0, 2), "2 matching settings");
    }

    #[test]
    fn hash_settings_look_invalidates_on_all_system_contrast_and_render_tier_changes() {
        let base = Look::fallback(true);
        let sc = rune::SystemContrast {
            window: rune::Color::BLACK,
            text: rune::Color::WHITE,
            highlight: rune::Color { r: 0.0, g: 1.0, b: 1.0, a: 1.0 },
            highlight_text: rune::Color::BLACK,
            disabled: rune::Color { r: 0.5, g: 0.5, b: 0.5, a: 1.0 },
            button: rune::Color::BLACK,
            button_text: rune::Color::WHITE,
            link: rune::Color { r: 1.0, g: 1.0, b: 0.0, a: 1.0 },
        };

        let gpu_stamp = look_stamp(&base.with_system_and_tier(None, Some(rune::RenderTier::HardwareGpu)));
        let cpu_stamp = look_stamp(&base.with_system_and_tier(None, Some(rune::RenderTier::SoftwareCpu)));
        assert_ne!(gpu_stamp, cpu_stamp, "settled software tier must invalidate settings stamp");

        let forced_stamp = look_stamp(&base.with_system_and_tier(Some(sc), None));
        assert_ne!(gpu_stamp, forced_stamp, "forced colors must invalidate settings stamp");

        let mut sc_link = sc;
        sc_link.link = rune::Color { r: 0.5, g: 1.0, b: 0.5, a: 1.0 };
        assert_ne!(
            forced_stamp,
            look_stamp(&base.with_system_and_tier(Some(sc_link), None)),
            "sc.link (accent_text) change must invalidate settings stamp"
        );

        let mut sc_hi_text = sc;
        sc_hi_text.highlight_text = rune::Color { r: 0.05, g: 0.05, b: 0.05, a: 1.0 };
        assert_ne!(
            forced_stamp,
            look_stamp(&base.with_system_and_tier(Some(sc_hi_text), None)),
            "sc.highlight_text (accent_foreground / match_text / fill_accent.foreground) must invalidate stamp"
        );

        let mut sc_disabled = sc;
        sc_disabled.disabled = rune::Color { r: 0.65, g: 0.65, b: 0.65, a: 1.0 };
        assert_ne!(
            forced_stamp,
            look_stamp(&base.with_system_and_tier(Some(sc_disabled), None)),
            "sc.disabled (text3 / text4) change must invalidate settings stamp"
        );
    }
}
