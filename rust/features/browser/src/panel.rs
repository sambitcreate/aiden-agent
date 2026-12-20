//! `BrowserPanel` (`renderer/components/browser-panel.tsx`): tab strip, navigation bar,
//! address bar (`Search or enter URL`), grab/annotate toggles, device toolbar, overflow menu,
//! empty/history/local-server start page, error/crash recovery, and CEF sidecar viewport slot.

use std::rc::Rc;

use aiden_browser::types::{
    BrowserAppearance, BrowserBounds, BrowserState, BrowserTab, BrowserViewport, BrowserViewportMode,
};
use aiden_browser::ui_state::browser_bounds_from_rect;
use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::Motion;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::{MenuEntry, MenuHandlers, MenuItem, menu};
use aiden_ui::{Pal, Type};
use rune::{
    Align, Drag, El, Key, KeyEvent, Mods, Phase, PointerButton, PointerEvent, SurfaceFit, Tx, WheelEvent, col, el,
    icon, row, text, text_input,
};

use crate::host::{BrowserHost, BrowserPanelCommand, BrowserPanelVariant, browser_hold_notice};

/// Key for the address bar (`aria-label="Search or enter URL"`).
pub const BROWSER_ADDRESS_KEY: &str = "browser-address-input";
/// Key for the "New browser tab" button.
pub const BROWSER_NEW_TAB_KEY: &str = "browser-new-tab-btn";
/// Key for the browser overflow menu trigger.
pub const BROWSER_MORE_MENU_BTN_KEY: &str = "browser-more-menu-btn";
/// Key for the browser overflow menu overlay.
pub const BROWSER_MORE_MENU_KEY: &str = "browser-more-menu";
/// Key for the browser profile menu trigger.
pub const BROWSER_PROFILE_BTN_KEY: &str = "browser-profile-btn";
/// Key for the browser profile menu overlay.
pub const BROWSER_PROFILE_MENU_KEY: &str = "browser-profile-menu";
/// Key for the native browser page slot.
pub const BROWSER_VIEWPORT_SLOT_KEY: &str = "browser-native-slot";

const ZOOM_STEPS: [f64; 17] =
    [0.25, 0.33, 0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0, 4.0, 5.0];

/// Renders `BrowserPanel` inside the Environment Browser tabpanel or standalone harness.
/// NOTE O-browser8: while the active tab floats over chat (`tab.floating`) the panel shows only
/// "Browser is floating over chat"; the content moves into the floating frame
/// ([`crate::floating::browser_floating_frame_view`] around [`browser_panel_content`]).
pub fn browser_panel<H: BrowserHost>(host: &H) -> El {
    let state = host.browser_state();
    let tab = state.and_then(|s| s.active_tab_id.as_deref().and_then(|id| s.tabs.iter().find(|tb| tb.id == id)));
    if let Some(tb) = tab.filter(|tb| tb.floating) {
        let (p, t, reduced) = host.browser_kit();
        return col()
            .key("browser-panel-floating")
            .w_full()
            .h_full()
            .min_h(0.0)
            .fill(p.window_base)
            .child(crate::floating::browser_floating_placeholder::<H>(&tb.id, reduced, &p, &t));
    }
    browser_panel_content(host)
}

