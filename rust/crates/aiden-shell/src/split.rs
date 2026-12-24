//! The chat shell (TS `SplitViewRoot` with the chat sidebar and the chat header): the sidebar at
//! 272 pt (236–340, its width and collapse saved through the host) easing over 300 ms, the
//! divider's drag and keys, the compact sheet below 700 pt with its scrim, the leading cluster
//! (sidebar toggle, back, forward) past the traffic lights, the open menus and dialogs, F6 area
//! navigation and the command bridge.

use aiden_icons::lucide;
use aiden_shell_core::focus::FocusRegion;
use aiden_shell_core::split::{SIDEBAR_COLLAPSED_KEY, SIDEBAR_WIDTH_KEY};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::shell::{SplitEffect, SplitEvent, SplitHandler};
use rune::{Cx, El, Key, KeyEvent, Tx, col, row};

use crate::dialogs::shell_dialog;
use crate::focus_regions::{AreaGuards, RegionSpec, area_focus_key};
use crate::host::ShellHost;
use crate::look::{HEADER_BAND, Look, collapsed_header_inset_with_menu, leading_cluster_offset_for};
use crate::sidebar::{SEARCH_KEY, SIDEBAR_KEY, SidebarModel, chat_key, sidebar, sidebar_menu, sidebar_submenu};
use crate::top_bar::{chat_top_bar, title_menu, workspace_chip_menu, workspace_tools_menu};

/// The split view's key: `shell-sidebar`, `shell-divider`, `shell-main`, `shell-scrim`.
pub const SHELL_KEY: &str = "shell";
/// The leading cluster and its buttons.
pub const LEADING_KEY: &str = "leading-cluster";
pub const MAIN_MENU_KEY: &str = "main-menu";
pub const TOGGLE_KEY: &str = "sidebar-toggle";
pub const BACK_KEY: &str = "history-back";
pub const FORWARD_KEY: &str = "history-forward";

/// Applies a split event and its effects: persistence through the host, focus moves.
pub fn split_event<H: ShellHost>(s: &mut H, event: SplitEvent, tx: &mut Tx) {
    let ui = s.ui_mut();
    let effects = ui.split.step(&mut ui.layers, event);
    for effect in effects {
        match effect {
            SplitEffect::PersistCollapsed(c) => s.persist(SIDEBAR_COLLAPSED_KEY, if c { "1" } else { "0" }.to_owned()),
            SplitEffect::PersistWidth(w) => s.persist(SIDEBAR_WIDTH_KEY, format!("{}", w.round())),
            SplitEffect::FocusToggle => tx.focus(TOGGLE_KEY, true),
            SplitEffect::FocusFirstControl => tx.focus_when_shown(SEARCH_KEY, true),
            SplitEffect::RestoreFocus => tx.return_focus(TOGGLE_KEY, tx.focus_visible()),
        }
    }
}

/// The window resized.
pub fn set_viewport<H: ShellHost>(s: &mut H, viewport: (f32, f32), tx: &mut Tx) {
    s.ui_mut().viewport = viewport;
    split_event(s, SplitEvent::Viewport(viewport.0), tx);
}

/// The sidebar's area: its open chat's row, else the list's Tab stop.
pub fn sidebar_region<H: ShellHost>(h: &H) -> RegionSpec {
    let model = SidebarModel::of(h);
    let open = h.sidebar().open_chat.as_deref().map(chat_key).filter(|k| model.rows.iter().any(|r| r.key == *k));
    let entry =
        open.or_else(|| h.ui().roving.stop(&model.rows).map(str::to_owned)).unwrap_or_else(|| SEARCH_KEY.to_owned());
    let hidden = h.ui().split.state().collapsed;
    RegionSpec { region: FocusRegion::Sidebar, container: SIDEBAR_KEY.to_owned(), entry: (!hidden).then_some(entry) }
}

/// Every area F6 visits.
pub fn regions<H: ShellHost>(h: &H) -> Vec<RegionSpec> {
    let mut specs = vec![sidebar_region(h)];
    specs.extend(h.regions());
    specs
}

