//! The chat's top bar (TS `chat-top-bar.tsx`, `ui.tsx` header): a 52 pt drag band with the
//! chat title as a menu trigger (Rename… and Copy title; Duplicate chat waits for its
//! milestone) and the workspace chip beside it, padded clear of the leading cluster while the
//! sidebar is collapsed. In v0.1 the chip is display only (its status line is its help text),
//! and the workspace tool buttons stay hidden.

use std::rc::Rc;

use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::ShapeExt;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::{MenuEntry, MenuItem};
use rune::{Cx, El, Tx, icon, row, text};

use crate::host::{
    ChatTopBarHost, ChipData, OpenMenu, ShellHost, TopBarToolTab, TopBarTools, TopBarUpdatePill, WorkspaceChipAction,
};
use crate::look::{HEADER_BAND, Look};
use crate::menus::{MenuSelect, open_menu, shell_menu};

/// The header's key and its parts.
pub const TOP_BAR_KEY: &str = "chat-top-bar";
pub const TITLE_KEY: &str = "chat-title";
pub const TITLE_MENU: &str = "chat-title-menu";
pub const CHIP_KEY: &str = "workspace-chip";
pub const CHIP_MENU: &str = "workspace-chip-menu";
pub const TOOL_BUTTONS_KEY: &str = "workspace-tool-buttons";
pub const QUICK_VIEW_TOGGLE_KEY: &str = "quick-view-toggle";
pub const TERMINAL_TOGGLE_KEY: &str = "top-bar-terminal-toggle";
pub const TOOLS_MENU_KEY: &str = "workspace-tools-menu";
pub const TOOLS_MENU_POPUP_KEY: &str = "workspace-tools-menu-popup";
pub const ENVIRONMENT_TOGGLE_KEY: &str = "environment-toggle";
pub const UPDATE_PILL_KEY: &str = "top-bar-update-pill";

/// Below this header content width the individual tool buttons fold into "More workspace tools".
const COMPACT_TOOLBAR_CONTENT_WIDTH: f32 = 680.0;
/// Design mode's header is tight below this content width: Quick View and Terminal move into the
/// overflow menu (`TIGHT_TOOLBAR_CONTENT_WIDTH`).
const TIGHT_TOOLBAR_CONTENT_WIDTH: f32 = 480.0;
/// The overflow menu's rows for the folded buttons.
const QUICK_VIEW_ITEM: &str = "quick-view";
const TERMINAL_ITEM: &str = "terminal";
/// At or below this header content width the workspace chip hides so the title stays readable
/// (styles.css `@container chat-toolbar (max-width: 560px) { .workspace-chip { display: none } }`).
const HIDE_CHIP_CONTENT_WIDTH: f32 = 560.0;
/// The title's readable minimum beside an accessory (`ui.tsx` header `h1`: `min-w-24`).
const TITLE_MIN_WIDTH_WITH_ACCESSORY: f32 = 96.0;

pub fn tool_button_key(tab: TopBarToolTab) -> String {
    format!("workspace-tool-{}", tab.id())
}

/// The title menu's items, exactly: Rename… and Copy title.
pub fn title_menu_entries() -> Vec<MenuEntry> {
    vec![
        MenuEntry::Item(MenuItem::new("rename", "Rename…").icon(&lucide::PENCIL)),
        MenuEntry::Separator,
        MenuEntry::Item(MenuItem::new("copy-title", "Copy title")),
    ]
}

/// The workspace chip: display only, its status line as help and description.
pub fn workspace_chip(chip: &ChipData, look: &Look) -> El {
    let p = &look.p;
    let glyph = if chip.is_repo() {
        &lucide::FOLDER_GIT_2
    } else if chip.no_workspace {
        &lucide::MESSAGE_CIRCLE
    } else {
        &lucide::FOLDER
    };
    let mut c = row()
        .key(CHIP_KEY)
        // React's `Button` trigger: a button named `Workspace <name>` (its menu is v0.2).
        .role("button")
        .label(format!("Workspace {}", chip.name))
        .h(28.0)
        .min_w(0.0)
        .max_w(176.0)
        .items_center()
        .gap(4.0)
        .px(8.0)
        .button_shape()
        .fill(p.control.alpha(p.control.a * 0.5))
        .child(icon(glyph, 14.0).color(p.text2).a11y_hidden())
        .child(text(chip.name.clone()).font(look.t.button).color(p.text2).truncate().min_w(0.0));
    let help = match (&chip.folder_path, chip.status_line()) {
        (None, _) => format!("{} has no folder", chip.name),
        (Some(path), Some(status)) => format!("{path}\n{status}"),
        (Some(path), None) => path.clone(),
    };
    if let Some(status) = chip.status_line() {
        c = c.description(status);
    }
    c.help(help)
}

