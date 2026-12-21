//! The Settings shell (`settings-view.tsx:299-406`, settings.md 2.1): the split view's sidebar
//! with Back to app, All settings, the search field and the grouped nav, and the content scroll
//! area with the page heading, the tab strip of a merged page and the active page.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use aiden_core::Platform;
use aiden_settings_core::copy::{self, settings_description};
use aiden_settings_core::section::{
    SettingsLocation, available_settings_pages, declared_page_tabs, first_matching_settings_section, page_for,
    settings_location, settings_tab_for, settings_tab_label,
};
use aiden_settings_core::{SETTINGS_GROUPS, SettingsPage, SettingsPageId, SettingsSection};
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::field::{Focus, ListSearch};
use aiden_ui::components::shell::{SplitEffect, SplitEvent};
use aiden_ui::{FocusExt, ShapeExt};
use rune::{Cx, El, Key, ScrollSpec, Tx, col, el, icon, row, text};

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
pub const NAV_KEY: &str = "settings-nav";
/// The sidebar's scroll viewport (back, search and the grouped nav).
pub const SIDEBAR_SCROLL_KEY: &str = "settings-sidebar-scroll";
pub const CONTENT_KEY: &str = "settings-content";
pub const HEADER_KEY: &str = "settings-header";
pub const PAGE_KEY: &str = "settings-page";
pub const TABS_KEY: &str = "settings-tabs";
pub const PANEL_KEY: &str = "settings-tabpanel";
pub const EMPTY_KEY: &str = "settings-no-match";

/// The top band every column shares (`h-13`).
const HEADER_BAND: f32 = 52.0;

/// `scrollbar-gutter: stable` with `scrollbar-width: thin`: the reserved gutter Chromium leaves
/// in a `ScrollArea` (11 on macOS, 10 on Linux).
const SCROLL_GUTTER: f32 = aiden_ui::components::shell::SCROLLBAR_GUTTER;
/// Shared split storage keys (`storageKey="aiden-agent"` in `settings-view.tsx` and `chat-layout.tsx`).
pub const SIDEBAR_WIDTH_KEY: &str = "aiden-agent.sidebar-width";
pub const SIDEBAR_COLLAPSED_KEY: &str = "aiden-agent.sidebar-collapsed";

/// A nav row's key.
pub fn nav_key(page: SettingsPageId) -> String {
    format!("settings-nav-{}", page.id())
}

/// `NAV_ICONS` (`settings-view.tsx:96-118`): lucide at 20; Memory is the SD-card mark.
pub fn nav_icon(page: SettingsPageId) -> &'static rune::Icon {
    use aiden_icons::lucide as l;
    match page {
        SettingsPageId::Providers => &l::SERVER,
        SettingsPageId::AgentSlider => &l::SLIDERS_HORIZONTAL,
        SettingsPageId::Limits => &l::HOURGLASS,
        SettingsPageId::Subagents => &l::USERS,
        SettingsPageId::Skills => &l::WAND_SPARKLES,
        SettingsPageId::Mcp => &l::PLUG,
        SettingsPageId::Hooks => &l::WEBHOOK,
        SettingsPageId::Websearch => &l::GLOBE,
        SettingsPageId::ImageGeneration => &l::IMAGE,
        SettingsPageId::Memory => &aiden_icons::MEMORY_CARD,
        SettingsPageId::Approvals => &l::BOT,
        SettingsPageId::ScheduledTasks => &l::CLOCK_3,
        SettingsPageId::Computers => &l::MONITOR,
        SettingsPageId::BotBubbles => &l::MESSAGE_CIRCLE,
        SettingsPageId::Simulator => &l::TABLET_SMARTPHONE,
        SettingsPageId::VoiceSpeech => &l::MIC,
        SettingsPageId::Connections => &l::SMARTPHONE,
        SettingsPageId::Appearance => &l::PALETTE,
        SettingsPageId::Shortcut => &l::KEYBOARD,
        SettingsPageId::Storage => &l::HARD_DRIVE,
        SettingsPageId::About => &l::INFO,
    }
}

/// One sidebar row: a page and the section it opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavRow {
    pub page: SettingsPage,
    pub target: SettingsSection,
}