fn leading_cluster<H: ShellHost>(h: &H, look: &Look) -> El {
    let collapsed = h.ui().split.state().collapsed;
    let (back, forward) = h.history();
    let label = if collapsed { "Show sidebar" } else { "Hide sidebar" };
    let shortcut = if look.mac() { "⌘B" } else { "Ctrl+B" };
    let toggle = Button::<H>::new(TOGGLE_KEY, label)
        .variant(Variant::Bar)
        .size(Size::Small)
        .icon(&lucide::PANEL_LEFT)
        .icon_only()
        .on_press(|s: &mut H, tx| split_event(s, SplitEvent::Toggle, tx))
        .build(&look.p, &look.t)
        .checked(!collapsed)
        .help(format!("Toggle sidebar ({shortcut})"));
    let history = |key: &str, label: &str, glyph: &'static rune::Icon, available: bool, direction: i32| {
        let b = Button::<H>::new(key.to_owned(), label)
            .variant(Variant::Bar)
            .size(Size::Small)
            .icon(glyph)
            .icon_only()
            .on_press(move |s: &mut H, tx| {
                if available {
                    s.traverse(direction, tx);
                }
            })
            .build(&look.p, &look.t)
            .help(label.to_owned());
        // `aria-disabled`: reaching an end leaves the button focusable but quiet, as the web does.
        if available { b } else { b.opacity(aiden_ui::components::DISABLED_OPACITY).aria_disabled(true) }
    };
    let chrome = h.ui().window_chrome;
    let mut cluster = row()
        .key(LEADING_KEY)
        .absolute(leading_cluster_offset_for(chrome), 0.0)
        .h(HEADER_BAND)
        .items_center()
        .gap(2.0)
        .paint_order(40);
    if h.ui().has_window_menu_button() {
        let main_menu = Button::<H>::new(MAIN_MENU_KEY, "Main menu")
            .variant(Variant::Bar)
            .size(Size::Small)
            .icon(&lucide::MENU)
            .icon_only()
            .on_press(|s: &mut H, tx| s.open_main_menu(tx))
            .build(&look.p, &look.t)
            .has_popup(rune::HasPopup::Menu)
            .help("Main menu".to_owned());
        cluster = cluster.child(main_menu);
    }
    cluster.child(toggle).child(history(BACK_KEY, "Go back", &lucide::ARROW_LEFT, back, -1)).child(history(
        FORWARD_KEY,
        "Go forward",
        &lucide::ARROW_RIGHT,
        forward,
        1,
    ))
}

/// The chat shell around `page` (the conversation and message box).
pub fn chat_shell<H: ShellHost>(h: &H, cx: &Cx<H>, page: El) -> El {
    let ui = h.ui();
    let look = Look::of(ui.appearance.as_ref(), ui.dark, ui.host, ui.translucent_sidebar, cx.is_reduced_motion())
        .with_system_and_tier(cx.system_contrast(), cx.render_tier());
    let state = ui.split.state();
    // `useSplitViewCollapsedHeaderInset`: only a collapsed sidebar insets the header. An open
    // compact sheet is not collapsed, so the header keeps its own padding under the sheet.
    let inset =
        state.collapsed.then(|| collapsed_header_inset_with_menu(ui.window_chrome, ui.has_window_menu_button()));
    let main = col()
        .key("chat-page")
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(chat_top_bar(h, inset, &look))
        .child(page.grow(1.0).min_h(0.0));
    shell_root_with_sidebar(h, cx, &look, sidebar(h, cx, &look), main)
}

/// [`chat_shell`] with a custom sidebar replacing the workspace sidebar in the split view's
/// sidebar slot (used on Bots routes where Electron mounts `BotSidebar` in place of the workspace
/// outline).
pub fn chat_shell_with_sidebar<H: ShellHost>(h: &H, cx: &Cx<H>, custom_sidebar: El, page: El) -> El {
    let ui = h.ui();
    let look = Look::of(ui.appearance.as_ref(), ui.dark, ui.host, ui.translucent_sidebar, cx.is_reduced_motion())
        .with_system_and_tier(cx.system_contrast(), cx.render_tier());
    let state = ui.split.state();
    let inset =
        state.collapsed.then(|| collapsed_header_inset_with_menu(ui.window_chrome, ui.has_window_menu_button()));
    let main = col()
        .key("chat-page")
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(chat_top_bar(h, inset, &look))
        .child(page.grow(1.0).min_h(0.0));
    let wrapped_sidebar =
        crate::look::sidebar_surface(col().key(SIDEBAR_KEY).w_full().h_full().min_h(0.0).clip_rounded(0.0), &look)
            .child(rune::el().key("sidebar-band").w_full().h(HEADER_BAND).window_drag())
            .child(col().grow(1.0).min_h(0.0).w_full().child(custom_sidebar));
    shell_root_with_sidebar(h, cx, &look, wrapped_sidebar, main)
}