fn chip_glyph(chip: &ChipData) -> &'static rune::Icon {
    if chip.is_repo() {
        &lucide::FOLDER_GIT_2
    } else if chip.no_workspace {
        &lucide::MESSAGE_CIRCLE
    } else {
        &lucide::FOLDER
    }
}

/// The workspace chip: interactive menu button when the host provides [`WorkspaceChipMenuInfo`]
/// and the workspace has a folder; static non-menu label when folderless; display-only fallback
/// when the host does not opt in (v0.1 goldens).
fn workspace_chip_for<H: ShellHost>(h: &H, chip: &ChipData, look: &Look) -> El {
    let Some(_info) = h.workspace_chip_menu_info() else {
        return workspace_chip(chip, look);
    };
    let p = &look.p;
    let glyph = chip_glyph(chip);
    if chip.folder_path.is_none() {
        return row()
            .key(CHIP_KEY)
            .label(chip.name.clone())
            .h(28.0)
            .min_w(0.0)
            .max_w(176.0)
            .items_center()
            .gap(4.0)
            .px(8.0)
            .button_shape()
            .fill(p.control.alpha(p.control.a * 0.5))
            .help(format!("{} has no folder", chip.name))
            .child(icon(glyph, 14.0).color(p.text2).a11y_hidden())
            .child(text(chip.name.clone()).font(look.t.small).color(p.text2).truncate().min_w(0.0));
    }
    let open = h.ui().menu_open(&OpenMenu::WorkspaceChip);
    let mut b = Button::<H>::new(CHIP_KEY, chip.name.clone())
        .variant(Variant::Bar)
        .size(Size::Small)
        .aria_label(format!("Workspace {}", chip.name))
        .icon(glyph)
        .icon_size(14.0)
        .tint(p.text2)
        .content(text(chip.name.clone()).font(look.t.button).color(p.text2).truncate().min_w(0.0))
        .padding(8.0)
        .gap(4.0)
        .expanded(open)
        .on_press(|s: &mut H, tx| {
            let keyboard = tx.focus_visible();
            open_menu(s, OpenMenu::WorkspaceChip, CHIP_MENU, Some("copy-folder-path"), keyboard, tx);
        })
        .build(p, &look.t)
        .has_popup(rune::HasPopup::Menu)
        .min_w(0.0)
        .max_w(176.0)
        .fill(p.control.alpha(p.control.a * 0.5));
    if let Some(status) = chip.status_line() {
        b = b.description(status);
    }
    if let Some(path) = &chip.folder_path {
        b = b.help(path.clone());
    }
    b
}

fn header_content_width<H: ShellHost>(h: &H, left_pad: f32, right_pad: f32) -> f32 {
    if let Some(design) = h.design_header() {
        return (design.width - left_pad - right_pad).max(0.0);
    }
    let ui = h.ui();
    let split = ui.split.state();
    let sidebar_taken = if split.collapsed || split.compact() { 0.0 } else { split.rendered_width() };
    (ui.viewport.0 - sidebar_taken - h.docked_right_panel_width() - left_pad - right_pad).max(0.0)
}

/// The header's right padding: `px-4`, plus the trailing window-controls clearance only while
/// the header reaches the window's trailing edge (`useTrailingWindowControlsClearance`). A docked
/// Environment panel is laid out beside the chat column and owns that corner, so the header then
/// keeps its plain `px-4`.
fn header_right_pad<H: ShellHost>(h: &H) -> f32 {
    let ui = h.ui();
    if h.design_header().is_some_and(|design| !design.trailing_edge) {
        return 16.0;
    }
    if ui.docked_right_panel || h.docked_right_panel_width() > 0.0 {
        16.0
    } else {
        16.0 + crate::look::window_controls_inset(ui.window_chrome, ui.window_full_screen)
    }
}

/// ts chat-top-bar `TOOL_BUTTON_ORDER`: Changes, Browser, Device, Files.
const TOOL_BUTTON_ORDER: [TopBarToolTab; 4] =
    [TopBarToolTab::Review, TopBarToolTab::Browser, TopBarToolTab::Devices, TopBarToolTab::Files];

