//! `DesignToolbar` (`renderer/design/design-toolbar.tsx`): page menu, select/hand tools,
//! drawing tools, comment/inspect tools, sticky note, and the Add (`+`) menu including
//! `Component cards…` wired to [`ComponentCardPicker`].

use std::rc::Rc;

use aiden_design_core::chat_pages::chats_on_page;
use aiden_design_core::design_app::{DesignAppsSnapshot, DesignAppsTarget, FrameworkId};
use aiden_design_core::schema::DesignCanvas;
use aiden_icons::lucide;
use aiden_keymap::{KeyboardPlatform, pretty_accelerator_for_platform};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::{MenuEntry, MenuHandlers, MenuItem, menu, menu_trigger};
use aiden_ui::{Motion, Pal, Type};
use rune::{El, Tx, col, icon, row};

use super::component_card_picker::{
    ComponentCardPickerHooks, ComponentCardPickerState, ComponentCardPlaceRequest, component_card_picker_view,
};
use super::menu_button::{ButtonMenus, MenuAccess, MenuChoose, menu_button};
use crate::app_actions::app_route_picker::{
    AppRoutePickerState, RoutePickerAction, app_route_picker, snapshot_has_app,
};
use crate::canvas_core::canvas_controls::{glass_group, tool_divider};
use crate::canvas_core::design_canvas_keymap::DESIGN_DRAW_SHORTCUTS;

/// Key of the toolbar container (`role="toolbar"`, `label="Canvas tools"`).
pub const TOOLBAR_KEY: &str = "design-toolbar";
/// Key of the Add (`+`) dropdown trigger button.
pub const TOOLBAR_ADD_KEY: &str = "design-toolbar-add";
/// Key of the Add dropdown menu (`role="menu"`).
pub const TOOLBAR_ADD_MENU_KEY: &str = "design-toolbar-add-menu";
/// Key of the `Component cards…` menu item.
pub const TOOLBAR_COMPONENT_CARDS_ITEM_KEY: &str = "design-toolbar-add-component-cards";
/// Key of the `Page from app…` menu item.
pub const TOOLBAR_APP_ROUTE_ITEM_KEY: &str = "design-toolbar-add-app-route";
/// Key prefix of the `Page from app…` dialog.
pub const TOOLBAR_ROUTE_PICKER_PREFIX: &str = "design-route-picker";
/// Key of the `Styles frame` menu item.
pub const TOOLBAR_STYLES_ITEM_KEY: &str = "add-styles-frame";
/// Key of the Note button.
pub const TOOLBAR_NOTE_KEY: &str = "design-toolbar-note";

/// Key of the Shapes menu button.
pub const TOOLBAR_SHAPES_KEY: &str = "design-toolbar-shapes";
/// Key of the Draw menu button.
pub const TOOLBAR_DRAW_KEY: &str = "design-toolbar-draw";

pub use crate::canvas_core::canvas_keymap::CanvasTool;
pub use crate::canvas_core::design_canvas_keymap::DesignDrawTool;

/// Items added from the toolbar Add menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesignAddKind {
    Note,
    Group,
    File,
    Image,
    /// `Add ▸ Styles frame` (S235): places with one app, opens the app submenu with several.
    Styles,
}

/// Whether `snapshot` contains a supported React component board app (Vite, TanStack Router,
/// React Router, Remix, TanStack Start, Next.js, or mock).
#[must_use]
pub fn has_component_board_app(snapshot: Option<&DesignAppsSnapshot>) -> bool {
    let Some(snap) = snapshot else {
        return false;
    };
    if snap.target == DesignAppsTarget::Unavailable {
        return false;
    }
    let is_supported = |fw: Option<FrameworkId>| {
        matches!(
            fw,
            Some(
                FrameworkId::Vite
                    | FrameworkId::TanstackRouter
                    | FrameworkId::ReactRouter
                    | FrameworkId::Remix
                    | FrameworkId::TanstackStart
                    | FrameworkId::Next
            )
        )
    };
    for app in &snap.apps {
        if app.mock == Some(true) || is_supported(app.framework) {
            return true;
        }
    }
    for candidate in &snap.candidates {
        if candidate.mock == Some(true) || is_supported(candidate.framework) {
            return true;
        }
    }
    false
}