/// The panel's content (`content` in `browser-panel.tsx`): in the Environment, or inside the
/// floating frame while the tab floats.
pub fn browser_panel_content<H: BrowserHost>(host: &H) -> El {
    let (p, t, reduced) = host.browser_kit();
    let ui = host.browser_ui();
    let state = host.browser_state();
    let integrated = host.browser_integrated_tabs();
    let bot = host.browser_variant() == BrowserPanelVariant::Bot;
    let tab = state.and_then(|s| s.active_tab_id.as_deref().and_then(|id| s.tabs.iter().find(|tb| tb.id == id)));
    let ready =
        tab.is_some_and(|tb| !tb.url.is_empty() && tb.url != "about:blank" && tb.error.is_none() && !tb.crashed);
    let grab_active = !bot && tab.is_some_and(|tb| tb.grabbing == Some(true));

    let mut panel = col().key("browser-panel").w_full().h_full().min_h(0.0).fill(p.window_base);
    // Select listboxes (Radix portals them out): mounted after the content, at the panel root.
    let mut popups: Vec<El> = Vec::new();
    let ui_state = host.browser_ui();
    let annotation_open = !bot && ui_state.annotation.as_ref().is_some_and(|a| tab.is_some_and(|tb| tb.id == a.tab_id));
    let picker_active = !bot && ui_state.annotation_picking.is_some();
    if let Some(panel_tab) = tab.map(|tb| tb.id.clone()) {
        panel = panel.on_key(move |h: &mut H, ev: &KeyEvent, tx| {
            // NOTE O-browser5a2: ⌘. marks up the page only from inside the browser (the panel's
            // window-capture keydown listener).
            if !bot
                && (ev.mods.cmd || ev.mods.ctrl)
                && !ev.mods.alt
                && (matches!(ev.key, Key::Command('.')) || matches!(&ev.key, Key::Text(c) if c == "."))
            {
                h.on_browser_command(BrowserPanelCommand::Annotate { tab_id: panel_tab.clone(), enabled: true }, tx);
                return true;
            }
            // `useLayer(grabActive, "panel", { name: "browser-grab", onEscape })`: Escape on the
            // panel's own controls ends the grab instead of closing the Environment.
            if grab_active && ev.key == Key::Escape {
                h.on_browser_command(BrowserPanelCommand::Grab { tab_id: panel_tab.clone(), enabled: false }, tx);
                return true;
            }
            false
        });
    }

    // 1. Internal tab strip row (tabs hidden when integrated into the shared Environment strip,
    // while keeping "New browser tab" and profile picker accessible).
    let mut tab_strip = row().key("browser-tab-strip").w_full().items_center().gap(4.0).px(8.0).py(4.0);

    if !integrated || tab.is_some_and(|tb| tb.floating) {
        let mut tablist = row()
            .key("browser-tabs-tablist")
            .role("tablist")
            .label("Browser tabs")
            .items_center()
            .gap(4.0)
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .clip_rounded(0.0);
        if let Some(st) = state {
            for item in &st.tabs {
                let selected = tab.is_some_and(|tb| tb.id == item.id);
                let title = if item.title.is_empty() { "New tab" } else { item.title.as_str() };
                let id_select = item.id.clone();
                let id_mute = item.id.clone();
                let id_close = item.id.clone();
                let muted = item.muted;
                let mut tab_wrap = row()
                    .key(format!("browser-tab-{}", item.id))
                    .items_center()
                    .gap(2.0)
                    .min_w(0.0)
                    .shrink()
                    .radius(RADII.control)
                    .fill(if selected { p.list_hover } else { rune::Color::TRANSPARENT })
                    .px(6.0)
                    .h(26.0)
                    .child(
                        row()
                            .key(format!("browser-tab-btn-{}", item.id))
                            .role("tab")
                            .label(title.to_owned())
                            .focus_selected(selected)
                            .focusable(true)
                            .on_press_tx(move |h: &mut H, tx: &mut Tx| {
                                h.on_browser_command(BrowserPanelCommand::Select { tab_id: id_select.clone() }, tx);
                            })
                            // NOTE O-browser13: `.browser-tab-select { gap: 7px }` with
                            // `<BrowserFavicon>`: the page's favicon at 15 px, or the globe
                            // when it has none or it failed to load.
                            .items_center()
                            .gap(7.0)
                            .min_w(0.0)
                            .shrink()
                            .child(match item.favicon.as_deref().and_then(|url| host.browser_favicon(url)) {
                                Some(image) => el()
                                    .key(format!("browser-tab-favicon-{}", item.id))
                                    .role("image")
                                    .label("")
                                    .pixels(image.pixels())
                                    .size(15.0, 15.0),
                                None => icon(&lucide::GLOBE, 15.0).color(p.text2),
                            })
                            .child(text(title.to_owned()).font(t.small).color(p.text).min_w(0.0).truncate()),
                    );
                if item.audible || item.muted {
                    tab_wrap = tab_wrap.child(
                        Button::<H>::new(
                            format!("browser-tab-mute-{}", item.id),
                            if muted { "Unmute tab" } else { "Mute tab" },
                        )
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .icon(if muted { &lucide::VOLUME_X } else { &lucide::VOLUME_2 })
                        .icon_only()
                        .reduced(reduced)
                        .on_press(move |h: &mut H, tx: &mut Tx| {
                            h.on_browser_command(
                                BrowserPanelCommand::Mute { tab_id: id_mute.clone(), muted: !muted },
                                tx,
                            );
                        })
                        .build(&p, &t),
                    );
                }
                tab_wrap = tab_wrap.child(
                    Button::<H>::new(
                        format!("browser-tab-close-{}", item.id),
                        format!("Close {}", if item.title.is_empty() { "new tab" } else { item.title.as_str() }),
                    )
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .icon(&lucide::X)
                    .icon_only()
                    .reduced(reduced)
                    .on_press(move |h: &mut H, tx: &mut Tx| {
                        h.on_browser_command(BrowserPanelCommand::Close { tab_id: id_close.clone() }, tx);
                    })
                    .build(&p, &t),
                );
                tablist = tablist.child(tab_wrap);
            }
        }
        tab_strip = tab_strip.child(tablist);
    }

    tab_strip = tab_strip.child(
        Button::<H>::new(BROWSER_NEW_TAB_KEY, "New browser tab")
            .variant(Variant::Transparent)
            .size(Size::Small)
            .icon(&lucide::PLUS)
            .icon_only()
            .reduced(reduced)
            .on_press(|h: &mut H, tx: &mut Tx| {
                h.on_browser_command(BrowserPanelCommand::Create { url: None, profile_id: None }, tx);
                h.browser_ui_mut().address_focused = true;
                tx.focus(BROWSER_ADDRESS_KEY, false);
            })
            .build(&p, &t),
    );

    if !bot {
        let active_profile_id = tab
            .map(|tb| tb.profile_id.as_str())
            .or_else(|| state.map(|s| s.defaults.profile_id.as_str()))
            .unwrap_or("default");
        let active_profile_name = state
            .and_then(|s| s.profiles.iter().find(|pr| pr.id == active_profile_id))
            .map(|pr| pr.name.as_str())
            .unwrap_or("Default");
        tab_strip = tab_strip.child(
            // `.browser-profile-button`: max-width 85px, ellipsis, `--ui-font-size - 2px`, text-secondary.
            Button::<H>::new(BROWSER_PROFILE_BTN_KEY, active_profile_name)
                .aria_label("Choose browser profile")
                .content(text(active_profile_name.to_owned()).font(t.small).color(p.text2).truncate().max_w(85.0))
                .variant(Variant::Transparent)
                .size(Size::Small)
                .reduced(reduced)
                .on_press(|h: &mut H, _| {
                    let ui = h.browser_ui_mut();
                    ui.profile_menu_open = !ui.profile_menu_open;
                    ui.more_menu_open = false;
                })
                .build(&p, &t)
                // NOTE O-browser12: `BrowserMenuButton`: aria-haspopup="menu", aria-expanded while
                // its menu is open, and ArrowDown opens it.
                .has_popup(rune::HasPopup::Menu)
                .expanded(ui.profile_menu_open)
                .on_key(|h: &mut H, ev: &KeyEvent, _| {
                    if ev.key != Key::Down {
                        return false;
                    }
                    let ui = h.browser_ui_mut();
                    ui.profile_menu_open = true;
                    ui.more_menu_open = false;
                    true
                }),
        );
    }
    panel = panel.child(tab_strip);

    // 2. Browser chrome: navigation group + address bar + grab/annotate + mute + overflow menu.
    let can_back = tab.is_some_and(|tb| tb.can_go_back);
    let can_fwd = tab.is_some_and(|tb| tb.can_go_forward);
    let has_url = tab.is_some_and(|tb| !tb.url.is_empty());
    let loading = tab.is_some_and(|tb| tb.loading);
    let active_tab_id = tab.map(|tb| tb.id.clone());

    let nav_group = row()
        .key("browser-nav-group")
        .role("group")
        .label("Browser navigation")
        .items_center()
        .gap(2.0)
        .child(
            Button::<H>::new("browser-back-btn", "Back")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&lucide::ARROW_LEFT)
                .icon_only()
                .disabled(!can_back)
                .reduced(reduced)
                .on_press({
                    let id = active_tab_id.clone();
                    move |h: &mut H, tx: &mut Tx| {
                        if let Some(tab_id) = &id {
                            h.on_browser_command(BrowserPanelCommand::Back { tab_id: tab_id.clone() }, tx);
                        }
                    }
                })
                .build(&p, &t),
        )
        .child(
            Button::<H>::new("browser-forward-btn", "Forward")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&lucide::ARROW_RIGHT)
                .icon_only()
                .disabled(!can_fwd)
                .reduced(reduced)
                .on_press({
                    let id = active_tab_id.clone();
                    move |h: &mut H, tx: &mut Tx| {
                        if let Some(tab_id) = &id {
                            h.on_browser_command(BrowserPanelCommand::Forward { tab_id: tab_id.clone() }, tx);
                        }
                    }
                })
                .build(&p, &t),
        )
        .child(
            Button::<H>::new("browser-reload-btn", if loading { "Stop loading" } else { "Reload" })
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(if loading { &lucide::SQUARE } else { &lucide::ROTATE_CW })
                .icon_only()
                .disabled(!has_url)
                .reduced(reduced)
                .on_press({
                    let id = active_tab_id.clone();
                    move |h: &mut H, tx: &mut Tx| {
                        if let Some(tab_id) = &id {
                            if loading {
                                h.on_browser_command(BrowserPanelCommand::Stop { tab_id: tab_id.clone() }, tx);
                            } else {
                                h.on_browser_command(
                                    BrowserPanelCommand::Reload { tab_id: tab_id.clone(), ignore_cache: false },
                                    tx,
                                );
                            }
                        }
                    }
                })
                .build(&p, &t),
        );

    let addr_tab_id = active_tab_id.clone();
    let address_input = text_input(&ui.address, t.small)
        .key(BROWSER_ADDRESS_KEY)
        .role("textbox")
        .label("Search or enter URL")
        .single_line()
        .placeholder("Search or enter URL", p.text3)
        .caret(p.text, p.list_selection)
        .grow(1.0)
        .min_w(0.0)
        .h(28.0)
        .px(10.0)
        .py(5.0)
        .radius(RADII.control)
        .fill(p.input)
        .border(1.0, p.border_field)
        .color(p.text)
        .on_edit(|h: &mut H| {
            h.browser_ui_mut().address_focused = true;
            &mut h.browser_ui_mut().address
        })
        .on_submit(move |h: &mut H, tx| {
            let raw = h.browser_ui().address.text.trim().to_owned();
            if !raw.is_empty() {
                h.browser_ui_mut().address_focused = false;
                if let Some(tab_id) = &addr_tab_id {
                    h.on_browser_command(BrowserPanelCommand::Navigate { tab_id: tab_id.clone(), url: raw }, tx);
                } else {
                    h.on_browser_command(BrowserPanelCommand::Create { url: Some(raw), profile_id: None }, tx);
                }
            }
        })
        .on_key(|h: &mut H, ev, _| match ev.key {
            Key::Escape => {
                h.browser_ui_mut().address_focused = false;
                let restored = h.browser_ui().synced_url.clone();
                h.browser_ui_mut().address = rune::TextEdit::new(&restored);
                true
            }
            _ => false,
        });

    let mut chrome = row()
        .key("browser-chrome")
        .w_full()
        .items_center()
        .gap(4.0)
        .px(8.0)
        .py(4.0)
        .child(nav_group)
        .child(address_input);

    if !bot {
        let grab_tab_id = active_tab_id.clone();
        chrome = chrome.child(
            Button::<H>::new("browser-grab-btn", if grab_active { "Stop grabbing" } else { "Grab element" })
                .variant(if grab_active { Variant::Muted } else { Variant::Transparent })
                .size(Size::Small)
                .icon(&lucide::MOUSE_POINTER_CLICK)
                .icon_only()
                .pressed(grab_active)
                .disabled(!ready)
                .reduced(reduced)
                .on_press(move |h: &mut H, tx: &mut Tx| {
                    if let Some(tab_id) = &grab_tab_id {
                        h.on_browser_command(
                            BrowserPanelCommand::Grab { tab_id: tab_id.clone(), enabled: !grab_active },
                            tx,
                        );
                    }
                })
                .build(&p, &t),
        );
        let ann_tab_id = active_tab_id.clone();
        chrome = chrome.child(
            Button::<H>::new(
                "browser-annotate-btn",
                if picker_active || annotation_open { "Cancel annotation" } else { "Annotate" },
            )
            .variant(if picker_active || annotation_open { Variant::Muted } else { Variant::Transparent })
            .size(Size::Small)
            .icon(&lucide::MESSAGE_CIRCLE_PLUS)
            .icon_only()
            .pressed(picker_active || annotation_open)
            .disabled(!ready)
            .reduced(reduced)
            .on_press(move |h: &mut H, tx: &mut Tx| {
                if let Some(tab_id) = &ann_tab_id {
                    h.on_browser_command(BrowserPanelCommand::Annotate { tab_id: tab_id.clone(), enabled: true }, tx);
                }
            })
            .build(&p, &t),
        );
    }

    if integrated
        && let Some(tb) = tab
        && (tb.audible || tb.muted)
    {
        let mid = tb.id.clone();
        let muted = tb.muted;
        chrome = chrome.child(
            Button::<H>::new("browser-chrome-mute-btn", if muted { "Unmute tab" } else { "Mute tab" })
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(if muted { &lucide::VOLUME_X } else { &lucide::VOLUME_2 })
                .icon_only()
                .reduced(reduced)
                .on_press(move |h: &mut H, tx: &mut Tx| {
                    h.on_browser_command(BrowserPanelCommand::Mute { tab_id: mid.clone(), muted: !muted }, tx);
                })
                .build(&p, &t),
        );
    }

    chrome = chrome.child(
        Button::<H>::new(BROWSER_MORE_MENU_BTN_KEY, "Browser menu")
            .variant(Variant::Transparent)
            .size(Size::Small)
            .icon(&lucide::ELLIPSIS_VERTICAL)
            .icon_only()
            .reduced(reduced)
            .on_press(|h: &mut H, _| {
                let ui = h.browser_ui_mut();
                ui.more_menu_open = !ui.more_menu_open;
                ui.profile_menu_open = false;
            })
            .build(&p, &t)
            // NOTE O-browser12: `BrowserMenuButton` (aria-haspopup, aria-expanded, ArrowDown opens).
            .has_popup(rune::HasPopup::Menu)
            .expanded(ui.more_menu_open)
            .on_key(|h: &mut H, ev: &KeyEvent, _| {
                if ev.key != Key::Down {
                    return false;
                }
                let ui = h.browser_ui_mut();
                ui.more_menu_open = true;
                ui.profile_menu_open = false;
                true
            }),
    );
    panel = panel.child(chrome);

    // 3. Optional status strips (device toolbar, grab status, agent status, hold notice, error alert).
    if let Some(tb) = tab
        && tb.viewport.mode == BrowserViewportMode::Responsive
    {
        panel = panel.child(device_toolbar::<H>(ui, &mut popups, tb, reduced, &p, &t));
    }

    if picker_active {
        panel = panel.child(
            row().key("browser-picker-status").role("status").w_full().px(10.0).py(6.0).fill(p.control).child(
                text("Select an element or highlighted text. Press Esc to cancel.")
                    .font(t.small)
                    .color(p.text2)
                    .truncate(),
            ),
        );
    }
    if grab_active {
        let gid = active_tab_id.clone();
        panel = panel.child(
            row()
                .key("browser-grab-status")
                .role("status")
                .w_full()
                .items_center()
                .justify_between()
                .gap(8.0)
                .px(10.0)
                .py(6.0)
                .fill(p.control)
                .child(
                    text(
                        "Click an element to grab for chat · ↑↓ parent/child · ⇧Click to add multiple · Esc to cancel",
                    )
                    .font(t.small)
                    .color(p.text2)
                    .truncate(),
                )
                .child(
                    Button::<H>::new("browser-grab-cancel", "Cancel")
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .reduced(reduced)
                        .on_press(move |h: &mut H, tx: &mut Tx| {
                            if let Some(tab_id) = &gid {
                                h.on_browser_command(
                                    BrowserPanelCommand::Grab { tab_id: tab_id.clone(), enabled: false },
                                    tx,
                                );
                            }
                        })
                        .build(&p, &t),
                ),
        );
    }

    if tab.is_some_and(|tb| tb.agent_controlling) {
        let who = host.browser_agent_name().unwrap_or("Aiden");
        panel = panel.child(
            row()
                .key("browser-agent-status")
                .role("status")
                .w_full()
                .px(10.0)
                .py(6.0)
                .fill(p.control)
                .child(text(format!("{who} is using this browser")).font(t.small).color(p.text2)),
        );
    }

    if bot
        && let Some(tb) = tab
        && let Some(hold) = tb.held_for_person
    {
        panel = panel.child(
            row().key("browser-hold-status").role("status").w_full().px(10.0).py(6.0).fill(p.control).child(
                text(browser_hold_notice(hold.reason, host.browser_agent_name())).font(t.small).color(p.text2).wrap(),
            ),
        );
    }

    if let Some(err) = &ui.error {
        panel = panel.child(
            row()
                .key("browser-action-error")
                .role("alert")
                .w_full()
                .items_center()
                .justify_between()
                .gap(8.0)
                .px(10.0)
                .py(6.0)
                .fill(p.status[1].surface)
                .child(text(err.clone()).font(t.small).color(p.status[1].ink).wrap().grow(1.0).min_w(0.0))
                .child(
                    Button::<H>::new("browser-error-dismiss", "Dismiss browser error")
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .icon(&lucide::X)
                        .icon_only()
                        .reduced(reduced)
                        .on_press(|h: &mut H, _| h.browser_ui_mut().error = None)
                        .build(&p, &t),
                ),
        );
    }

    if ui.find_open
        && let Some(tb) = tab
    {
        panel = panel.child(browser_find_bar::<H>(
            &tb.id,
            &ui.find_query,
            host.browser_find_state(&tb.id),
            reduced,
            &p,
            &t,
        ));
    }

    // 4. Content area: crashed/error, empty/start page, or live CEF sidecar viewport slot.
    let mut content = col().key("browser-content").w_full().grow(1.0).min_h(0.0).fill(p.well);
    // NOTE O-browser8: `.browser-content[data-responsive="true"] .browser-native-slot { inset: 10px }`
    // and `BrowserViewportResizeHandles` while the responsive page shows (not annotating, not floating).
    let responsive = tab.is_some_and(|tb| tb.viewport.mode == BrowserViewportMode::Responsive);
    if responsive {
        content = content.padding(10.0);
    }
    let viewport_handles = match tab {
        Some(tb) if responsive && ready && !annotation_open && !tb.floating => {
            crate::floating::viewport_resize_handles::<H>(tb, &p)
        }
        _ => Vec::new(),
    };

    if let Some(tb) = tab
        && (tb.crashed || tb.error.is_some())
    {
        let rid = tb.id.clone();
        let heading = if tb.crashed { "This page stopped responding" } else { "This page could not be loaded" };
        let detail = tb.error.as_deref().unwrap_or("Reload the page to continue.");
        content = content
            .items_center()
            .justify_center()
            .padding(24.0)
            .gap(8.0)
            .child(icon(&lucide::GLOBE, 24.0).color(p.text3))
            .child(text(heading).font(t.strong).color(p.text))
            .child(text(detail.to_owned()).font(t.small).color(p.text2).wrap())
            .child(
                Button::<H>::new("browser-reload-page-btn", "Reload page")
                    .size(Size::Small)
                    .reduced(reduced)
                    .on_press(move |h: &mut H, tx: &mut Tx| {
                        h.on_browser_command(
                            BrowserPanelCommand::Reload { tab_id: rid.clone(), ignore_cache: false },
                            tx,
                        );
                    })
                    .build(&p, &t),
            );
    } else if !ready {
        content = content.child(browser_empty_state::<H>(
            state,
            ui.error.is_some(),
            bot,
            host.browser_agent_name(),
            reduced,
            &p,
            &t,
        ));
    } else if annotation_open && let Some(editor) = ui_state.annotation.as_ref() {
        // NOTE O-browser5a2: the editor covers the page (the native view hides while it is open).
        content = content.child(crate::annotation::annotation_editor::<H>(editor, reduced, &p, &t));
    } else if let Some(tb) = tab {
        if let Some(surface) = host.browser_surface(&tb.id) {
            content = content.child(browser_live_surface::<H>(&tb.id, surface));
        } else {
            let tid_layout = tb.id.clone();
            content = content.child(
                col()
                    .key(BROWSER_VIEWPORT_SLOT_KEY)
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .items_center()
                    .justify_center()
                    .padding(20.0)
                    .gap(6.0)
                    .on_layout_tx(move |h: &mut H, [x, y, w, h_px], tx| {
                        // NOTE O-browser12: `browserBoundsFromRect(host.getBoundingClientRect())`: only a finite,
                        // non-empty slot is reported, in whole pixels.
                        let slot = BrowserBounds {
                            x: f64::from(x),
                            y: f64::from(y),
                            width: f64::from(w),
                            height: f64::from(h_px),
                        };
                        if let Some(bounds) = browser_bounds_from_rect(slot).filter(|_| w >= 1.0 && h_px >= 1.0) {
                            h.on_browser_command(
                                BrowserPanelCommand::Resize {
                                    tab_id: tid_layout.clone(),
                                    width: bounds.width as f32,
                                    height: bounds.height as f32,
                                    scale: 1.0,
                                },
                                tx,
                            );
                        }
                        tx.live_only();
                    })
                    .child(
                        text(if tb.title.is_empty() { tb.url.clone() } else { tb.title.clone() })
                            .font(t.strong)
                            .color(p.text)
                            .truncate(),
                    )
                    .child(text(tb.url.clone()).font(t.small).color(p.text2).truncate()),
            );
        }
    }

    for handle in viewport_handles {
        content = content.child(handle);
    }
    panel = panel.child(content);

    // 5. Overlays (select listboxes, more menu, profile menu, settings dialog).
    for popup in popups {
        panel = panel.child(popup);
    }
    if ui.more_menu_open {
        panel = panel.child(browser_more_menu::<H>(tab, state, bot, ui.more_menu_highlighted, reduced, &p, &t));
    }
    if ui.profile_menu_open && !bot {
        panel = panel.child(browser_profile_menu::<H>(state, ui.profile_menu_highlighted, reduced, &p, &t));
    }
    // `BrowserSettings` is a Radix Dialog portaled to `<body>`: hosts mount it at window level
    // through [`crate::settings::browser_settings_overlay`], never inside this panel's box.

    panel
}

