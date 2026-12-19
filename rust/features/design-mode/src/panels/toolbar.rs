//! `DesignToolbar` (`renderer/design/design-toolbar.tsx`): page menu, select/hand tools,
//! drawing tools, comment/inspect tools, sticky note, and the Add (`+`) menu including
//! `Component cards…` wired to [`ComponentCardPicker`].

use std::rc::Rc;

use aiden_design_core::chat_pages::chats_on_page;
use aiden_design_core::design_app::{DesignAppsSnapshot, DesignAppsTarget, FrameworkId};
use aiden_design_core::schema::DesignCanvas;
use aiden_icons::lucide;
use aiden_keymap::{KeyboardPlatform, pretty_accelerator_for_platform};
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::{MenuEntry, MenuItem, menu_trigger};
use aiden_ui::focus::FocusExt;
use aiden_ui::{Motion, Pal, Type};
use rune::{El, HasPopup, Tx, col, el, row, text};

use super::component_card_picker::{
    ComponentCardPickerHooks, ComponentCardPickerState, ComponentCardPlaceRequest, component_card_picker_view,
};
use super::menu_button::{ButtonMenus, MenuAccess, MenuChoose, menu_button};
use crate::app_actions::app_route_picker::{
    AppRoutePickerState, RoutePickerAction, app_route_picker, snapshot_has_app,
};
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
        .icon(glyph)
        .icon_only()
        .trailing_icon(&lucide::CHEVRON_DOWN)
        .pressed(active.is_some())
        .on_press(move |s: &mut S, _| state_mut(s).menus.toggle(key))
        .build(p, t);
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