/// Chat count label shown beside a page in the page picker (`pageChatsLabel`).
#[must_use]
pub fn page_chats_label(doc: &DesignCanvas, page_id: &str, chat_id: &str) -> Option<String> {
    let chats = chats_on_page(doc, page_id, None);
    let mine = chats.iter().any(|id| id == chat_id);
    let others = chats.len().saturating_sub(usize::from(mine));
    if mine {
        Some(if others > 0 { format!("This chat · {others} more") } else { "This chat".to_owned() })
    } else if others == 0 {
        None
    } else if others == 1 {
        Some("1 chat".to_owned())
    } else {
        Some(format!("{others} chats"))
    }
}

/// State owned by the host for [`design_toolbar_view`].
#[derive(Debug, Clone)]
pub struct DesignToolbarState {
    pub doc: DesignCanvas,
    pub chat_id: String,
    pub page_id: String,
    pub design_live: bool,
    pub snapshot: Option<DesignAppsSnapshot>,
    pub tool: CanvasTool,
    pub draw_tool: Option<DesignDrawTool>,
    pub commenting: bool,
    pub inspecting: bool,
    pub can_add_files: bool,
    pub has_component_cards_source: bool,
    /// Apps a Styles frame can be placed for; `None` leaves the item out.
    pub styles_apps: Option<usize>,
    pub add_menu_open: bool,
    /// The highlighted row of the open Add menu.
    pub add_highlighted: Option<usize>,
    /// The Shapes and Draw menus.
    pub menus: ButtonMenus,
    /// The tool each menu's button shows: the one last picked from it.
    pub last_shape: DesignDrawTool,
    pub last_draw: DesignDrawTool,
    pub picker: ComponentCardPickerState,
    /// Add ▸ Page from app… dialog.
    pub route_picker: AppRoutePickerState,
    /// Optional unrelated launch consent button present on the page (UI m1-R2).
    pub show_unrelated_launch_consent: bool,
}

impl DesignToolbarState {
    #[must_use]
    pub fn new(doc: DesignCanvas, chat_id: impl Into<String>, design_live: bool) -> Self {
        let page_id = doc.pages.first().map_or_else(|| "page-1".to_owned(), |p| p.id.clone());
        Self {
            doc,
            chat_id: chat_id.into(),
            page_id,
            design_live,
            snapshot: None,
            tool: CanvasTool::Select,
            draw_tool: None,
            commenting: false,
            inspecting: false,
            can_add_files: true,
            has_component_cards_source: true,
            styles_apps: None,
            add_menu_open: false,
            add_highlighted: None,
            menus: ButtonMenus::default(),
            last_shape: DesignDrawTool::Rect,
            last_draw: DesignDrawTool::Pencil,
            picker: ComponentCardPickerState::default(),
            route_picker: AppRoutePickerState::new(),
            show_unrelated_launch_consent: false,
        }
    }

    /// Records the drawing tool in use. One picked by its key counts as picked from its menu too.
    pub fn set_draw_tool(&mut self, tool: Option<DesignDrawTool>) {
        self.draw_tool = tool;
        if let Some(tool) = tool {
            if SHAPE_TOOLS.contains(&tool) {
                self.last_shape = tool;
            } else if LINE_TOOLS.contains(&tool) {
                self.last_draw = tool;
            }
        }
    }

    /// Whether `Component cards…` is enabled given the current workspace snapshot.
    #[must_use]
    pub fn has_board_app(&self) -> bool {
        has_component_board_app(self.snapshot.as_ref())
    }
}

/// A tool picked from the toolbar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesignToolChoice {
    Canvas(CanvasTool),
    Draw(DesignDrawTool),
}

const SHAPE_TOOLS: [DesignDrawTool; 4] =
    [DesignDrawTool::Rect, DesignDrawTool::Oval, DesignDrawTool::Arrow, DesignDrawTool::Line];
const LINE_TOOLS: [DesignDrawTool; 2] = [DesignDrawTool::Pencil, DesignDrawTool::Pen];