/// `BrowserDeviceToolbar` (`browser-panel.tsx`): the device preset select, the width × height
/// fields (committed on blur or Enter through `resizeBrowserViewport`, `aria-invalid` while the
/// pair is not a valid viewport), aspect lock, rotate and close.
fn device_toolbar<H: BrowserHost>(
    ui: &crate::host::BrowserUiState,
    popups: &mut Vec<El>,
    tab: &BrowserTab,
    reduced: bool,
    p: &Pal,
    t: &Type,
) -> El {
    use aiden_browser::types::BROWSER_VIEWPORT_PRESETS;
    use aiden_ui::components::field::SelectSize;
    let m = Motion::new(reduced);
    let cur = tab.viewport.clone();
    let mut options: Vec<crate::settings::SelectOption> = vec![("responsive".to_owned(), "Responsive".to_owned())];
    options.extend(
        BROWSER_VIEWPORT_PRESETS
            .iter()
            .map(|d| (d.name.to_owned(), format!("{} ({} × {})", d.name, d.width, d.height))),
    );
    let preset_tab = tab.id.clone();
    let preset_cur = cur.clone();
    let preset = crate::settings::browser_select::<H>(
        ui,
        popups,
        "browser-device-preset",
        "Browser device preset",
        (176.0, SelectSize::Small),
        cur.device_name.as_deref().unwrap_or("responsive"),
        options,
        move |h: &mut H, v: &str, tx: &mut Tx| {
            let viewport = match BROWSER_VIEWPORT_PRESETS.iter().find(|d| d.name == v) {
                Some(d) => BrowserViewport {
                    mode: BrowserViewportMode::Responsive,
                    device_name: Some(d.name.to_owned()),
                    width: d.width,
                    height: d.height,
                    ratio_locked: preset_cur.ratio_locked,
                },
                None => BrowserViewport { device_name: None, ..preset_cur.clone() },
            };
            h.on_browser_command(BrowserPanelCommand::Viewport { tab_id: preset_tab.clone(), viewport }, tx);
        },
        &m,
        p,
        t,
    );
    let valid = matches!(
        (crate::settings::size_value(&ui.viewport_width), crate::settings::size_value(&ui.viewport_height)),
        (Some(w), Some(h)) if aiden_browser::ui_state::valid_browser_viewport(w, h)
    );
    let size_field = |key: &'static str,
                      label: &str,
                      edit: &rune::TextEdit,
                      access: fn(&mut H) -> &mut rune::TextEdit,
                      set: fn(&mut H, bool),
                      submit: fn(&mut H, &mut Tx)| {
        // `Input className="h-7 w-18 px-2"`.
        aiden_ui::components::field::input_submitting::<H>(
            key,
            label,
            edit,
            access,
            "",
            (!valid, false),
            aiden_ui::components::field::Focus { focused: ui.settings_focus == Some(key), set },
            Some(submit),
            p,
            t,
        )
        .w(72.0)
        .h(28.0)
        .px(8.0)
    };
    let width = size_field(
        "browser-viewport-width",
        "Viewport width",
        &ui.viewport_width,
        |h: &mut H| &mut h.browser_ui_mut().viewport_width,
        focus_viewport_width::<H>,
        |h: &mut H, _tx: &mut Tx| commit_viewport_size(h, aiden_browser::ui_state::ViewportResizeDimension::Width),
    );
    let height = size_field(
        "browser-viewport-height",
        "Viewport height",
        &ui.viewport_height,
        |h: &mut H| &mut h.browser_ui_mut().viewport_height,
        focus_viewport_height::<H>,
        |h: &mut H, _tx: &mut Tx| commit_viewport_size(h, aiden_browser::ui_state::ViewportResizeDimension::Height),
    );
    let locked = cur.ratio_locked == Some(true);
    let (lock_tab, lock_cur) = (tab.id.clone(), cur.clone());
    let (rotate_tab, rotate_cur) = (tab.id.clone(), cur.clone());
    let (close_tab, close_cur) = (tab.id.clone(), cur);
    row()
        .key("browser-device-toolbar")
        .role("group")
        .label("Browser device toolbar")
        .w_full()
        .items_center()
        .gap(6.0)
        .px(10.0)
        .py(4.0)
        .fill(p.control)
        .child(preset)
        .child(width)
        .child(text("×").font(t.small).color(p.text2))
        .child(height)
        .child(
            Button::<H>::new(
                "browser-lock-viewport",
                if locked { "Unlock viewport aspect ratio" } else { "Lock viewport aspect ratio" },
            )
            .variant(Variant::Transparent)
            .size(Size::Small)
            .icon(if locked { &lucide::LINK_2 } else { &lucide::UNLINK_2 })
            .icon_only()
            .pressed(locked)
            .reduced(reduced)
            .on_press(move |h: &mut H, tx: &mut Tx| {
                h.on_browser_command(
                    BrowserPanelCommand::Viewport {
                        tab_id: lock_tab.clone(),
                        viewport: BrowserViewport { ratio_locked: Some(!locked), ..lock_cur.clone() },
                    },
                    tx,
                );
            })
            .build(p, t),
        )
        .child(
            Button::<H>::new("browser-rotate-viewport", "Rotate viewport")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&lucide::ROTATE_CW)
                .icon_only()
                .reduced(reduced)
                .on_press(move |h: &mut H, tx: &mut Tx| {
                    h.on_browser_command(
                        BrowserPanelCommand::Viewport {
                            tab_id: rotate_tab.clone(),
                            viewport: BrowserViewport {
                                width: rotate_cur.height,
                                height: rotate_cur.width,
                                ..rotate_cur.clone()
                            },
                        },
                        tx,
                    );
                })
                .build(p, t),
        )
        .child(
            Button::<H>::new("browser-close-device-toolbar", "Close device toolbar")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&lucide::X)
                .icon_only()
                .reduced(reduced)
                .on_press(move |h: &mut H, tx: &mut Tx| {
                    h.on_browser_command(
                        BrowserPanelCommand::Viewport {
                            tab_id: close_tab.clone(),
                            viewport: BrowserViewport { mode: BrowserViewportMode::Fill, ..close_cur.clone() },
                        },
                        tx,
                    );
                })
                .build(p, t),
        )
}