/// Build the Rune `El` for `DesignToolbar` and its Add dropdown + ComponentCardPicker dialog.
pub fn design_toolbar_view<S: 'static>(
    host: &S,
    hooks: DesignToolbarHooks<S>,
    viewport: (f32, f32),
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let st = (hooks.state)(host);
    let state_mut = hooks.state_mut;
    let on_add = hooks.on_add;
    let on_open_picker = hooks.on_open_component_picker;
    let has_board_app = st.has_board_app();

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
        .build(p, t);

    let hand_btn = Button::<S>::new("design-toolbar-hand", "Hand")
        .variant(Variant::Bar)
        .size(Size::Small)
        .icon(&lucide::HAND)
        .icon_only()
        .pressed(hand_on)
        .on_press(move |s: &mut S, tx: &mut Tx| pick_canvas_tool(s, CanvasTool::Hand, tx))
        .build(p, t);

    let note_btn = Button::<S>::new(TOOLBAR_NOTE_KEY, "Note")
        .variant(Variant::Bar)
        .size(Size::Small)
        .icon(&lucide::STICKY_NOTE)
        .icon_only()
        .on_press(move |s: &mut S, _| on_add(s, DesignAddKind::Note))
        .build(p, t);

    let add_btn = menu_trigger(
        Button::<S>::new(TOOLBAR_ADD_KEY, "Add")
            .variant(Variant::Bar)
            .size(Size::Small)
            .icon(&lucide::PLUS)
            .icon_only()
            .on_press(move |s: &mut S, _| {
                let tb = state_mut(s);
                tb.add_menu_open = !tb.add_menu_open;
            })
            .build(p, t),
        st.add_menu_open,
    );

    let mut toolbar = row()
        .key(TOOLBAR_KEY)
        .role("toolbar")
        .label("Canvas tools")
        .items_center()
        .gap(2.0)
        .padding(4.0)
        .radius(RADII.button)
        .fill(p.glass)
        .child(select_btn)
        .child(hand_btn);

    if let Some(on_tool) = on_tool {
        toolbar = toolbar
            .child(el().w(1.0).h(16.0).mx(4.0).fill(p.separator).a11y_hidden())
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

    if st.design_live
        && let Some(on_inspect) = hooks.on_inspect
    {
        let inspect_btn = Button::<S>::new(crate::inspect::TOOLBAR_INSPECT_KEY, "Inspect")
            .variant(Variant::Bar)
            .size(Size::Small)
            .icon(&lucide::SCAN_SEARCH)
            .icon_only()
            .pressed(st.inspecting)
            .on_press(move |s: &mut S, tx: &mut Tx| on_inspect(s, tx))
            .build(p, t);
        toolbar = toolbar.child(inspect_btn);
    }

    let toolbar =
        toolbar.child(el().w(1.0).h(16.0).mx(4.0).fill(p.separator).a11y_hidden()).child(note_btn).child(add_btn);

    let mut root = col().key("design-toolbar-root").w_full().h_full().gap(8.0);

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
        let mut menu_box = col()
            .key(TOOLBAR_ADD_MENU_KEY)
            .role("menu")
            .label("Add")
            .min_w(220.0)
            .padding(4.0)
            .gap(2.0)
            .radius(RADII.popover)
            .fill(p.popover);

        let group_item = row()
            .key("design-toolbar-add-group")
            .role("menuitem")
            .label("Group")
            .focusable(true)
            .min_h(28.0)
            .px(8.0)
            .py(4.0)
            .radius(RADII.menu)
            .hover_fill(p.list_hover)
            .focus_default(p)
            .on_press(move |s: &mut S| {
                state_mut(s).add_menu_open = false;
                on_add(s, DesignAddKind::Group);
            })
            .child(text("Group").font(t.regular).color(p.text));
        menu_box = menu_box.child(group_item);

        let file_disabled = !st.can_add_files;
        let mut file_item = row()
            .key("design-toolbar-add-file")
            .role("menuitem")
            .label("File…")
            .min_h(28.0)
            .px(8.0)
            .py(4.0)
            .radius(RADII.menu)
            .child(text("File…").font(t.regular).color(p.text));
        if file_disabled {
            file_item = file_item.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY);
        } else {
            file_item = file_item.focusable(true).hover_fill(p.list_hover).on_press(move |s: &mut S| {
                state_mut(s).add_menu_open = false;
                on_add(s, DesignAddKind::File);
            });
        }
        menu_box = menu_box.child(file_item);

        let mut image_item = row()
            .key("design-toolbar-add-image")
            .role("menuitem")
            .label("Image…")
            .min_h(28.0)
            .px(8.0)
            .py(4.0)
            .radius(RADII.menu)
            .child(text("Image…").font(t.regular).color(p.text));
        if file_disabled {
            image_item = image_item.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY);
        } else {
            image_item = image_item.focusable(true).hover_fill(p.list_hover).on_press(move |s: &mut S| {
                state_mut(s).add_menu_open = false;
                on_add(s, DesignAddKind::Image);
            });
        }
        menu_box = menu_box.child(image_item);

        if st.design_live
            && let Some(on_route) = hooks.on_route_picker
        {
            let has_app = snapshot_has_app(st.snapshot.as_ref());
            let reason = "No web app in this workspace";
            let mut content = col().child(text("Page from app…").font(t.regular).color(p.text));
            if !has_app {
                content = content.child(text(reason).font(t.small).color(p.text3));
            }
            let mut route_item = col()
                .key(TOOLBAR_APP_ROUTE_ITEM_KEY)
                .role("menuitem")
                .label(if has_app { "Page from app…".to_owned() } else { format!("Page from app… {reason}") })
                .has_popup(HasPopup::Dialog)
                .min_h(28.0)
                .px(8.0)
                .py(4.0)
                .radius(RADII.menu)
                .child(content);
            if has_app {
                route_item = route_item.focusable(true).hover_fill(p.list_hover).focus_default(p).on_press_tx(
                    move |s: &mut S, tx: &mut Tx| {
                        let tb = state_mut(s);
                        tb.add_menu_open = false;
                        let seq = tb.route_picker.open(Some(TOOLBAR_ADD_KEY));
                        on_route(s, RoutePickerAction::Load { seq, app_root: None }, tx);
                    },
                );
            } else {
                route_item = route_item.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY);
            }
            menu_box = menu_box.child(route_item);
        }

        if st.design_live && st.has_component_cards_source {
            // 6a/6b (n6): when no Vite or Next.js React app, keep item keyboard-focusable
            // with `aria-disabled="true"` (disabled state) and reason sublabel, no-op on click.
            let item_label = if has_board_app {
                "Component cards…".to_owned()
            } else {
                "Component cards… No Vite or Next.js React app in this workspace".to_owned()
            };
            let mut item_content = col().child(text("Component cards…").font(t.regular).color(p.text));
            if !has_board_app {
                item_content = item_content
                    .child(text("No Vite or Next.js React app in this workspace").font(t.small).color(p.text3));
            }
            let mut comp_item = col()
                .key(TOOLBAR_COMPONENT_CARDS_ITEM_KEY)
                .role("menuitem")
                .label(item_label)
                .has_popup(HasPopup::Dialog)
                .focusable(true)
                .min_h(28.0)
                .px(8.0)
                .py(4.0)
                .radius(RADII.menu)
                .hover_fill(p.list_hover)
                .focus_default(p)
                .child(item_content);
            if !has_board_app {
                comp_item = comp_item.disabled(true).opacity(0.5);
            } else {
                comp_item = comp_item.on_press_tx(move |s: &mut S, tx: &mut Tx| {
                    state_mut(s).add_menu_open = false;
                    on_open_picker(s, tx);
                });
            }
            menu_box = menu_box.child(comp_item);
        }

        if st.design_live
            && let Some(apps) = st.styles_apps
        {
            let mut styles_item = col()
                .key(TOOLBAR_STYLES_ITEM_KEY)
                .role("menuitem")
                .focusable(true)
                .min_h(28.0)
                .px(8.0)
                .py(4.0)
                .radius(RADII.menu)
                .hover_fill(p.list_hover)
                .focus_default(p)
                .child(text("Styles frame").font(t.regular).color(p.text));
            if apps == 0 {
                styles_item = styles_item
                    .label("Styles frame No web app in this workspace")
                    .child(text("No web app in this workspace").font(t.small).color(p.text3))
                    .disabled(true)
                    .opacity(aiden_ui::components::DISABLED_OPACITY);
            } else {
                styles_item = styles_item.label("Styles frame").on_press(move |s: &mut S| {
                    state_mut(s).add_menu_open = false;
                    on_add(s, DesignAddKind::Styles);
                });
                if apps > 1 {
                    styles_item = styles_item.has_popup(HasPopup::Menu);
                }
            }
            menu_box = menu_box.child(styles_item);
        }

        root = root.child(menu_box);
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
                    tx.focus(TOOLBAR_ADD_KEY, true);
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