fn draw_tool_look(tool: DesignDrawTool) -> (&'static str, &'static rune::Icon) {
    match tool {
        DesignDrawTool::Text => ("Text", &lucide::TYPE),
        DesignDrawTool::Frame => ("Frame", &lucide::FRAME),
        DesignDrawTool::Rect => ("Rectangle", &lucide::SQUARE),
        DesignDrawTool::Oval => ("Oval", &lucide::CIRCLE),
        DesignDrawTool::Arrow => ("Arrow", &lucide::MOVE_UP_RIGHT),
        DesignDrawTool::Line => ("Line", &lucide::MINUS),
        DesignDrawTool::Pencil => ("Pencil", &lucide::PENCIL),
        DesignDrawTool::Pen => ("Pen", &lucide::PEN_TOOL),
    }
}

fn draw_tool_shortcut(tool: DesignDrawTool) -> String {
    let keys = DESIGN_DRAW_SHORTCUTS.iter().find(|(entry, _)| *entry == tool).map(|(_, keys)| *keys);
    let platform = if cfg!(target_os = "macos") { KeyboardPlatform::Darwin } else { KeyboardPlatform::Linux };
    pretty_accelerator_for_platform(keys, platform)
}

/// A drawing tool with a button of its own.
fn draw_tool_button<S: 'static>(
    tool: DesignDrawTool,
    current: Option<DesignDrawTool>,
    on_tool: fn(&mut S, DesignToolChoice, &mut Tx),
    p: &Pal,
    t: &Type,
) -> El {
    let (label, glyph) = draw_tool_look(tool);
    Button::<S>::new(format!("design-toolbar-{}", label.to_lowercase()), label)
        .variant(Variant::Bar)
        .size(Size::Small)
        .icon(glyph)
        .icon_only()
        .pressed(current == Some(tool))
        .on_press(move |s: &mut S, tx: &mut Tx| on_tool(s, DesignToolChoice::Draw(tool), tx))
        .build(p, t)
        .help(format!("{label} ({})", draw_tool_shortcut(tool)))
}

/// Drawing tools behind one button, which shows the last one picked and reads as pressed while any
/// of them is in use.
#[allow(clippy::too_many_arguments, reason = "explicit hooks and theme tokens")]
fn draw_tool_menu<S: 'static>(
    key: &'static str,
    label: &'static str,
    tools: &[DesignDrawTool],
    last: DesignDrawTool,
    st: &DesignToolbarState,
    state_mut: fn(&mut S) -> &mut DesignToolbarState,
    on_tool: fn(&mut S, DesignToolChoice, &mut Tx),
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let active = st.draw_tool.filter(|tool| tools.contains(tool));
    let (shown, glyph) = draw_tool_look(active.unwrap_or(last));
    let spoken = if active.is_some() { format!("{label}: {shown}") } else { label.to_owned() };
    let trigger = Button::<S>::new(key, spoken)
        .variant(Variant::Bar)
        .size(Size::Small)
        .padding(6.0)
        .content(
            row()
                .items_center()
                .gap(2.0)
                .child(icon(glyph, 16.0).color(if active.is_some() { p.text } else { p.toolbar_icon }))
                .child(icon(&lucide::CHEVRON_DOWN, 12.0).color(p.text2)),
        )
        .pressed(active.is_some())
        .expanded(st.menus.is_open(key))
        .on_press(move |s: &mut S, _| state_mut(s).menus.toggle(key))
        .build(p, t)
        .help(label.to_owned());
    let entries = tools
        .iter()
        .map(|tool| {
            let (name, glyph) = draw_tool_look(*tool);
            MenuEntry::Item(MenuItem::new(name, name).icon(glyph).detail(draw_tool_shortcut(*tool)))
        })
        .collect();
    let offered = tools.to_vec();
    let choose: MenuChoose<S> = Rc::new(move |s: &mut S, picked: &str, tx: &mut Tx| {
        if let Some(tool) = offered.iter().find(|tool| draw_tool_look(**tool).0 == picked) {
            on_tool(s, DesignToolChoice::Draw(*tool), tx);
        }
    });
    let menus: MenuAccess<S> = Rc::new(move |s| &mut state_mut(s).menus);
    menu_button(key, trigger, label, entries, &st.menus, menus, choose, m, p, t)
}