fn focus_viewport_width<H: BrowserHost>(h: &mut H, on: bool) {
    focus_viewport_field(h, "browser-viewport-width", on, aiden_browser::ui_state::ViewportResizeDimension::Width);
}

fn focus_viewport_height<H: BrowserHost>(h: &mut H, on: bool) {
    focus_viewport_field(h, "browser-viewport-height", on, aiden_browser::ui_state::ViewportResizeDimension::Height);
}

/// Focus bookkeeping for a size field; leaving it (`onBlur`) commits the size.
fn focus_viewport_field<H: BrowserHost>(
    h: &mut H,
    key: &'static str,
    on: bool,
    dimension: aiden_browser::ui_state::ViewportResizeDimension,
) {
    let ui = h.browser_ui_mut();
    if on {
        ui.settings_focus = Some(key);
        return;
    }
    if ui.settings_focus == Some(key) {
        ui.settings_focus = None;
    }
    commit_viewport_size(h, dimension);
}

/// `commitSize(dimension)`: `resizeBrowserViewport(tab.viewport, Number(width), Number(height),
/// dimension)`, applied when it yields a valid viewport.
fn commit_viewport_size<H: BrowserHost>(h: &mut H, dimension: aiden_browser::ui_state::ViewportResizeDimension) {
    let Some(state) = h.browser_state() else { return };
    let Some(tab) = state.active_tab_id.as_deref().and_then(|id| state.tabs.iter().find(|tb| tb.id == id)) else {
        return;
    };
    let (tab_id, current) = (tab.id.clone(), tab.viewport.clone());
    let number = |edit: &rune::TextEdit| edit.text.trim().parse::<f64>().unwrap_or(f64::NAN);
    let ui = h.browser_ui();
    let (width, height) = (number(&ui.viewport_width), number(&ui.viewport_height));
    if let Some(viewport) = aiden_browser::ui_state::resize_browser_viewport(&current, width, height, dimension) {
        h.on_browser_command_sync(BrowserPanelCommand::Viewport { tab_id, viewport });
    }
}

