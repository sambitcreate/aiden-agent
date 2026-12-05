//! The Settings shell (`settings-view.tsx:299-406`, settings.md 2.1): the split view's sidebar
//! with Back to app, All settings, the search field and the grouped nav, and the content scroll
//! area with the page heading, the tab strip of a merged page and the active page.

use std::rc::Rc;

use aiden_core::Platform;
use aiden_settings_core::copy::{self, settings_description};
use aiden_settings_core::section::{
    SettingsLocation, available_settings_pages, first_matching_settings_section, page_for, settings_location,
    settings_tab_for, settings_tab_label,
};
use aiden_settings_core::{SETTINGS_GROUPS, SettingsPage, SettingsPageId, SettingsSection};
use aiden_theme::generated::RADII;
use aiden_ui::components::field::{Focus, ListSearch};
use aiden_ui::components::shell::{SplitEvent, scroll_area};
use aiden_ui::{FocusExt, ShapeExt};
use rune::{Cx, El, Key, Tx, col, el, icon, row, text};

use crate::Look;
use crate::host::SettingsHost;
use crate::widgets::{SelectSection, option_key, page_heading};

/// Element keys.
pub const SPLIT_KEY: &str = "settings";
pub const BACK_KEY: &str = "settings-back";
pub const SEARCH_KEY: &str = "settings-search";
pub const NAV_KEY: &str = "settings-nav";
pub const CONTENT_KEY: &str = "settings-content";
pub const PAGE_KEY: &str = "settings-page";
pub const TABS_KEY: &str = "settings-tabs";
pub const PANEL_KEY: &str = "settings-tabpanel";
pub const EMPTY_KEY: &str = "settings-no-match";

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
pub fn open_section<H: SettingsHost>(host: &mut H, section: SettingsSection, tx: &mut Tx) {
    let location: SettingsLocation = settings_location(section, true, host.now_ms());
    if host.settings_ui().section == SettingsSection::Appearance && section != SettingsSection::Appearance {
        // Leaving Appearance with unsaved edits saves them at once.
        crate::appearance::flush(host);
    }
    let ui = host.settings_ui_mut();
    ui.section = section;
    ui.anchor = location.anchor;
    ui.open_select = None;
    host.settings_navigated(location);
    tx.scroll_to_instant(CONTENT_KEY, 0.0, 0.0);
}

fn search_access<H: SettingsHost>(host: &mut H) -> &mut rune::TextEdit {
    &mut host.settings_ui_mut().search
}

fn set_search_focus<H: SettingsHost>(host: &mut H, on: bool) {
    host.settings_ui_mut().search_focused = on;
}

/// The shell: `view(host, cx)` for the app's root.
pub fn view<H: SettingsHost + 'static>(host: &H, _cx: &Cx<H>) -> El {
    let look = host.settings_look();
    shell(host, &look)
}

/// The shell with an explicit look.
pub fn shell<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let ui = host.settings_ui();
    let on_event: aiden_ui::components::shell::SplitHandler<H> =
        Rc::new(|s: &mut H, event: SplitEvent, _tx: &mut Tx| {
            let ui = s.settings_ui_mut();
            let _ = ui.split.step(&mut ui.layers, event);
        });
    ui.split.view(SPLIT_KEY, sidebar(host, look), content(host, look), on_event, &look.m, &look.p)
}

/// The sidebar column (`px-3 pb-4`).
pub fn sidebar<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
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
        .on_press_tx(|s: &mut H, tx| s.leave_settings(tx));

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
        focus: Focus { focused: ui.search_focused, set: set_search_focus::<H> },
    }
    .build(p, t);
    // Escape inside the field clears the query and blurs it (`settings-view.tsx:323-334`).
    let search = col().mb(24.0).child(search).on_key(|s: &mut H, ev: &rune::KeyEvent, tx: &mut Tx| {
        if ev.key != Key::Escape {
            return false;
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
    if rows.is_empty() {
        nav = nav.child(
            text(copy::shell::no_match(ui.search.text.trim()))
                .key(EMPTY_KEY)
                .role("status")
                .font(t.small.lh(t.small.size * 1.625))
                .color(p.text3)
                .px(12.0)
                .py(8.0)
                .wrap(),
        );
    }
    col().w_full().px(12.0).pb(16.0).child(back).child(header).child(search).child(nav)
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
        .on_press_tx(move |s: &mut H, tx| open_section(s, target, tx));
    if selected {
        r = r.current(rune::Current::Page);
    }
    r
}

/// The content scroll area (`max-w-5xl px-5 py-6`, scroll title “Settings”).
pub fn content<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let caps = host.settings_capabilities();
    let pages = available_settings_pages(&caps);
    let section = host.settings_ui().section;
    let body = match active_page(&pages, section) {
        Some(page) => settings_page(host, page, section, look),
        None => el(),
    };
    scroll_area(
        CONTENT_KEY,
        col().w_full().items_center().child(col().key(PAGE_KEY).w_full().max_w(1024.0).px(20.0).py(24.0).child(body)),
    )
    .label(copy::shell::SCROLL_TITLE)
}

/// `SettingsPage`: the shared heading (unless the page draws its own), the tab strip, the page.
pub fn settings_page<H: SettingsHost + 'static>(
    host: &H,
    page: &SettingsPage,
    section: SettingsSection,
    look: &Look,
) -> El {
    let mut column = col().w_full().min_w(0.0).pb(28.0);
    if !copy::draws_own_heading(page.id) {
        let description = settings_description(section, host.platform());
        column = column.child(page_heading("settings-page-heading", page.title, Some(&description), look));
    }
    let select: SelectSection<H> = Rc::new(|s: &mut H, next, tx| open_section(s, next, tx));
    column.child(page_tabs(page, section, section_body(host, page, section, look), select, look))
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
        SettingsPageId::Approvals => crate::approvals::page(host, look),
        SettingsPageId::Shortcut => crate::shortcuts::page(host, look),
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
        return body;
    }
    let (p, t) = (&look.p, &look.t);
    let tab = settings_tab_for(&page.tabs, section);
    let tabs: Rc<[SettingsSection]> = page.tabs.iter().copied().collect();
    let mut list = row().key(TABS_KEY).role("tablist").label(page.title).gap(4.0).mb(28.0).wrap().focus_group();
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
            .on_press_tx(move |s: &mut S, tx| sel(s, item, tx))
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