/// The rows of the Add menu. A row that needs an app of the workspace says so while there is none.
fn add_menu_entries(st: &DesignToolbarState, routes: bool) -> Vec<MenuEntry> {
    const NO_APP: &str = "No web app in this workspace";
    const NO_BOARD_APP: &str = "No Vite or Next.js React app in this workspace";
    let mut entries = vec![
        MenuEntry::Item(MenuItem::new("group", "Group").keyed("design-toolbar-add-group")),
        MenuEntry::Item(MenuItem::new("file", "File…").keyed("design-toolbar-add-file").disabled(!st.can_add_files)),
        MenuEntry::Item(MenuItem::new("image", "Image…").keyed("design-toolbar-add-image").disabled(!st.can_add_files)),
    ];
    if routes {
        let mut item = MenuItem::new("route", "Page from app…").keyed(TOOLBAR_APP_ROUTE_ITEM_KEY);
        if !snapshot_has_app(st.snapshot.as_ref()) {
            item = item.spoken(format!("Page from app… {NO_APP}")).sublabel(NO_APP).disabled(true);
        }
        entries.push(MenuEntry::Item(item));
    }
    if st.design_live && st.has_component_cards_source {
        let mut item = MenuItem::new("components", "Component cards…").keyed(TOOLBAR_COMPONENT_CARDS_ITEM_KEY);
        if !st.has_board_app() {
            // 6a/6b (n6): off, and still in reach of the keyboard, so the reason can be heard.
            item = item.spoken(format!("Component cards… {NO_BOARD_APP}")).sublabel(NO_BOARD_APP).off_but_reachable();
        }
        entries.push(MenuEntry::Item(item));
    }
    if let Some(apps) = st.styles_apps.filter(|_| st.design_live) {
        let item = MenuItem::new("styles", "Styles frame").keyed(TOOLBAR_STYLES_ITEM_KEY);
        entries.push(match apps {
            0 => MenuEntry::Item(item.spoken(format!("Styles frame {NO_APP}")).sublabel(NO_APP).disabled(true)),
            1 => MenuEntry::Item(item),
            _ => MenuEntry::Sub { item, open: false },
        });
    }
    entries
}

/// Host callbacks for [`design_toolbar_view`].
pub struct DesignToolbarHooks<S> {
    pub state: fn(&S) -> &DesignToolbarState,
    pub state_mut: fn(&mut S) -> &mut DesignToolbarState,
    pub on_add: fn(&mut S, DesignAddKind),
    pub on_open_component_picker: fn(&mut S, &mut Tx),
    pub on_place_component_card: fn(&mut S, ComponentCardPlaceRequest, &mut Tx),
    pub on_switch_component_app: fn(&mut S, String, &mut Tx),
    pub on_ask_aiden_components: fn(&mut S, String, &mut Tx),
    /// Optional Inspect tool toggle handler (shown when `design_live` is true).
    pub on_inspect: Option<fn(&mut S, &mut Tx)>,
    /// Picks a tool. Without it only Select and Hand show, and they set the state directly.
    pub on_tool: Option<fn(&mut S, DesignToolChoice, &mut Tx)>,
    /// Optional route source (`appRoutes`): `Page from app…` shows when live apps are on and it is given.
    pub on_route_picker: Option<fn(&mut S, RoutePickerAction, &mut Tx)>,
}

/// Buttons the canvas gives the toolbar, at main's places in it.
#[derive(Default)]
pub struct DesignToolbarSlots {
    /// The page picker's trigger, first.
    pub page: Option<El>,
    /// Comment, before Inspect.
    pub comment: Option<El>,
    /// All comments, after Inspect.
    pub all_comments: Option<El>,
}

/// Build the Rune `El` for `DesignToolbar` and its Add dropdown + ComponentCardPicker dialog.
pub fn design_toolbar_view<S: 'static>(
    host: &S,
    hooks: DesignToolbarHooks<S>,
    viewport: (f32, f32),
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    design_toolbar_view_with(host, hooks, DesignToolbarSlots::default(), viewport, m, p, t)
}