/// Whether the workspace has this tool: its header button shows, and its command runs.
pub fn tool_available(tools: &TopBarTools, tab: TopBarToolTab) -> bool {
    if !tools.has_workspace {
        return false;
    }
    match tab {
        TopBarToolTab::Review => tools.has_folder && tools.has_folder_access && tools.is_repo,
        TopBarToolTab::Files => tools.has_folder && tools.has_folder_access,
        // ts chat-top-bar `available`: the Browser needs only a workspace (v0.4, plan §10).
        TopBarToolTab::Browser => true,
        TopBarToolTab::Devices => tools.devices_enabled,
        TopBarToolTab::Context => true,
        TopBarToolTab::Subagents => tools.subagents_enabled,
    }
}

/// Moves focus to the next workspace-toolbar control (`More workspace tools`, or `Show Environment`
/// when there is no workspace) when a focused workspace tool button leaves mid-chat.
pub fn handoff_leaving_tool_focus(focused: Option<&str>, tools: &TopBarTools, tx: &mut Tx) {
    if leaving_workspace_tool(focused, tools) {
        let neighbour = if tools.has_workspace { TOOLS_MENU_KEY } else { ENVIRONMENT_TOGGLE_KEY };
        tx.focus(neighbour, false);
    }
}

/// Whether the focused control is a workspace tool that this strip no longer offers.
pub fn leaving_workspace_tool(focused: Option<&str>, tools: &TopBarTools) -> bool {
    let Some(key) = focused else { return false };
    (key == TERMINAL_TOGGLE_KEY && !(tools.has_folder && tools.has_folder_access))
        || (key == tool_button_key(TopBarToolTab::Files) && !tool_available(tools, TopBarToolTab::Files))
        || (key == tool_button_key(TopBarToolTab::Review) && !tool_available(tools, TopBarToolTab::Review))
        || (key == tool_button_key(TopBarToolTab::Devices) && !tool_available(tools, TopBarToolTab::Devices))
}

/// `QuickViewIcon` (`renderer/components/environment-panel.tsx:3255`): two status dots with bars.
static QUICK_VIEW_ICON: rune::Icon = rune::Icon {
    name: "quick-view",
    view: 24.0,
    body: r#"<g fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="7" cy="7" r="2.5"/><path d="M12 7h7"/><circle cx="7" cy="17" r="2.5"/><path d="M12 17h7"/></g>"#,
};

/// `WORKSPACE_TOOLS`' icons (`renderer/lib/workspace-tools.ts`).
fn tool_icon(tab: TopBarToolTab) -> &'static rune::Icon {
    match tab {
        TopBarToolTab::Review => &lucide::GIT_COMPARE_ARROWS,
        TopBarToolTab::Browser => &lucide::GLOBE,
        TopBarToolTab::Devices => &lucide::SMARTPHONE,
        TopBarToolTab::Files => &lucide::FILES,
        TopBarToolTab::Context => &lucide::CIRCLE_GAUGE,
        TopBarToolTab::Subagents => &lucide::USERS,
    }
}