fn browser_empty_state<H: BrowserHost>(
    state: Option<&BrowserState>,
    load_failed: bool,
    bot: bool,
    agent_name: Option<&str>,
    reduced: bool,
    p: &Pal,
    t: &Type,
) -> El {
    let Some(st) = state else {
        if load_failed {
            return col()
                .w_full()
                .grow(1.0)
                .items_center()
                .justify_center()
                .padding(24.0)
                .gap(8.0)
                .child(icon(&lucide::GLOBE, 24.0).color(p.text3))
                .child(text("Couldn’t open the browser").font(t.strong).color(p.text))
                .child(
                    Button::<H>::new("browser-retry-load", "Try again")
                        .size(Size::Small)
                        .reduced(reduced)
                        .on_press(|h: &mut H, tx: &mut Tx| h.on_browser_command(BrowserPanelCommand::RetryLoad, tx))
                        .build(p, t),
                );
        }
        return col()
            .w_full()
            .grow(1.0)
            .items_center()
            .justify_center()
            .padding(24.0)
            .child(text("Opening browser…").role("status").font(t.small).color(p.text2));
    };

    if bot {
        let who = agent_name.unwrap_or("The Bot");
        return col()
            .w_full()
            .grow(1.0)
            .items_center()
            .justify_center()
            .padding(24.0)
            .gap(6.0)
            .child(icon(&lucide::GLOBE, 24.0).color(p.text3))
            .child(text("No page open").font(t.strong).color(p.text))
            .child(
                text(format!("{who} opens pages here, with its own sign-ins. You can also enter a URL above."))
                    .font(t.small)
                    .color(p.text2)
                    .wrap(),
            );
    }

    if st.history.is_empty() && st.servers.is_empty() {
        return col()
            .w_full()
            .grow(1.0)
            .items_center()
            .justify_center()
            .padding(24.0)
            .gap(6.0)
            .child(icon(&lucide::GLOBE, 24.0).color(p.text3))
            .child(text("No page open").font(t.strong).color(p.text))
            .child(
                text("Enter a URL above, or run a dev server in your workspace. Local servers appear here automatically.")
                    .font(t.small)
                    .color(p.text2)
                    .wrap(),
            );
    }

    let mut page = col().w_full().grow(1.0).padding(16.0).gap(16.0);
    if !st.history.is_empty() {
        let mut list = col().w_full().gap(4.0).child(text("Recently used").font(t.small_strong).color(p.text2));
        for entry in st.history.iter().take(10) {
            let url_open = entry.url.clone();
            let url_rm = entry.url.clone();
            let display = if entry.title.is_empty() { entry.url.clone() } else { entry.title.clone() };
            list = list.child(
                row()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(8.0)
                    .px(8.0)
                    .py(6.0)
                    .radius(RADII.control)
                    .fill(p.control)
                    .child(
                        col()
                            .role("button")
                            .label(display.clone())
                            .focusable(true)
                            .grow(1.0)
                            .min_w(0.0)
                            .on_press_tx(move |h: &mut H, tx: &mut Tx| {
                                h.on_browser_command(
                                    BrowserPanelCommand::Create { url: Some(url_open.clone()), profile_id: None },
                                    tx,
                                );
                            })
                            .child(text(display.clone()).font(t.small).color(p.text).truncate())
                            .child(text(entry.url.clone()).font(t.mini).color(p.text3).truncate()),
                    )
                    .child(
                        Button::<H>::new(
                            format!("browser-hist-rm-{}", entry.url),
                            format!("Remove {display} from history"),
                        )
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .icon(&lucide::X)
                        .icon_only()
                        .reduced(reduced)
                        .on_press(move |h: &mut H, tx: &mut Tx| {
                            h.on_browser_command(BrowserPanelCommand::HistoryRemove { url: url_rm.clone() }, tx);
                        })
                        .build(p, t),
                    ),
            );
        }
        page = page.child(list);
    }

    if !st.servers.is_empty() {
        let mut list = col().w_full().gap(4.0).child(text("Local servers").font(t.small_strong).color(p.text2));
        for srv in &st.servers {
            let url_open = srv.url.clone();
            list = list.child(
                row()
                    .role("button")
                    .label(srv.label.clone())
                    .focusable(true)
                    .w_full()
                    .items_center()
                    .justify_between()
                    .px(8.0)
                    .py(6.0)
                    .radius(RADII.control)
                    .fill(p.control)
                    .on_press_tx(move |h: &mut H, tx: &mut Tx| {
                        h.on_browser_command(
                            BrowserPanelCommand::Create { url: Some(url_open.clone()), profile_id: None },
                            tx,
                        );
                    })
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .child(text(srv.label.clone()).font(t.small).color(p.text).truncate())
                            .child(text(srv.url.clone()).font(t.mini).color(p.text3).truncate()),
                    ),
            );
        }
        page = page.child(list);
    }

    page
}