/// [`design_toolbar_view`] with the canvas's own buttons in it.
#[allow(clippy::too_many_arguments, reason = "explicit hooks, slots and theme tokens")]
pub fn design_toolbar_view_with<S: 'static>(
    host: &S,
    hooks: DesignToolbarHooks<S>,
    slots: DesignToolbarSlots,
    viewport: (f32, f32),
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let st = (hooks.state)(host);
    let state_mut = hooks.state_mut;
    let on_add = hooks.on_add;
    let on_open_picker = hooks.on_open_component_picker;

    let on_tool = hooks.on_tool;
    let pick_canvas_tool = move |s: &mut S, tool: CanvasTool, tx: &mut Tx| match on_tool {
        Some(on_tool) => on_tool(s, DesignToolChoice::Canvas(tool), tx),
        None => state_mut(s).tool = tool,
    };

    let select_on = st.tool == CanvasTool::Select && !st.commenting && !st.inspecting && st.draw_tool.is_none();
    let hand_on = st.tool == CanvasTool::Hand && !st.commenting && !st.inspecting && st.draw_tool.is_none();

    let select_btn = Button::<S>::new("design-toolbar-select", "Select")
        .variant(Variant::Bar)
        .size(Size::Small)
        .icon(&lucide::MOUSE_POINTER_2)
        .icon_only()
        .pressed(select_on)
        .on_press(move |s: &mut S, tx: &mut Tx| pick_canvas_tool(s, CanvasTool::Select, tx))
        .build(p, t)
        .help("Select (V)");

    let hand_btn = Button::<S>::new("design-toolbar-hand", "Hand")
        .variant(Variant::Bar)
        .size(Size::Small)
        .icon(&lucide::HAND)
        .icon_only()
        .pressed(hand_on)
        .on_press(move |s: &mut S, tx: &mut Tx| pick_canvas_tool(s, CanvasTool::Hand, tx))
        .build(p, t)
        .help("Hand (H)");

    let note_btn = Button::<S>::new(TOOLBAR_NOTE_KEY, "Note")
        .variant(Variant::Bar)
        .size(Size::Small)
        .icon(&lucide::STICKY_NOTE)
        .icon_only()
        .on_press(move |s: &mut S, _| on_add(s, DesignAddKind::Note))
        .build(p, t)
        .help("Note (N)");

    let add_btn = menu_trigger(
        Button::<S>::new(TOOLBAR_ADD_KEY, "Add")
            .variant(Variant::Bar)
            .size(Size::Small)
            .icon(&lucide::PLUS)
            .icon_only()
            .expanded(st.add_menu_open)
            .on_press(move |s: &mut S, _| {
                let tb = state_mut(s);
                tb.add_menu_open = !tb.add_menu_open;
                tb.add_highlighted = None;
            })
            .build(p, t)
            .help("Add"),
        st.add_menu_open,
    );

    // `max-w-full flex-wrap`: a narrow canvas gets the tools in rows, not cut off.
    let mut toolbar = glass_group(p).key(TOOLBAR_KEY).role("toolbar").label("Canvas tools").w_full().flex_wrap();
    if let Some(page) = slots.page {
        toolbar = toolbar.child(page).child(tool_divider(p));
    }
    toolbar = toolbar.child(select_btn).child(hand_btn);

    if let Some(on_tool) = on_tool {
        toolbar = toolbar
            .child(tool_divider(p))
            .child(draw_tool_button(DesignDrawTool::Text, st.draw_tool, on_tool, p, t))
            .child(draw_tool_button(DesignDrawTool::Frame, st.draw_tool, on_tool, p, t))
            .child(draw_tool_menu(
                TOOLBAR_SHAPES_KEY,
                "Shapes",
                &SHAPE_TOOLS,
                st.last_shape,
                st,
                state_mut,
                on_tool,
                m,
                p,
                t,
            ))
            .child(draw_tool_menu(
                TOOLBAR_DRAW_KEY,
                "Draw",
                &LINE_TOOLS,
                st.last_draw,
                st,
                state_mut,
                on_tool,
                m,
                p,
                t,
            ));
    }

    let inspect = hooks.on_inspect.filter(|_| st.design_live);
    if slots.comment.is_some() || inspect.is_some() || slots.all_comments.is_some() {
        toolbar = toolbar.child(tool_divider(p));
    }
    if let Some(comment) = slots.comment {
        toolbar = toolbar.child(comment);
    }
    if let Some(on_inspect) = inspect {
        let inspect_btn = Button::<S>::new(crate::inspect::TOOLBAR_INSPECT_KEY, "Inspect")
            .variant(Variant::Bar)
            .size(Size::Small)
            .icon(&lucide::SCAN_SEARCH)
            .icon_only()
            .pressed(st.inspecting)
            .on_press(move |s: &mut S, tx: &mut Tx| on_inspect(s, tx))
            .build(p, t)
            .help("Inspect (X)");
        toolbar = toolbar.child(inspect_btn);
    }

    if let Some(all_comments) = slots.all_comments {
        toolbar = toolbar.child(all_comments);
    }
    let toolbar = toolbar.child(tool_divider(p)).child(note_btn).child(add_btn);

    let mut root = col().key("design-toolbar-root").w_full().min_w(0.0).gap(8.0);

    if st.show_unrelated_launch_consent {
        root = root.child(
            row().key("design-app-launch-consent-card").child(
                Button::<S>::new("design-app-launch-not-now", "Launch Not now")
                    .variant(Variant::Muted)
                    .size(Size::Small)
                    .build(p, t),
            ),
        );
    }

    root = root.child(toolbar);

    if st.add_menu_open {
        let routes = hooks.on_route_picker.filter(|_| st.design_live);
        let entries = add_menu_entries(st, routes.is_some());
        let choose = move |s: &mut S, picked: &str, tx: &mut Tx| {
            state_mut(s).add_menu_open = false;
            match picked {
                "group" => on_add(s, DesignAddKind::Group),
                "file" => on_add(s, DesignAddKind::File),
                "image" => on_add(s, DesignAddKind::Image),
                "styles" => on_add(s, DesignAddKind::Styles),
                "components" => on_open_picker(s, tx),
                "route" => {
                    if let Some(on_route) = routes {
                        let seq = state_mut(s).route_picker.open(Some(TOOLBAR_ADD_KEY));
                        on_route(s, RoutePickerAction::Load { seq, app_root: None }, tx);
                    }
                }
                _ => {}
            }
        };
        root = root.child(
            menu(
                TOOLBAR_ADD_MENU_KEY,
                TOOLBAR_ADD_KEY,
                &entries,
                st.add_highlighted,
                MenuHandlers {
                    select: Rc::new(choose),
                    highlight: Rc::new(move |s: &mut S, row| state_mut(s).add_highlighted = row),
                    dismiss: Box::new(move |s: &mut S, _: &mut Tx| state_mut(s).add_menu_open = false),
                },
                m,
                p,
                t,
            )
            .label("Add"),
        );
    }

    if st.design_live
        && let Some(on_route) = hooks.on_route_picker
        && let Some(dialog) = app_route_picker(
            TOOLBAR_ROUTE_PICKER_PREFIX,
            viewport,
            &st.route_picker,
            move |s: &mut S| &mut state_mut(s).route_picker,
            on_route,
            m,
            p,
            t,
        )
    {
        root = root.child(dialog);
    }

    if st.design_live && st.has_component_cards_source && st.picker.open {
        let state_fn = hooks.state;
        let sm_fn = hooks.state_mut;
        let place_fn = hooks.on_place_component_card;
        let switch_fn = hooks.on_switch_component_app;
        let ask_fn = hooks.on_ask_aiden_components;
        // Explicit closure via Cancel / Escape returns focus directly to the Add trigger button (UI m1-R2).
        let picker_el = component_card_picker_view(
            host,
            ComponentCardPickerHooks {
                state: Rc::new(move |s: &S| &state_fn(s).picker),
                state_mut: Rc::new(move |s: &mut S| &mut sm_fn(s).picker),
                on_close: Rc::new(move |s: &mut S, tx: &mut Tx| {
                    sm_fn(s).picker.close();
                    tx.focus(TOOLBAR_ADD_KEY, tx.focus_visible());
                }),
                on_place: Rc::new(move |s: &mut S, req, tx| place_fn(s, req, tx)),
                on_switch_app: Rc::new(move |s: &mut S, root, tx| switch_fn(s, root, tx)),
                on_ask_aiden: Rc::new(move |s: &mut S, root, tx| ask_fn(s, root, tx)),
            },
            viewport,
            m,
            p,
            t,
        );
        root = root.child(picker_el);
    }

    root
}