fn workspace_tool_buttons<H: ShellHost>(
    h: &H,
    chat_id: Option<&str>,
    tools: &TopBarTools,
    compact: bool,
    tight: bool,
    editors_group: Option<El>,
    look: &Look,
) -> El {
    let p = &look.p;
    let t = &look.t;
    let chat_suffix = chat_id.unwrap_or("");
    let animate_tools = h.ui().top_bar_animate_tools;
    let presence = |key: String, child: El| {
        let mut r = row().key(format!("{key}-{chat_suffix}")).items_center();
        // A control that leaves does so only mid-chat (the strip itself is keyed by chat), so
        // its exit always slides; its entrance slides only when a chat is already on screen.
        let enter = if animate_tools { look.m.small() } else { rune::Anim::INSTANT };
        r = r.transition(rune::Transition::opacity()).transition_motion(enter, look.m.small());
        r.child(child)
    };
    let mut group = row().key(TOOL_BUTTONS_KEY).items_center().gap(2.0);
    if let Some(leading) = h.top_bar_leading() {
        group = group.child(leading);
    }
    // 1. Quick View toggle (leads the workspace tools).
    let qv_label = if tools.quick_view_open { "Hide Quick View" } else { "Show Quick View" };
    let quick_view = {
        Button::<H>::new(QUICK_VIEW_TOGGLE_KEY, qv_label)
            .variant(Variant::Bar)
            .size(Size::Small)
            .icon(&QUICK_VIEW_ICON)
            .icon_only()
            .disabled(tools.git_dimmed)
            .on_press(|s: &mut H, tx| {
                if s.top_bar_tools().is_some_and(|t| t.git_busy) {
                    return;
                }
                ChatTopBarHost::toggle_quick_view(s, tx);
            })
            .pressed(tools.quick_view_open)
            .build(p, t)
            .help(qv_label.to_owned())
    };
    if !tight {
        // React `chat-top-bar.tsx:583-587`: leading Quick View toggle followed by a vertical divider.
        group = group.child(quick_view).child(rune::el().w(1.0).h(16.0).mx(4.0).fill(p.separator).a11y_hidden());
    }
    // Chat-scoped strip for presence-animated folder tools (Terminal, Review, Files): switching
    // chats changes the strip key so any mid-slide entrance/exit ends at once with no animation.
    let mut strip = row().key(format!("{TOOL_BUTTONS_KEY}-strip-{chat_suffix}")).items_center().gap(2.0);
    // 2. Terminal toggle (only when folder & folder access).
    if !tight && tools.has_folder && tools.has_folder_access {
        let term_label = if tools.terminal_open { "Hide terminal" } else { "Show terminal" };
        let focus_key = TERMINAL_TOGGLE_KEY.to_owned();
        let btn = Button::<H>::new(TERMINAL_TOGGLE_KEY, term_label)
            .variant(Variant::Bar)
            .size(Size::Small)
            .icon(&lucide::SQUARE_TERMINAL)
            .icon_only()
            .disabled(tools.git_dimmed)
            .on_press(|s: &mut H, tx| {
                if s.top_bar_tools().is_some_and(|t| t.git_busy) {
                    return;
                }
                ChatTopBarHost::toggle_terminal(s, tx);
            })
            .pressed(tools.terminal_open)
            .build(p, t)
            .help(term_label.to_owned())
            .on_focus_change(move |h: &mut H, focused: bool, _tx| {
                let ui = h.ui_mut();
                if focused {
                    ui.top_bar_focused_tool = Some(focus_key.clone());
                } else if ui.top_bar_focused_tool.as_deref() == Some(focus_key.as_str()) {
                    ui.top_bar_focused_tool = None;
                }
            });
        strip = strip.child(presence(format!("{TERMINAL_TOGGLE_KEY}-presence"), btn));
    }
    // 3. Individual tool buttons when not compact, in ts TOOL_BUTTON_ORDER: Changes, Browser, Files.
    if !compact {
        for tab in TOOL_BUTTON_ORDER {
            if !tool_available(tools, tab) {
                continue;
            }
            let pressed = tools.tools_presented && tools.active_tab == Some(tab);
            let label = if pressed { format!("Hide {}", tab.label()) } else { format!("Show {}", tab.label()) };
            let key = tool_button_key(tab);
            let focus_key = key.clone();
            let btn = Button::<H>::new(key.clone(), label)
                .variant(Variant::Bar)
                .size(Size::Small)
                .icon(tool_icon(tab))
                .icon_only()
                .disabled(tools.git_dimmed)
                .on_press(move |s: &mut H, tx| {
                    if s.top_bar_tools().is_some_and(|t| t.git_busy) {
                        return;
                    }
                    ChatTopBarHost::activate_workspace_tool(s, tab, tx);
                })
                .pressed(pressed)
                .build(p, t)
                .help(tab.label().to_owned())
                .on_focus_change(move |h: &mut H, focused: bool, _tx| {
                    let ui = h.ui_mut();
                    if focused {
                        ui.top_bar_focused_tool = Some(focus_key.clone());
                    } else if ui.top_bar_focused_tool.as_deref() == Some(focus_key.as_str()) {
                        ui.top_bar_focused_tool = None;
                    }
                });
            strip = strip.child(presence(format!("{key}-presence"), btn));
        }
    }
    group = group.child(strip);
    // 4. Open in editor (with its own leading divider).
    if let Some(ed) = editors_group {
        group = group.child(ed);
    }
    // 5. More workspace tools overflow menu.
    if tools.has_workspace {
        let open = h.ui().menu_open(&OpenMenu::WorkspaceTools);
        group = group.child(
            Button::<H>::new(TOOLS_MENU_KEY, "More workspace tools")
                .variant(Variant::Bar)
                .size(Size::Small)
                .icon(&lucide::ELLIPSIS)
                .icon_only()
                .disabled(tools.git_dimmed)
                .expanded(open)
                .on_press(|s: &mut H, tx| {
                    if s.top_bar_tools().is_some_and(|t| t.git_busy) {
                        return;
                    }
                    let keyboard = tx.focus_visible();
                    open_menu(s, OpenMenu::WorkspaceTools, TOOLS_MENU_POPUP_KEY, None, keyboard, tx);
                })
                .build(p, t)
                .press_on_return()
                .has_popup(rune::HasPopup::Menu)
                .help("More workspace tools".to_owned()),
        );
    }
    // 6. Environment toggle (ends the workspace tools).
    let env_label = if tools.environment_open { "Hide Environment" } else { "Show Environment" };
    group = group.child(
        Button::<H>::new(ENVIRONMENT_TOGGLE_KEY, env_label)
            .variant(Variant::Bar)
            .size(Size::Small)
            .icon(if tools.environment_open { &lucide::PANEL_RIGHT_CLOSE } else { &lucide::PANEL_RIGHT_OPEN })
            .icon_only()
            .disabled(tools.git_dimmed)
            .on_press(|s: &mut H, tx| {
                if s.top_bar_tools().is_some_and(|t| t.git_busy) {
                    return;
                }
                ChatTopBarHost::toggle_environment(s, tx);
            })
            .pressed(tools.environment_open)
            .build(p, t)
            .help(env_label.to_owned()),
    );
    group
}