fn browser_more_menu<H: BrowserHost>(
    tab: Option<&BrowserTab>,
    _state: Option<&BrowserState>,
    bot: bool,
    highlighted: Option<usize>,
    reduced: bool,
    p: &Pal,
    t: &Type,
) -> El {
    let has_url = tab.is_some_and(|tb| !tb.url.is_empty());
    let zoom = tab.map(|tb| tb.zoom).unwrap_or(1.0);
    let mut entries = vec![
        MenuEntry::Item(MenuItem::new("open_external", "Open in system browser").disabled(!has_url)),
        MenuEntry::Item(MenuItem::new("hard_reload", "Hard reload").disabled(!has_url)),
    ];
    if !bot {
        let recording = tab.is_some_and(|tb| tb.recording);
        let floating = tab.is_some_and(|tb| tb.floating);
        // NOTE O-browser5a2: `pageItem("Open DevTools", …)`.
        entries.push(MenuEntry::Item(MenuItem::new("devtools", "Open DevTools").disabled(!has_url)));
        entries.push(MenuEntry::Separator);
        entries.push(MenuEntry::Item(MenuItem::new("screenshot", "Capture screenshot").disabled(!has_url)));
        entries.push(MenuEntry::Item(
            MenuItem::new("record", if recording { "Stop recording" } else { "Record browser" })
                .disabled(!recording && !has_url),
        ));
        entries.push(MenuEntry::Item(
            MenuItem::new("float", if floating { "Return to Environment" } else { "Float browser over chat" })
                .disabled(!has_url),
        ));
        // NOTE O-browser9: `pageItem(tab?.pictureInPicture ? "Close separate preview window" : …)`.
        let pip = tab.is_some_and(|tb| tb.picture_in_picture == Some(true));
        entries.push(MenuEntry::Item(
            MenuItem::new(
                "picture_in_picture",
                if pip { "Close separate preview window" } else { "Open separate preview window" },
            )
            .disabled(!has_url),
        ));
    }
    let responsive = tab.is_some_and(|tb| tb.viewport.mode == BrowserViewportMode::Responsive);
    entries.push(MenuEntry::Item(
        MenuItem::new("device_toolbar", if responsive { "Hide device toolbar" } else { "Show device toolbar" })
            .disabled(!has_url),
    ));
    entries.push(MenuEntry::Item(MenuItem::new("find", "Find in page…").disabled(!has_url)));
    entries.push(MenuEntry::Separator);
    entries.push(MenuEntry::Label("Page appearance".to_owned()));
    entries.push(MenuEntry::Item(MenuItem::new("appearance:system", "Match app").disabled(!has_url)));
    entries.push(MenuEntry::Item(MenuItem::new("appearance:light", "Light").disabled(!has_url)));
    entries.push(MenuEntry::Item(MenuItem::new("appearance:dark", "Dark").disabled(!has_url)));
    entries.push(MenuEntry::Separator);
    entries.push(MenuEntry::Label(format!("Zoom · {}%", (zoom * 100.0).round() as u32)));
    entries.push(MenuEntry::Item(MenuItem::new("zoom_out", "Zoom out").disabled(!has_url)));
    entries.push(MenuEntry::Item(MenuItem::new("zoom_reset", "Reset zoom").disabled(!has_url)));
    entries.push(MenuEntry::Item(MenuItem::new("zoom_in", "Zoom in").disabled(!has_url)));
    if !bot {
        entries.push(MenuEntry::Separator);
        entries.push(MenuEntry::Item(MenuItem::new("settings", "Browser settings…")));
    }

    let tab_snapshot = tab.cloned();
    menu::<H>(
        BROWSER_MORE_MENU_KEY,
        BROWSER_MORE_MENU_BTN_KEY,
        &entries,
        highlighted,
        MenuHandlers {
            select: Rc::new(move |h: &mut H, id: &str, tx: &mut Tx| {
                h.browser_ui_mut().more_menu_open = false;
                if id == "settings" {
                    h.browser_ui_mut().settings_open = true;
                    return;
                }
                let Some(tb) = &tab_snapshot else { return };
                match id {
                    "open_external" => {
                        h.on_browser_command(BrowserPanelCommand::OpenExternal { tab_id: tb.id.clone() }, tx)
                    }
                    "hard_reload" => h.on_browser_command(
                        BrowserPanelCommand::Reload { tab_id: tb.id.clone(), ignore_cache: true },
                        tx,
                    ),
                    "screenshot" => h.on_browser_command(BrowserPanelCommand::Screenshot { tab_id: tb.id.clone() }, tx),
                    "devtools" => h.on_browser_command(BrowserPanelCommand::DevTools { tab_id: tb.id.clone() }, tx),
                    "record" => h.on_browser_command(
                        BrowserPanelCommand::Record { tab_id: tb.id.clone(), start: !tb.recording },
                        tx,
                    ),
                    "float" => h.on_browser_command(
                        BrowserPanelCommand::Float { tab_id: tb.id.clone(), floating: !tb.floating },
                        tx,
                    ),
                    "picture_in_picture" => h.on_browser_command(
                        BrowserPanelCommand::PictureInPicture {
                            tab_id: tb.id.clone(),
                            enabled: tb.picture_in_picture != Some(true),
                        },
                        tx,
                    ),
                    "device_toolbar" => {
                        let next_mode = if tb.viewport.mode == BrowserViewportMode::Fill {
                            BrowserViewportMode::Responsive
                        } else {
                            BrowserViewportMode::Fill
                        };
                        h.on_browser_command(
                            BrowserPanelCommand::Viewport {
                                tab_id: tb.id.clone(),
                                viewport: BrowserViewport { mode: next_mode, ..tb.viewport.clone() },
                            },
                            tx,
                        );
                    }
                    "find" => {
                        h.browser_ui_mut().find_open = true;
                        tx.focus("browser-find-input", false);
                    }
                    "appearance:system" => h.on_browser_command(
                        BrowserPanelCommand::Appearance {
                            tab_id: tb.id.clone(),
                            appearance: BrowserAppearance::System,
                        },
                        tx,
                    ),
                    "appearance:light" => h.on_browser_command(
                        BrowserPanelCommand::Appearance { tab_id: tb.id.clone(), appearance: BrowserAppearance::Light },
                        tx,
                    ),
                    "appearance:dark" => h.on_browser_command(
                        BrowserPanelCommand::Appearance { tab_id: tb.id.clone(), appearance: BrowserAppearance::Dark },
                        tx,
                    ),
                    "zoom_out" => {
                        if let Some(&step) = ZOOM_STEPS.iter().rev().find(|&&s| s < tb.zoom - 0.001) {
                            h.on_browser_command(BrowserPanelCommand::Zoom { tab_id: tb.id.clone(), zoom: step }, tx);
                        }
                    }
                    "zoom_reset" => {
                        h.on_browser_command(BrowserPanelCommand::Zoom { tab_id: tb.id.clone(), zoom: 1.0 }, tx);
                    }
                    "zoom_in" => {
                        if let Some(&step) = ZOOM_STEPS.iter().find(|&&s| s > tb.zoom + 0.001) {
                            h.on_browser_command(BrowserPanelCommand::Zoom { tab_id: tb.id.clone(), zoom: step }, tx);
                        }
                    }
                    _ => {}
                }
            }),
            highlight: Rc::new(|h: &mut H, idx| h.browser_ui_mut().more_menu_highlighted = idx),
            dismiss: Box::new(|h: &mut H, _| h.browser_ui_mut().more_menu_open = false),
        },
        &Motion::new(reduced),
        p,
        t,
    )
}