/// The sidebar's rows for a search (`rows` in `settings-view.tsx`): every available page, or
/// those a search matches with the section each opens.
pub fn nav_rows(pages: &[SettingsPage], search: &str, platform: Platform) -> Vec<NavRow> {
    let describe = |s: SettingsSection| settings_description(s, platform);
    pages
        .iter()
        .filter_map(|page| {
            let target = if search.trim().is_empty() {
                *page.tabs.first()?
            } else {
                first_matching_settings_section(page, search, &describe)?
            };
            Some(NavRow { page: page.clone(), target })
        })
        .collect()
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
    // A page opens at its top. Anchored spots (Bot messaging on Approvals, Links on Appearance)
    // scroll themselves into view instead once mounted, and in one commit Rune's explicit offset
    // would win over that jump.
    if crate::approvals::bots_anchor_key(host).is_none() && crate::appearance::links_anchor_key(host).is_none() {
        tx.scroll_to_instant(CONTENT_KEY, 0.0, 0.0);
    }
}

/// [`open_section`] without moving the content, for a jump that scrolls to a row itself.
pub(crate) fn enter_section(host: &mut dyn SettingsHost, section: SettingsSection) {
    let location: SettingsLocation = settings_location(section, true, host.now_ms());
    if host.settings_ui().section == SettingsSection::Appearance && section != SettingsSection::Appearance {
        // Leaving Appearance with unsaved edits saves them at once.
        crate::appearance::flush(host);
    }
    if host.settings_ui().section == SettingsSection::RemoteAccess && section != SettingsSection::RemoteAccess {
        // Unmounting / leaving Remote Access closes any open pairing window.
        crate::remote_access::close_open_pairing(host);
    }
    if host.settings_ui().section == SettingsSection::Shortcut && section != SettingsSection::Shortcut {
        // Unmounting / leaving Keyboard shortcuts releases recorder suspension.
        crate::shortcuts::release_recording(host);
    }
    if host.settings_ui().section == SettingsSection::Telegram && section != SettingsSection::Telegram {
        // Unmounting / leaving Telegram drops a typed bot token.
        crate::telegram::leave(host);
    }
    if host.settings_ui().section == SettingsSection::ImageGeneration && section != SettingsSection::ImageGeneration {
        // Unmounting / leaving Image Generation drops a typed provider key.
        crate::image_generation::leave(host);
    }
    let ui = host.settings_ui_mut();
    ui.section = section;
    ui.anchor = location.anchor;
    ui.reveal.clear();
    ui.open_select = None;
    ui.memory_workspace_menu_open = false;
    ui.memory_global_hint_open = false;
    ui.memory_workspaces_hint_open = false;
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
    root = root.children(crate::telegram::overlays(host, look, viewport));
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
    for s in [&look.t.regular, &look.t.large_strong, &look.t.small, &look.t.small_strong, &look.t.button] {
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
    std::mem::discriminant(&ui.section).hash(&mut h);
    let caps = host.settings_capabilities();
    (caps.computer_use, caps.devices, caps.bot_computers, caps.hooks, caps.mcp_server, caps.gemini_live, caps.bots)
        .hash(&mut h);
    for page in available_settings_pages(&caps) {
        std::mem::discriminant(&page.id).hash(&mut h);
        page.tabs.len().hash(&mut h);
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

/// The sidebar column (`px-3 pb-4`).
pub fn sidebar<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let stamp = settings_sidebar_stamp(host, look);
    rune::region_with("settings-sidebar", stamp, || sidebar_body(host, look))
}

fn sidebar_body<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = host.settings_ui();
    let caps = host.settings_capabilities();
    let pages = available_settings_pages(&caps);
    let rows = nav_rows(&pages, &ui.search.text, host.platform());
    let active = active_page(&pages, ui.section).map(|p| p.id);

    let back = row()
        .key(BACK_KEY)
        .role("button")
        .label(copy::shell::BACK_TO_APP)
        .focusable(true)
        .items_center()
        .gap(12.0)
        .min_h(40.0)
        .px(8.0)
        .mb(8.0)
        .button_shape()
        .hover_fill(p.control_hover)
        .press_fill(p.control_active)
        .focus_default(p)
        .child(icon(&aiden_icons::lucide::CHEVRON_LEFT, 20.0).color(p.text2))
        .child(text(copy::shell::BACK_TO_APP).font(t.regular).color(p.text2))
        .on_press(|s: &mut H, tx: &mut Tx| {
            if s.settings_ui().section == SettingsSection::Shortcut {
                crate::shortcuts::release_recording(s);
            }
            if s.settings_ui().section == SettingsSection::Telegram {
                crate::telegram::leave(s);
            }
            s.leave_settings(tx);
        });

    let header = row()
        .items_center()
        .gap(12.0)
        .min_h(40.0)
        .px(8.0)
        .mb(16.0)
        .child(icon(&aiden_icons::lucide::LIST_FILTER, 20.0).color(p.text))
        .child(text(copy::shell::ALL_SETTINGS).font(t.large_strong).color(p.text));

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
    .build(p, t);
    // Escape inside the field clears the query and blurs it (`settings-view.tsx:323-334`); ↓ and
    // Enter reach the matching rows.
    let search = col().mb(24.0).child(search).on_key_preview(|s: &mut H, ev: &rune::KeyEvent, tx: &mut Tx| {
        if ev.key != Key::Escape {
            return crate::search::search_field_key(s, ev, tx);
        }
        s.settings_ui_mut().search.clear();
        tx.blur();
        true
    });

    let mut nav = col().key(NAV_KEY).role("navigation").label(copy::shell::NAV_LABEL).w_full().gap(20.0);
    for group in SETTINGS_GROUPS {
        let items: Vec<&NavRow> = rows.iter().filter(|r| r.page.group == group).collect();
        if items.is_empty() {
            continue;
        }
        let mut list = col().w_full().gap(2.0);
        for item in items {
            list = list.child(nav_row::<H>(item, active == Some(item.page.id), look));
        }
        nav = nav.child(
            col().w_full().child(text(group.title()).font(t.small_strong).color(p.text3).px(12.0).mb(8.0)).child(list),
        );
    }
    let index = (!ui.search.text.trim().is_empty()).then(|| crate::search::search_index(host));
    let hits = index.and_then(|index| crate::search::hits::<H>(&index.search(&ui.search.text), look));
    // The nav's own space between groups, when pages matched too.
    let hits = hits.map(|hits| if rows.is_empty() { hits } else { hits.mt(20.0) });
    if rows.is_empty() && hits.is_none() {
        // React's `<p role="status">`: the role node has no accessible name of its own (its text
        // is a StaticText child), so the tree shows no named status.
        nav = nav.child(
            col().key(EMPTY_KEY).role("status").w_full().px(12.0).py(8.0).child(
                text(copy::shell::no_match(ui.search.text.trim()))
                    .font(t.small.lh(t.small.size * 1.625))
                    .color(p.text3)
                    .wrap(),
            ),
        );
    }
    col()
        .key("settings-sidebar")
        .w_full()
        .h_full()
        // The empty `h-13` actions band: `SplitView.SidebarToggle` portals its buttons past the
        // traffic lights, so the sidebar keeps the band's height and starts below it.
        .child(row().h(HEADER_BAND).w_full())
        // The sidebar's scroll viewport; `scrollbar-gutter: stable` reserves the thin bar.
        .child(
            col()
                .key(SIDEBAR_SCROLL_KEY)
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec { stick_bottom: false })
                .pr(SCROLL_GUTTER)
                .child(
                    col().w_full().px(12.0).pb(16.0).child(back).child(header).child(search).child(nav).children(hits),
                ),
        )
}