/// The header. `inset` is the left padding while the sidebar is collapsed.
pub fn chat_top_bar<H: ShellHost>(h: &H, inset: Option<f32>, look: &Look) -> El {
    let stamp = crate::region_stamp::top_bar_stamp(h, inset, look);
    rune::region_with(TOP_BAR_KEY, stamp, || chat_top_bar_body(h, inset, look))
}

fn chat_top_bar_body<H: ShellHost>(h: &H, inset: Option<f32>, look: &Look) -> El {
    let data = h.top_bar();
    let p = &look.p;
    let ui = h.ui();
    let left_pad = inset.unwrap_or(16.0) + 12.0;
    let right_pad = header_right_pad(h);
    let tools = h.top_bar_tools();
    // The container query measures the header's content box: its padding only, not the
    // `gap-3` after the (empty) leading slot that `left_pad` also carries.
    let content_w = header_content_width(h, left_pad - 12.0, right_pad);
    let hide_chip = content_w <= HIDE_CHIP_CONTENT_WIDTH;
    let compact_tools = content_w < COMPACT_TOOLBAR_CONTENT_WIDTH;
    let design = h.design_header().is_some();
    let tight = design && content_w < TIGHT_TOOLBAR_CONTENT_WIDTH;
    let open = ui.menu_open(&OpenMenu::Title);
    // The generated-title reveal plays in the chat's sidebar row, not here (TS
    // `GeneratedTitleReveal` lives in `chat-sidebar.tsx`): the header shows the new title whole.
    let title = if data.persisted {
        Button::<H>::new(TITLE_KEY, data.title.clone())
            .variant(Variant::Bar)
            .size(Size::Small)
            // React's trigger: `px-1.5 gap-1 text-strong`.
            .padding(6.0)
            .gap(4.0)
            .expanded(open)
            // `<span className="min-w-0 truncate">`: the title truncates as the trigger shrinks.
            .content(text(data.title.clone()).font(look.t.button).color(p.text).truncate().min_w(0.0))
            .on_press(|s: &mut H, tx| {
                let keyboard = tx.focus_visible();
                open_menu(s, OpenMenu::Title, TITLE_MENU, Some("rename"), keyboard, tx);
            })
            .build(p, &look.t)
            .has_popup(rune::HasPopup::Menu)
            .help(data.title.clone())
            // React's `max-w-full min-w-0 shrink`: the trigger shrinks with its heading.
            .min_w(0.0)
            .shrink()
            .child(icon(&lucide::CHEVRON_DOWN, 14.0).color(p.text3).a11y_hidden())
    } else {
        text(data.title.clone()).key(TITLE_KEY).font(look.t.button).color(p.text).truncate().help(data.title.clone())
    };
    // The design chat column keeps every control, so its title gives way first.
    let title_min_w = if tools.is_some() && !design { TITLE_MIN_WIDTH_WITH_ACCESSORY } else { 0.0 };
    // A row, so the trigger inside shrinks with the heading (`h1.min-w-0 truncate`) instead of
    // overflowing onto the chip. When the chat has lineage (`startedBy` or `forkedFrom`), React
    // wraps the title trigger and `ChatLineageLine` in a vertical block under the title (`chat-pane.tsx:4477-4507`).
    let started_by_chat = h.started_by_chat();
    let forked_from = h.forked_from();
    let mut heading = if started_by_chat.is_some() || forked_from.is_some() {
        let mut col_heading =
            rune::col().role("heading").level(1).label(data.title.clone()).min_w(title_min_w).child(title);
        if let Some((label, lead_path)) = started_by_chat {
            let lineage_content = match lead_path {
                None => text(label)
                    .key("chat-started-by-chat-source")
                    .font(look.t.small)
                    .color(p.text2)
                    .truncate()
                    .min_w(0.0),
                Some(lead_path) => rune::el()
                    .key("chat-started-by-chat-source")
                    .role("button")
                    .label(label.clone())
                    .focusable(true)
                    .min_w(0.0)
                    .button_shape()
                    .on_press(move |s: &mut H, tx: &mut Tx| ChatTopBarHost::open_started_by_chat(s, &lead_path, tx))
                    .child(text(label).font(look.t.small).color(p.text2).truncate().min_w(0.0)),
            };
            let lineage = row()
                .key("chat-started-by-chat")
                .min_w(0.0)
                .items_center()
                .gap(4.0)
                .child(icon(&lucide::MESSAGES_SQUARE, 12.0).color(p.text2).a11y_hidden())
                .child(lineage_content);
            col_heading = col_heading.child(lineage);
        }
        if let Some((source_id, source_title)) = forked_from {
            let label = aiden_transcript_core::chat_copy_view::forked_from_label(Some(&source_title));
            let deleted = source_title.trim().is_empty();
            let lineage_content = if deleted {
                text(label).key("chat-fork-lineage-source").font(look.t.small).color(p.text2).truncate().min_w(0.0)
            } else {
                let target_id = source_id.clone();
                rune::el()
                    .key("chat-fork-lineage-source")
                    .role("button")
                    .label(label.clone())
                    .focusable(true)
                    .min_w(0.0)
                    .button_shape()
                    .on_press(move |s: &mut H, tx: &mut Tx| ChatTopBarHost::open_fork_source(s, &target_id, tx))
                    .child(text(label).font(look.t.small).color(p.text2).truncate().min_w(0.0))
            };
            let lineage = row()
                .key("chat-fork-lineage")
                .min_w(0.0)
                .items_center()
                .gap(4.0)
                .child(icon(&lucide::GIT_FORK, 12.0).color(p.text2).a11y_hidden())
                .child(lineage_content);
            col_heading = col_heading.child(lineage);
        }
        col_heading
    } else {
        row().role("heading").level(1).label(data.title.clone()).min_w(title_min_w).child(title)
    };
    if tools.is_some() {
        heading = heading.shrink();
    }
    let mut middle =
        row().key(format!("{TOP_BAR_KEY}-title")).grow(1.0).min_w(0.0).items_center().gap(8.0).child(heading);
    if tools.is_some() {
        middle = middle.shrink();
    }
    if !hide_chip && let Some(chip) = &data.workspace {
        let mut chip_el = workspace_chip_for(h, chip, look);
        if tools.is_some() {
            chip_el = chip_el.shrink();
        }
        middle = middle.child(chip_el);
    }
    let mut bar = row()
        .key(TOP_BAR_KEY)
        .role("banner")
        .w_full()
        .min_h(HEADER_BAND)
        .items_center()
        .gap(12.0)
        // `px-4` plus the header's `gap-3` before the title container (the leading slot is
        // empty: the toggle cluster is portaled to the window's corner).
        .pl(left_pad)
        .pr(right_pad)
        .frame_motion(look.m.sidebar())
        .window_drag()
        .child(middle);
    if let Some(pill) = h.top_bar_update_pill() {
        bar = bar.child(update_pill_button::<H>(&pill, look));
    }
    // The `Open` control rides after the title, with its own divider; absent (divider and all)
    // until there is a folder and an editor to open it in.
    let editors = h.top_bar_editors();
    let editors_group = crate::top_bar_presence::open_in_editor_with_motion::<H>(
        &editors,
        |s: &mut H, tx| ChatTopBarHost::open_preferred_editor(s, tx),
        |s: &mut H, tx| ChatTopBarHost::open_editor_menu(s, tx),
        &look.m,
        p,
        &look.t,
    );
    if let Some(tools) = &tools {
        bar = bar.child(workspace_tool_buttons(
            h,
            data.chat_id.as_deref(),
            tools,
            compact_tools,
            tight,
            editors_group,
            look,
        ));
    } else {
        if let Some(leading) = h.top_bar_leading() {
            bar = bar.child(leading);
        }
        if let Some(group) = editors_group {
            bar = bar.child(group);
        }
    }
    bar
}