/// [`chat_shell_with_sidebar`] with the top bar handed to `build_page` (mirroring
/// [`chat_shell_with_top_bar`]), so routes with their own header (such as `/bots`) can discard
/// or overlay the workspace top bar instead of stacking a duplicate bar above their header.
pub fn chat_shell_with_sidebar_and_top_bar<H: ShellHost>(
    h: &H,
    cx: &Cx<H>,
    custom_sidebar: El,
    build_page: impl FnOnce(El) -> El,
) -> El {
    let ui = h.ui();
    let look = Look::of(ui.appearance.as_ref(), ui.dark, ui.host, ui.translucent_sidebar, cx.is_reduced_motion())
        .with_system_and_tier(cx.system_contrast(), cx.render_tier());
    let state = ui.split.state();
    let inset =
        state.collapsed.then(|| collapsed_header_inset_with_menu(ui.window_chrome, ui.has_window_menu_button()));
    let top_bar = chat_top_bar(h, inset, &look);
    let main = build_page(top_bar).key("chat-page").w_full().h_full().min_h(0.0);
    let wrapped_sidebar =
        crate::look::sidebar_surface(col().key(SIDEBAR_KEY).w_full().h_full().min_h(0.0).clip_rounded(0.0), &look)
            .child(rune::el().key("sidebar-band").w_full().h(HEADER_BAND).window_drag())
            .child(col().grow(1.0).min_h(0.0).w_full().child(custom_sidebar));
    shell_root_with_sidebar(h, cx, &look, wrapped_sidebar, main)
}

/// [`chat_shell_with_sidebar`] without the workspace chat top bar: hands the collapsed-sidebar
/// header inset to `build_page` so routes that render their own header (such as `/bots`) do not
/// stack a duplicate workspace top bar above their page header.
pub fn chat_shell_with_custom_sidebar<H: ShellHost>(
    h: &H,
    cx: &Cx<H>,
    custom_sidebar: El,
    build_page: impl FnOnce(Option<f32>) -> El,
) -> El {
    let ui = h.ui();
    let look = Look::of(ui.appearance.as_ref(), ui.dark, ui.host, ui.translucent_sidebar, cx.is_reduced_motion())
        .with_system_and_tier(cx.system_contrast(), cx.render_tier());
    let state = ui.split.state();
    let inset =
        state.collapsed.then(|| collapsed_header_inset_with_menu(ui.window_chrome, ui.has_window_menu_button()));
    let main = build_page(inset).key("chat-page").w_full().h_full().min_h(0.0);
    let wrapped_sidebar =
        crate::look::sidebar_surface(col().key(SIDEBAR_KEY).w_full().h_full().min_h(0.0).clip_rounded(0.0), &look)
            .child(rune::el().key("sidebar-band").w_full().h(HEADER_BAND).window_drag())
            .child(col().grow(1.0).min_h(0.0).w_full().child(custom_sidebar));
    shell_root_with_sidebar(h, cx, &look, wrapped_sidebar, main)
}

/// The command bridge, then F6 area navigation.
fn command_or_area_key<H: ShellHost>(s: &mut H, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let overlay = s.ui().overlay_open();
    if !overlay && s.command_key(ev, tx) {
        return true;
    }
    let guards = AreaGuards { overlay_open: overlay, ..AreaGuards::default() };
    let specs = regions(s);
    area_focus_key(&specs, ev, guards, tx)
}