fn nav_row<H: SettingsHost + 'static>(item: &NavRow, selected: bool, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let target = item.target;
    let mut r = row()
        .key(nav_key(item.page.id))
        .role("button")
        .label(item.page.title)
        .focusable(true)
        .w_full()
        .min_h(40.0)
        .items_center()
        .gap(12.0)
        .px(12.0)
        .py(8.0)
        .button_shape()
        .fill(if selected { p.list_selection } else { aiden_ui::pal::CLEAR })
        .hover_fill(if selected { p.list_selection } else { p.list_hover })
        .press_fill(p.list_selection)
        .focus_fill(p.list_selection)
        .no_focus_ring()
        .child(icon(nav_icon(item.page.id), 20.0).color(p.text2))
        .child(text(item.page.title).font(t.regular).color(p.text).truncate().min_w(0.0))
        .on_press(move |s: &mut H, tx: &mut Tx| open_section(s, target, tx));
    if selected {
        r = r.current(rune::Current::Page);
    }
    r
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
    // `px-4 gap-3` with the (empty) leading slot first, so the title starts 16 + 12 in; the
    // `<h1 className="text-strong text-primary">` takes the strong size at the reset weight (400).
    let header = row().key(HEADER_KEY).h(HEADER_BAND).w_full().items_center().gap(12.0).px(16.0).child(row()).child(
        text(copy::shell::SCROLL_TITLE)
            .role("heading")
            .level(1)
            .label(copy::shell::SCROLL_TITLE)
            .font(t.strong_plain)
            .color(p.text)
            .truncate(),
    );
    let scroll = col()
        .key(CONTENT_KEY)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .pr(SCROLL_GUTTER)
        .child(col().w_full().items_center().child(col().w_full().max_w(1024.0).px(20.0).py(24.0).child(body)));
    col().w_full().h_full().child(header).child(scroll)
}