/// The title menu while open.
pub fn title_menu<H: ShellHost>(h: &H, _cx: &Cx<H>, look: &Look) -> Option<El> {
    if !h.ui().menu_open(&OpenMenu::Title) {
        return None;
    }
    let select: MenuSelect<H> = Rc::new(|s: &mut H, id: &str, tx: &mut Tx| match id {
        "rename" => {
            let data = s.top_bar().clone();
            let chat = data.chat_id.unwrap_or_default();
            crate::dialogs::open_rename(s, &chat, &data.title, true, Some(TITLE_KEY), tx);
        }
        "copy-title" => {
            ChatTopBarHost::copy_title(s, tx);
            tx.return_focus(TITLE_KEY, tx.focus_visible());
        }
        "duplicate" => {
            ChatTopBarHost::duplicate_chat(s, tx);
        }
        _ => {}
    });
    let mut entries = title_menu_entries();
    // `ChatTitleMenu`: Rename…, Duplicate chat, separator, Copy title. A host without duplicate
    // (the v0.1 goldens) keeps the first two-item list.
    if h.can_duplicate_chat() {
        let reason = h.duplicate_disabled_reason();
        let mut item = MenuItem::new("duplicate", "Duplicate chat").icon(&lucide::COPY).disabled(reason.is_some());
        if let Some(reason) = reason {
            item = item.help(reason);
        }
        entries.insert(1, MenuEntry::Item(item));
    }
    Some(shell_menu(h, TITLE_MENU, TITLE_KEY, &h.top_bar().title, entries, None, select, look))
}