fn browser_profile_menu<H: BrowserHost>(
    state: Option<&BrowserState>,
    highlighted: Option<usize>,
    reduced: bool,
    p: &Pal,
    t: &Type,
) -> El {
    let mut entries = vec![MenuEntry::Label("Open a new tab in".to_owned())];
    if let Some(st) = state {
        for profile in &st.profiles {
            entries.push(MenuEntry::Item(MenuItem::new(&format!("profile:{}", profile.id), &profile.name)));
        }
    }
    entries.push(MenuEntry::Separator);
    entries.push(MenuEntry::Item(MenuItem::new("settings", "Browser settings…")));

    menu::<H>(
        BROWSER_PROFILE_MENU_KEY,
        BROWSER_PROFILE_BTN_KEY,
        &entries,
        highlighted,
        MenuHandlers {
            select: Rc::new(|h: &mut H, id: &str, tx: &mut Tx| {
                h.browser_ui_mut().profile_menu_open = false;
                if id == "settings" {
                    h.browser_ui_mut().settings_open = true;
                } else if let Some(pid) = id.strip_prefix("profile:") {
                    h.on_browser_command(
                        BrowserPanelCommand::Create { url: None, profile_id: Some(pid.to_owned()) },
                        tx,
                    );
                }
            }),
            highlight: Rc::new(|h: &mut H, idx| h.browser_ui_mut().profile_menu_highlighted = idx),
            dismiss: Box::new(|h: &mut H, _| h.browser_ui_mut().profile_menu_open = false),
        },
        &Motion::new(reduced),
        p,
        t,
    )
}

fn pack_mods(m: Mods) -> u32 {
    let mut bits = 0u32;
    if m.shift {
        bits |= 1 << 0;
    }
    if m.ctrl {
        bits |= 1 << 1;
    }
    if m.alt {
        bits |= 1 << 2;
    }
    if m.cmd {
        bits |= 1 << 3;
    }
    bits
}

fn pointer_button_code(b: PointerButton) -> u8 {
    match b {
        PointerButton::Primary => 0,
        PointerButton::Middle => 1,
        PointerButton::Secondary => 2,
        _ => 0,
    }
}

fn key_name_and_text(key: &Key) -> (String, String) {
    match key {
        Key::Enter => ("Enter".to_owned(), "\r".to_owned()),
        Key::Escape => ("Escape".to_owned(), String::new()),
        Key::Tab => ("Tab".to_owned(), "\t".to_owned()),
        Key::Backspace => ("Backspace".to_owned(), String::new()),
        Key::Delete => ("Delete".to_owned(), String::new()),
        Key::Up => ("ArrowUp".to_owned(), String::new()),
        Key::Down => ("ArrowDown".to_owned(), String::new()),
        Key::Left => ("ArrowLeft".to_owned(), String::new()),
        Key::Right => ("ArrowRight".to_owned(), String::new()),
        Key::Home => ("Home".to_owned(), String::new()),
        Key::End => ("End".to_owned(), String::new()),
        Key::PageUp => ("PageUp".to_owned(), String::new()),
        Key::PageDown => ("PageDown".to_owned(), String::new()),
        Key::Text(s) => (s.clone(), s.clone()),
        // A character typed with Cmd: the key's own name, no text (Electron's `input.key`).
        Key::Command(c) => (c.to_string(), String::new()),
        other => (format!("{other:?}"), String::new()),
    }
}