/// `SettingsPage`: the shared heading (unless the page draws its own), the tab strip, the page.
pub fn settings_page<H: SettingsHost + 'static>(
    host: &H,
    page: &SettingsPage,
    section: SettingsSection,
    look: &Look,
) -> El {
    let mut column = col().key(PAGE_KEY).w_full().min_w(0.0).pb(28.0);
    let built_in_own_heading = matches!(
        page.id,
        SettingsPageId::Appearance
            | SettingsPageId::Shortcut
            | SettingsPageId::Skills
            | SettingsPageId::Mcp
            | SettingsPageId::Websearch
            // NOTE R-hooksgoals: Hooks draws `HooksHeading` (title, description, Add hook).
            | SettingsPageId::Hooks
    );
    if !copy::draws_own_heading(page.id)
        || (!built_in_own_heading && host.page_registry().and_then(|r| r.get(page.id)).is_none())
    {
        let description = settings_description(section, host.platform());
        column = column.child(page_heading("settings-page-heading", page.title, Some(&description), look));
    }
    let select: SelectSection<H> = Rc::new(|s: &mut H, next, tx| open_section(s, next, tx));
    column
        .child(page_tabs(page, section, section_body(host, page, section, look), select, look))
        .children(crate::reveal::light(host, look))
}

/// The active section's page.
pub fn section_body<H: SettingsHost + 'static>(
    host: &H,
    page: &SettingsPage,
    section: SettingsSection,
    look: &Look,
) -> El {
    match page.id {
        SettingsPageId::Appearance => crate::appearance::page(host, look),
        SettingsPageId::Approvals => match section {
            SettingsSection::AppControls => crate::app_controls::page(host, look),
            _ => crate::approvals::page(host, look),
        },
        SettingsPageId::Limits => host
            .page_registry()
            .and_then(|r| r.get(SettingsPageId::Limits))
            .map_or_else(|| crate::limits::page(host, look), |view| view(host, section, look)),
        // NOTE G-sched: SettingsSection::OtherApps ("Apps using Aiden") dispatches via page_registry.
        SettingsPageId::Connections => match section {
            SettingsSection::PeerHosts => crate::remote_access::peer_hosts_page(host, look),
            SettingsSection::Telegram => crate::telegram::page(host, look),
            SettingsSection::OtherApps => host
                .page_registry()
                .and_then(|r| r.get(SettingsPageId::Connections))
                .map_or_else(el, |view| view(host, section, look)),
            _ => crate::remote_access::page(host, look),
        },
        SettingsPageId::Shortcut => crate::shortcuts::page(host, look),
        SettingsPageId::Subagents => match section {
            SettingsSection::SubagentModels => crate::subagents::models_page(host, look),
            SettingsSection::Subagents => crate::subagents::agents_page(host, look),
            SettingsSection::SubagentWatchdog => crate::subagents::watchdog_page(host, look),
            _ => crate::subagents::models_page(host, look),
        },
        SettingsPageId::Skills => crate::skills::page(host, look),
        SettingsPageId::Mcp => crate::mcp::page(host, look),
        SettingsPageId::Hooks => crate::hooks::page(host, look),
        SettingsPageId::Computers => match section {
            SettingsSection::ComputerUse => crate::computer_use::page(host, look),
            SettingsSection::BotComputers => crate::bot_computers::page(host, look),
            _ => host
                .page_registry()
                .and_then(|r| r.get(SettingsPageId::Computers))
                .map_or_else(el, |view| view(host, section, look)),
        },
        SettingsPageId::BotBubbles => crate::bot_bubbles::page(host, look),
        SettingsPageId::Websearch => crate::web_search::page(host, look),
        SettingsPageId::ImageGeneration => crate::image_generation::page(host, look),
        SettingsPageId::Simulator => host
            .page_registry()
            .and_then(|r| r.get(SettingsPageId::Simulator))
            .map_or_else(el, |view| view(host, section, look)),
        SettingsPageId::About => crate::about::page(host, look),
        other => host.page_registry().and_then(|r| r.get(other)).map_or_else(el, |view| view(host, section, look)),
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
        // A page `SETTINGS_PAGES` declares as merged still renders its `tabpanel` in React when
        // the host can show only one tab: the tab strip is hidden but the panel stays.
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
            .radius(RADII.menu)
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