/// The workspace chip menu while open.
pub fn workspace_chip_menu<H: ShellHost>(h: &H, _cx: &Cx<H>, look: &Look) -> Option<El> {
    if !h.ui().menu_open(&OpenMenu::WorkspaceChip) {
        return None;
    }
    let chip = h.top_bar().workspace.as_ref()?;
    let folder_path = chip.folder_path.as_ref()?;
    let info = h.workspace_chip_menu_info()?;
    let mut entries = vec![MenuEntry::Label(chip.name.clone()), MenuEntry::Label(folder_path.clone())];
    if let Some(status) = chip.status_line() {
        entries.push(MenuEntry::Label(status));
    }
    entries.push(MenuEntry::Separator);
    if let Some(item) = info.move_chat {
        let (label, glyph) = if item.attach {
            ("Attach to workspace\u{2026}", &lucide::FOLDER_PLUS)
        } else {
            ("Move to workspace\u{2026}", &lucide::ARROW_RIGHT_LEFT)
        };
        entries.push(MenuEntry::Item(MenuItem::new("move-chat", label).icon(glyph).disabled(item.disabled)));
        entries.push(MenuEntry::Separator);
    }
    if chip.access {
        let reveal_label = if look.mac() { "Show in Finder" } else { "Open folder" };
        entries.push(MenuEntry::Item(MenuItem::new("open-folder", reveal_label).icon(&lucide::FOLDER_OPEN)));
        if info.can_open_terminal {
            entries.push(MenuEntry::Item(
                MenuItem::new("open-in-terminal", "Open in terminal").icon(&lucide::SQUARE_TERMINAL),
            ));
        }
        if info.github_url.is_some() {
            entries
                .push(MenuEntry::Item(MenuItem::new("open-on-github", "Open on GitHub").icon(&lucide::EXTERNAL_LINK)));
        }
        entries.push(MenuEntry::Separator);
    }
    entries.push(MenuEntry::Item(MenuItem::new("copy-folder-path", "Copy folder path")));
    let branch = chip
        .is_repo()
        .then(|| chip.git.as_ref().and_then(|g| (!g.detached).then(|| g.branch.clone()).flatten()))
        .flatten();
    if branch.is_some() {
        entries.push(MenuEntry::Item(MenuItem::new("copy-branch-name", "Copy branch name")));
    }
    if info.has_own_settings {
        entries.push(MenuEntry::Separator);
        entries.push(MenuEntry::Item(
            MenuItem::new("workspace-settings", "Workspace settings\u{2026}").icon(&lucide::SETTINGS_2),
        ));
    }
    let select: MenuSelect<H> = Rc::new(|s: &mut H, id: &str, tx: &mut Tx| {
        let action = match id {
            "open-folder" => WorkspaceChipAction::OpenFolder,
            "open-in-terminal" => WorkspaceChipAction::OpenInTerminal,
            "open-on-github" => WorkspaceChipAction::OpenOnGitHub,
            "copy-folder-path" => WorkspaceChipAction::CopyFolderPath,
            "copy-branch-name" => WorkspaceChipAction::CopyBranchName,
            "workspace-settings" => WorkspaceChipAction::OpenWorkspaceSettings,
            "move-chat" => WorkspaceChipAction::MoveChat,
            _ => return,
        };
        ChatTopBarHost::workspace_chip_action(s, action, tx);
    });
    Some(shell_menu(h, CHIP_MENU, CHIP_KEY, &format!("Workspace {}", chip.name), entries, None, select, look))
}