/// F6 and ⇧F6 for what the app mounts beside the shell (the Environment work surface, floating
/// viewers): the web listens on the window, so area navigation, or the command saved on the key,
/// works from there too. Keys inside the shell are its own root's.
pub fn area_key_beside_shell<H: ShellHost>(s: &mut H, ev: &KeyEvent, tx: &mut Tx) -> bool {
    ev.key == Key::Function(6) && !tx.focus_within(SHELL_ROOT_KEY) && command_or_area_key(s, ev, tx)
}

/// The shell root's key, around the split view.
pub const SHELL_ROOT_KEY: &str = "chat-shell";

/// The shell root around the split view: command bridge, F6 areas, the leading cluster, the open
/// menus and the dialog.
fn shell_root<H: ShellHost>(h: &H, cx: &Cx<H>, look: &Look, main: El) -> El {
    shell_root_with_sidebar(h, cx, look, sidebar(h, cx, look), main)
}

fn shell_root_with_sidebar<H: ShellHost>(h: &H, cx: &Cx<H>, look: &Look, sidebar_el: El, main: El) -> El {
    let ui = h.ui();
    let on_event: SplitHandler<H> = std::rc::Rc::new(|s: &mut H, e: SplitEvent, tx: &mut Tx| split_event(s, e, tx));
    let split = ui.split.view(SHELL_KEY, sidebar_el, main, on_event, &look.m, &look.p);
    let mut root = col()
        .key(SHELL_ROOT_KEY)
        .w_full()
        .h_full()
        .fill(look.p.window_base)
        // The command bridge, then F6 area navigation, before any element sees the key (the web
        // runs both in the capture phase).
        .on_key_preview(|s: &mut H, ev, tx| {
            // Where the app opts in to modifier keys, a held ⌘ arms the row hints from here too
            // (the same transition `App::on_modifiers` reports; applying it twice is a no-op).
            if matches!(ev.key, Key::Modifier { .. }) {
                crate::sidebar::modifiers_changed(s, ev.mods, tx);
                return false;
            }
            command_or_area_key(s, ev, tx)
        })
        .on_key(|s: &mut H, ev, tx| {
            if ev.key == Key::Escape && s.ui().split.compact_open() && s.ui().dialog.is_none() && s.ui().menu.is_none()
            {
                split_event(s, SplitEvent::Escape, tx);
                return true;
            }
            false
        })
        .child(split)
        .child(leading_cluster(h, look));
    if let Some(p) = crate::hover_preview::overlay(h, cx, look) {
        root = root.child(p);
    }
    if let Some(m) = sidebar_menu(h, cx, look) {
        root = root.child(m);
    }
    if let Some(m) = sidebar_submenu(h, cx, look) {
        root = root.child(m);
    }
    if let Some(m) = title_menu(h, cx, look) {
        root = root.child(m);
    }
    if let Some(m) = workspace_chip_menu(h, cx, look) {
        root = root.child(m);
    }
    if let Some(m) = workspace_tools_menu(h, cx, look) {
        root = root.child(m);
    }
    if let Some(d) = shell_dialog(h, look) {
        root = root.child(d);
    }
    root
}

/// [`chat_shell`] with the top bar handed to `build_page` instead of stacked above the page:
/// the transcript draws the header itself as its translucent overlay
/// (`TranscriptChrome { toolbar: Some(top_bar) }`), as React's `ScrollArea`.
pub fn chat_shell_with_top_bar<H: ShellHost>(h: &H, cx: &Cx<H>, build_page: impl FnOnce(El) -> El) -> El {
    let ui = h.ui();
    let look = Look::of(ui.appearance.as_ref(), ui.dark, ui.host, ui.translucent_sidebar, cx.is_reduced_motion())
        .with_system_and_tier(cx.system_contrast(), cx.render_tier());
    let state = ui.split.state();
    // `useSplitViewCollapsedHeaderInset`: only a collapsed sidebar insets the header. An open
    // compact sheet is not collapsed, so the header keeps its own padding under the sheet.
    let inset =
        state.collapsed.then(|| collapsed_header_inset_with_menu(ui.window_chrome, ui.has_window_menu_button()));
    let top_bar = chat_top_bar(h, inset, &look);
    let page = build_page(top_bar).key("chat-page").w_full().h_full().min_h(0.0);
    shell_root(h, cx, &look, page)
}