fn browser_live_surface<H: BrowserHost>(tab_id: &str, surface: &rune::NativeSurface) -> El {
    let tid_layout = tab_id.to_owned();
    let tid_move = tab_id.to_owned();
    let tid_drag = tab_id.to_owned();
    let tid_sec = tab_id.to_owned();
    let tid_wheel = tab_id.to_owned();
    let tid_kd = tab_id.to_owned();
    let tid_ku = tab_id.to_owned();
    el().key(BROWSER_VIEWPORT_SLOT_KEY)
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .focusable(true)
        .pointer_buttons([PointerButton::Middle])
        .native_surface(surface, SurfaceFit::Fill)
        .surface_anchor(Align::Start, Align::Start)
        .on_layout_tx(move |h: &mut H, [x, y, w, h_px], tx| {
            // NOTE O-browser12: `browserBoundsFromRect(host.getBoundingClientRect())`: only a finite,
            // non-empty slot is reported, in whole pixels.
            let slot = BrowserBounds { x: f64::from(x), y: f64::from(y), width: f64::from(w), height: f64::from(h_px) };
            if let Some(bounds) = browser_bounds_from_rect(slot).filter(|_| w >= 1.0 && h_px >= 1.0) {
                h.on_browser_command(
                    BrowserPanelCommand::Resize {
                        tab_id: tid_layout.clone(),
                        width: bounds.width as f32,
                        height: bounds.height as f32,
                        scale: 1.0,
                    },
                    tx,
                );
            }
            tx.live_only();
        })
        .on_pointer_move_local(move |h: &mut H, p: PointerEvent, tx| {
            h.on_browser_command(
                BrowserPanelCommand::Mouse {
                    tab_id: tid_move.clone(),
                    kind: "move".to_owned(),
                    x: p.x,
                    y: p.y,
                    button: 0,
                    clicks: 0,
                    mods: pack_mods(tx.mods()),
                },
                tx,
            );
            tx.live_only();
        })
        .on_drag(move |h: &mut H, d: &mut Drag, tx| {
            let kind = match d.phase {
                Phase::Down => "down",
                Phase::Move => "move",
                Phase::Up => "up",
            };
            h.on_browser_command(
                BrowserPanelCommand::Mouse {
                    tab_id: tid_drag.clone(),
                    kind: kind.to_owned(),
                    x: d.x,
                    y: d.y,
                    button: pointer_button_code(tx.button()),
                    clicks: d.clicks.clamp(1, 3) as i32,
                    mods: pack_mods(tx.mods()),
                },
                tx,
            );
            tx.live_only();
        })
        .on_secondary_press_local(move |h: &mut H, p: PointerEvent, tx| {
            for kind in ["down", "up"] {
                h.on_browser_command(
                    BrowserPanelCommand::Mouse {
                        tab_id: tid_sec.clone(),
                        kind: kind.to_owned(),
                        x: p.x,
                        y: p.y,
                        button: 2,
                        clicks: 1,
                        mods: pack_mods(tx.mods()),
                    },
                    tx,
                );
            }
            tx.live_only();
        })
        .on_wheel(move |h: &mut H, w: WheelEvent, tx| {
            h.on_browser_command(
                BrowserPanelCommand::Wheel {
                    tab_id: tid_wheel.clone(),
                    x: w.x,
                    y: w.y,
                    dx: w.dx,
                    dy: w.dy,
                    mods: pack_mods(w.mods),
                },
                tx,
            );
            tx.live_only();
            true
        })
        .on_key(move |h: &mut H, ev: &KeyEvent, tx| {
            let (k, txt) = key_name_and_text(&ev.key);
            h.on_browser_command(
                BrowserPanelCommand::Key {
                    tab_id: tid_kd.clone(),
                    kind: "down".to_owned(),
                    key: k,
                    text: txt,
                    mods: pack_mods(ev.mods),
                    repeat: tx.key_repeat(),
                },
                tx,
            );
            tx.live_only();
            true
        })
        .on_key_up(move |h: &mut H, ev: &KeyEvent, tx| {
            let (k, _) = key_name_and_text(&ev.key);
            h.on_browser_command(
                BrowserPanelCommand::Key {
                    tab_id: tid_ku.clone(),
                    kind: "up".to_owned(),
                    key: k,
                    text: String::new(),
                    mods: pack_mods(ev.mods),
                    repeat: false,
                },
                tx,
            );
            tx.live_only();
            true
        })
}

fn browser_find_bar<H: BrowserHost>(
    tab_id: &str,
    query: &rune::TextEdit,
    state: Option<aiden_browser::engine::EngineFindState>,
    reduced: bool,
    p: &Pal,
    t: &Type,
) -> El {
    let tid_submit = tab_id.to_owned();
    let tid_prev = tab_id.to_owned();
    let tid_next = tab_id.to_owned();
    let tid_close = tab_id.to_owned();
    let counts = state.filter(|s| s.count > 0).map(|s| format!("{} / {}", s.active, s.count)).unwrap_or_default();
    row()
        .key("browser-find-bar")
        .role("search")
        .w_full()
        .items_center()
        .gap(6.0)
        .px(10.0)
        .py(4.0)
        .fill(p.control)
        .child(
            text_input(query, t.small)
                .key("browser-find-input")
                .role("textbox")
                .label("Find in page")
                .single_line()
                .placeholder("Find in page…", p.text3)
                .caret(p.text, p.list_selection)
                .grow(1.0)
                .min_w(0.0)
                .h(26.0)
                .px(8.0)
                .radius(RADII.control)
                .fill(p.input)
                .border(1.0, p.border_field)
                .color(p.text)
                .on_edit(|h: &mut H| &mut h.browser_ui_mut().find_query)
                .on_submit(move |h: &mut H, tx| {
                    let q = h.browser_ui().find_query.text.clone();
                    h.on_browser_command(
                        BrowserPanelCommand::Find {
                            tab_id: tid_submit.clone(),
                            query: q,
                            forward: true,
                            match_case: false,
                            next: true,
                        },
                        tx,
                    );
                }),
        )
        .child(text(counts).font(t.mini).color(p.text3))
        .child(
            Button::<H>::new("browser-find-prev", "Previous match")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&lucide::CHEVRON_UP)
                .icon_only()
                .reduced(reduced)
                .on_press(move |h: &mut H, tx: &mut Tx| {
                    let q = h.browser_ui().find_query.text.clone();
                    h.on_browser_command(
                        BrowserPanelCommand::Find {
                            tab_id: tid_prev.clone(),
                            query: q,
                            forward: false,
                            match_case: false,
                            next: true,
                        },
                        tx,
                    );
                })
                .build(p, t),
        )
        .child(
            Button::<H>::new("browser-find-next", "Next match")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&lucide::CHEVRON_DOWN)
                .icon_only()
                .reduced(reduced)
                .on_press(move |h: &mut H, tx: &mut Tx| {
                    let q = h.browser_ui().find_query.text.clone();
                    h.on_browser_command(
                        BrowserPanelCommand::Find {
                            tab_id: tid_next.clone(),
                            query: q,
                            forward: true,
                            match_case: false,
                            next: true,
                        },
                        tx,
                    );
                })
                .build(p, t),
        )
        .child(
            Button::<H>::new("browser-find-close", "Close find")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&lucide::X)
                .icon_only()
                .reduced(reduced)
                .on_press(move |h: &mut H, tx: &mut Tx| {
                    h.browser_ui_mut().find_open = false;
                    h.on_browser_command(BrowserPanelCommand::StopFind { tab_id: tid_close.clone() }, tx);
                })
                .build(p, t),
        )
}