/// The "More workspace tools" overflow menu while open.
pub fn workspace_tools_menu<H: ShellHost>(h: &H, _cx: &Cx<H>, look: &Look) -> Option<El> {
    if !h.ui().menu_open(&OpenMenu::WorkspaceTools) {
        return None;
    }
    let tools = h.top_bar_tools()?;
    if !tools.has_workspace {
        return None;
    }
    let ui = h.ui();
    let left_pad = if ui.split.state().collapsed {
        crate::look::collapsed_header_inset_with_menu(ui.window_chrome, ui.has_window_menu_button()) + 12.0
    } else {
        28.0
    };
    let right_pad = header_right_pad(h);
    let content_w = header_content_width(h, left_pad, right_pad);
    let compact = content_w < COMPACT_TOOLBAR_CONTENT_WIDTH;
    let mut entries = Vec::new();
    // As `chat_top_bar` measures it: without the `gap-3` that `left_pad` carries here.
    if h.design_header().is_some() && content_w + 12.0 < TIGHT_TOOLBAR_CONTENT_WIDTH {
        let label = if tools.quick_view_open { "Hide Quick View" } else { "Show Quick View" };
        entries.push(MenuEntry::Item(MenuItem::new(QUICK_VIEW_ITEM, label).icon(&QUICK_VIEW_ICON)));
        if tools.has_folder && tools.has_folder_access {
            let label = if tools.terminal_open { "Hide terminal" } else { "Show terminal" };
            entries.push(MenuEntry::Item(MenuItem::new(TERMINAL_ITEM, label).icon(&lucide::SQUARE_TERMINAL)));
        }
        entries.push(MenuEntry::Separator);
    }
    if compact {
        for tab in TOOL_BUTTON_ORDER {
            if tool_available(&tools, tab) {
                entries.push(MenuEntry::Item(MenuItem::new(tab.id(), tab.label()).icon(tool_icon(tab))));
            }
        }
    }
    entries.push(MenuEntry::Item(
        MenuItem::new(TopBarToolTab::Context.id(), TopBarToolTab::Context.label())
            .icon(tool_icon(TopBarToolTab::Context)),
    ));
    if tool_available(&tools, TopBarToolTab::Subagents) {
        entries.push(MenuEntry::Item(
            MenuItem::new(TopBarToolTab::Subagents.id(), TopBarToolTab::Subagents.label())
                .icon(tool_icon(TopBarToolTab::Subagents)),
        ));
    }
    let select: MenuSelect<H> = Rc::new(|s: &mut H, id: &str, tx: &mut Tx| {
        let tab = match id {
            "review" => TopBarToolTab::Review,
            "browser" => TopBarToolTab::Browser,
            "devices" => TopBarToolTab::Devices,
            "files" => TopBarToolTab::Files,
            "context" => TopBarToolTab::Context,
            "subagents" => TopBarToolTab::Subagents,
            QUICK_VIEW_ITEM => return ChatTopBarHost::toggle_quick_view(s, tx),
            TERMINAL_ITEM => return ChatTopBarHost::toggle_terminal(s, tx),
            _ => return,
        };
        ChatTopBarHost::open_workspace_tool_from_menu(s, tab, tx);
    });
    Some(shell_menu(h, TOOLS_MENU_POPUP_KEY, TOOLS_MENU_KEY, "More workspace tools", entries, None, select, look))
}

/// Compact live update pill in the titlebar (`Updating 67%` / `Verifying…` / `Update ready`).
/// Clicking re-opens the persistent update progress toast.
fn update_pill_button<H: ShellHost>(pill: &TopBarUpdatePill, look: &Look) -> El {
    let p = &look.p;
    let status = p.status(aiden_ui::pal::Tone::Accent);
    let bg = if pill.ready { status.surface } else { p.control };
    let fg = if pill.ready { status.ink } else { p.text };
    let glyph = if pill.ready { &lucide::SPARKLES } else { &lucide::DOWNLOAD };
    Button::<H>::new(UPDATE_PILL_KEY, pill.label.clone())
        .variant(Variant::Bar)
        .size(Size::Small)
        .aria_label(pill.label.clone())
        .icon(glyph)
        .padding(10.0)
        .gap(6.0)
        .reduced(look.m.reduced)
        .on_press(|s: &mut H, tx: &mut Tx| ChatTopBarHost::expand_update_pill(s, tx))
        .build(p, &look.t)
        .h(26.0)
        .radius(RADII.pill)
        .fill(bg)
        .color(fg)
        .help(pill.tooltip.clone())
}
