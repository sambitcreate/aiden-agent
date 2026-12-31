//! The right-hand workbench (`renderer/components/workbench-panel.tsx`): a tab strip over views,
//! pinned beside the content when there is room and floating over it when there is not. The caller
//! owns the tabs, the views and the preferred width.

use std::rc::Rc;

use aiden_icons::{Icon, lucide};
use aiden_shell_core::environment_layout::{
    PanelWidthBounds, resolve_environment_panel_layout, resolve_environment_panel_resize_bounds, stored_workbench_width,
};
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::{MenuEntry, MenuHandlers, MenuItem, menu};
use aiden_ui::components::shell::divider_line;
use aiden_ui::components::{DISABLED_OPACITY, SelectHandler};
use aiden_ui::focus::{FocusExt, RING_REACH};
use aiden_ui::shape::ShapeExt;
use aiden_ui::{Motion, Pal, Type};
use rune::{El, HasPopup, Key, Orientation, Tx, col, el, icon, row, text};

use crate::look::HEADER_BAND;
use crate::resize::{DragLens, PanelSide, ResizeDrag, ResizeEvent, ResizeOptions, resize_divider};

/// How wide the strip's edge fades, and how far a revealed tab stays clear of them.
const TAB_FADE: f32 = 16.0;
/// The floating panel's top edge, below the top bar.
const FLOATING_TOP: f32 = 56.0;
/// The floating panel's right and bottom inset.
pub const FLOATING_EDGE: f32 = 12.0;

/// Preferred width of a workbench and whether it is being dragged (`useWorkbenchWidth`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WorkbenchWidth {
    /// The person's choice; the drawn width is resolved against the container.
    pub preferred: f64,
    pub resizing: bool,
}

impl WorkbenchWidth {
    /// The width saved as `stored`, or the default.
    pub fn restore(stored: Option<&str>, bounds: PanelWidthBounds) -> Self {
        Self { preferred: stored_workbench_width(stored, bounds), resizing: false }
    }

    /// Applies what the divider asks; a settled width comes back as the text to save.
    pub fn apply(&mut self, change: WorkbenchResize) -> Option<String> {
        match change {
            WorkbenchResize::Resizing(on) => {
                self.resizing = on;
                None
            }
            WorkbenchResize::Live(width) => {
                self.preferred = width;
                None
            }
            WorkbenchResize::Commit(width) => {
                self.preferred = width;
                Some(format!("{}", width.round()))
            }
        }
    }
}

/// What the divider asks; widths are already within the bounds the container allows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WorkbenchResize {
    Resizing(bool),
    Live(f64),
    Commit(f64),
}

/// The strip's and the divider's own state.
#[derive(Debug, Clone, Default)]
pub struct WorkbenchUi {
    pub menu_open: bool,
    pub menu_highlighted: Option<usize>,
    pub drag: Option<ResizeDrag>,
}

impl WorkbenchUi {
    /// The Open tabs list goes with its surface: call when that closes or is covered.
    pub fn dismiss_menu(&mut self) {
        self.menu_open = false;
        self.menu_highlighted = None;
    }
}

/// One tab. Several tabs may show the same view (each browser page is its own tab over one view).
pub struct WorkbenchTab {
    /// Unique in the strip.
    pub id: String,
    /// The view this tab shows.
    pub view_id: String,
    pub label: String,
    pub icon: Option<&'static Icon>,
    pub selected: bool,
    /// A fixed tab gets no close button and ignores Delete.
    pub closable: bool,
    /// Tooltip; the label when unset.
    pub title: Option<String>,
    /// F2 and double-click rename it.
    pub renameable: bool,
    /// Replaces the tab while a rename is in progress.
    pub editor: Option<El>,
    /// Wraps the tab button, for example with a context menu.
    pub wrap: Option<Box<dyn FnOnce(El) -> El>>,
    /// Element keys of the tab, its wrapper and its close button, when the caller has its own.
    pub keys: Option<[String; 3]>,
}

impl WorkbenchTab {
    pub fn new(id: &str, view_id: &str, label: &str, selected: bool) -> Self {
        Self {
            id: id.to_owned(),
            view_id: view_id.to_owned(),
            label: label.to_owned(),
            icon: None,
            selected,
            closable: true,
            title: None,
            renameable: false,
            editor: None,
            wrap: None,
            keys: None,
        }
    }

    fn keys(&self, prefix: &str) -> [String; 3] {
        self.keys.clone().unwrap_or_else(|| {
            [
                workbench_tab_key(prefix, &self.id),
                format!("{prefix}-{}-wrap", self.id),
                format!("{prefix}-{}-close", self.id),
            ]
        })
    }
}

/// The key of tab `id` in the strip `prefix`.
pub fn workbench_tab_key(prefix: &str, id: &str) -> String {
    format!("{prefix}-{id}-tab")
}

/// The key of the view `view_id` in the workbench `prefix`.
pub fn workbench_view_key(prefix: &str, view_id: &str) -> String {
    format!("{prefix}-{view_id}-panel")
}

/// Element keys of the strip's own controls.
#[derive(Debug, Clone)]
pub struct StripKeys {
    pub header: String,
    pub tablist: String,
    pub menu_button: String,
    pub menu: String,
    pub new_tab: String,
    pub close: String,
}

impl StripKeys {
    pub fn new(prefix: &str) -> Self {
        let key = |part: &str| format!("{prefix}-{part}");
        Self {
            header: key("strip"),
            tablist: key("tablist"),
            menu_button: key("open-tabs"),
            menu: key("open-tabs-menu"),
            new_tab: key("new-tab"),
            close: key("close"),
        }
    }
}

/// A press on one of the strip's buttons.
pub type PressHandler<S> = Rc<dyn Fn(&mut S, &mut Tx)>;

/// The strip (`WorkbenchTabStripProps`).
pub struct WorkbenchStrip<S> {
    pub tabs: Vec<WorkbenchTab>,
    pub prefix: String,
    pub keys: StripKeys,
    pub label: String,
    /// The panel is busy: its tabs wait, Close panel does not.
    pub busy: bool,
    /// Receives a tab's id.
    pub on_select: SelectHandler<S>,
    pub on_close_tab: SelectHandler<S>,
    pub on_rename: SelectHandler<S>,
    /// The launcher's name and press; without it the strip has no "+".
    pub new_tab: Option<(String, PressHandler<S>)>,
    /// The Open tabs list.
    pub tab_menu: bool,
    pub close_label: String,
    pub close_title: String,
    /// The panel toggle's binding as shown, and as assistive technology reads it.
    pub shortcut: (String, Option<String>),
    pub on_close: PressHandler<S>,
    /// Room for the window's own controls at the trailing edge.
    pub trailing_clearance: f32,
}

/// The look and state a workbench draws with.
pub struct WorkbenchLook<'a, S> {
    /// Reaches the workbench's own state.
    pub ui: fn(&mut S) -> &mut WorkbenchUi,
    /// Reaches its divider drag.
    pub drag: DragLens<S>,
    pub state: &'a WorkbenchUi,
    pub m: &'a Motion,
    pub p: &'a Pal,
    pub t: &'a Type,
}

/// Selects `id` and shows its tab. The caller's own focus request, if any, wins.
fn select<S>(s: &mut S, on_select: &SelectHandler<S>, tablist: &str, (id, keys): &(String, [String; 3]), tx: &mut Tx) {
    tx.focus(keys[0].clone(), false);
    tx.scroll_into_view_in(tablist.to_owned(), keys[1].clone());
    on_select(s, id, tx);
}

/// Shows the selected tab when it, or the number of tabs, changes: however it was opened, and when
/// the strip first shows (the layout effect on `[selectedId, tabs.length]`).
fn keep_in_view(tablist: &str, wrap_key: &str, count: usize) -> El {
    let (list, tab) = (tablist.to_owned(), wrap_key.to_owned());
    // The key names what it follows, so a change is a new element that mounts.
    el().key(format!("{wrap_key}-in-view-{count}"))
        .a11y_hidden()
        .on_mount_any(move |tx: &mut Tx| tx.scroll_into_view_in(list.clone(), tab.clone()))
}

/// `WorkbenchTabStrip`.
pub fn workbench_tab_strip<S: 'static>(strip: WorkbenchStrip<S>, look: &WorkbenchLook<'_, S>) -> El {
    let WorkbenchStrip { tabs, prefix, keys, busy, on_select, on_close_tab, on_rename, .. } = strip;
    let (p, t, m) = (look.p, look.t, look.m);
    let order: Rc<[(String, [String; 3])]> = tabs.iter().map(|tab| (tab.id.clone(), tab.keys(&prefix))).collect();
    let entries: Vec<MenuEntry> = tabs
        .iter()
        .map(|tab| {
            let mut item = MenuItem::new(&tab.id, &tab.label);
            item.disabled = busy;
            MenuEntry::Item(item)
        })
        .collect();

    let mut list = p
        .apply_scroll_edge_fade(
            row()
                .key(keys.tablist.clone())
                .role("tablist")
                .label(strip.label)
                .focus_group()
                .grow(1.0)
                .min_w(0.0)
                .items_center()
                .gap(4.0)
                // `-mx-1 p-1`: room for the focus rings.
                .mx(-RING_REACH)
                .padding(RING_REACH)
                .scroll_x(),
            TAB_FADE,
        )
        .scroll_margin(TAB_FADE);
    for (index, tab) in tabs.into_iter().enumerate() {
        let [key, wrap_key, close_key] = tab.keys(&prefix);
        let (id, closable, renameable) = (tab.id.clone(), tab.closable, tab.renameable);
        let mut button = row()
            .key(key)
            .role("tab")
            .label(tab.label.clone())
            .help(tab.title.unwrap_or_else(|| tab.label.clone()))
            .controls(workbench_view_key(&prefix, &tab.view_id))
            .focus_selected(tab.selected)
            .focusable(!busy)
            .items_center()
            .gap(Size::Small.metrics().2)
            .h(Size::Small.metrics().0)
            .px(Size::Small.metrics().1)
            .button_shape()
            .focus_inset(p);
        if let Some(glyph) = tab.icon {
            button = button.child(icon(glyph, Size::Small.metrics().3).color(p.text).a11y_hidden());
        }
        button = button.child(text(tab.label.clone()).font(t.button).color(p.text).max_w(128.0).truncate());
        if busy {
            button = button.disabled(true).opacity(DISABLED_OPACITY);
        } else {
            let (pressed, tablist, this) = (Rc::clone(&on_select), keys.tablist.clone(), order[index].clone());
            let (moved, removed, renamed) = (Rc::clone(&on_select), Rc::clone(&on_close_tab), Rc::clone(&on_rename));
            let (nav, key_list, key_id) = (Rc::clone(&order), keys.tablist.clone(), id.clone());
            button = button.on_press(move |s: &mut S, tx: &mut Tx| select(s, &pressed, &tablist, &this, tx)).on_key(
                move |s: &mut S, ev, tx| {
                    let next = match ev.key {
                        Key::Delete => {
                            if closable {
                                removed(s, &key_id, tx);
                            }
                            return true;
                        }
                        Key::Function(2) if renameable => {
                            renamed(s, &key_id, tx);
                            return true;
                        }
                        Key::Home => 0,
                        Key::End => nav.len() - 1,
                        Key::Right => (index + 1) % nav.len(),
                        Key::Left => (index + nav.len() - 1) % nav.len(),
                        _ => return false,
                    };
                    select(s, &moved, &key_list, &nav[next], tx);
                    true
                },
            );
            if renameable {
                let (renamed, id) = (Rc::clone(&on_rename), id.clone());
                button = button.on_double_press(move |s: &mut S, tx: &mut Tx| renamed(s, &id, tx));
            }
        }
        let shown = match (tab.editor, tab.wrap) {
            (Some(editor), _) => editor,
            (None, Some(wrap)) => wrap(button),
            (None, None) => button,
        };
        let in_view = tab.selected.then(|| keep_in_view(&keys.tablist, &wrap_key, order.len()));
        let mut wrapper = row().key(wrap_key).items_center().radius(RADII.control).child(shown);
        if tab.selected {
            wrapper = wrapper.fill(p.list_selection);
        }
        wrapper = wrapper.children(in_view);
        if closable {
            let removed = Rc::clone(&on_close_tab);
            wrapper = wrapper.child(
                Button::<S>::new(close_key, format!("Close {} tab", tab.label))
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .icon(&lucide::X)
                    .icon_size(12.0)
                    .icon_only()
                    .reduced(m.reduced)
                    .disabled(busy)
                    .on_press(move |s: &mut S, tx| removed(s, &id, tx))
                    .build(p, t),
            );
        }
        list = list.child(wrapper);
    }
    list = list.child(el().grow(1.0).min_w(0.0).a11y_hidden());

    let bar = |key: &str, label: &str, glyph| {
        Button::<S>::new(key.to_owned(), label.to_owned())
            .variant(Variant::Transparent)
            .size(Size::Small)
            .icon(glyph)
            .icon_only()
            .reduced(m.reduced)
    };
    let mut header = row()
        .key(keys.header)
        .w_full()
        .h(HEADER_BAND)
        .items_center()
        .gap(4.0)
        .pl(8.0)
        .pr(if strip.trailing_clearance > 0.0 { strip.trailing_clearance + 4.0 } else { 8.0 })
        .child(list);
    if let Some((label, open)) = strip.new_tab {
        header = header.child(
            bar(&keys.new_tab, &label, &lucide::PLUS).disabled(busy).on_press(move |s, tx| open(s, tx)).build(p, t),
        );
    }
    if strip.tab_menu {
        let ui = look.ui;
        let open = look.state.menu_open;
        header = header.child(
            bar(&keys.menu_button, "Open tabs", &lucide::LIST)
                .on_press(move |s: &mut S, _| {
                    let state = ui(s);
                    state.menu_open = !state.menu_open;
                    state.menu_highlighted = None;
                })
                .build(p, t)
                .has_popup(HasPopup::Menu)
                .expanded(open)
                .on_key(move |s: &mut S, ev, _| {
                    if ev.key != Key::Down {
                        return false;
                    }
                    ui(s).menu_open = true;
                    true
                }),
        );
        if open {
            let (chosen, nav, tablist) = (Rc::clone(&on_select), Rc::clone(&order), keys.tablist.clone());
            header = header.child(menu::<S>(
                &keys.menu,
                &keys.menu_button,
                &entries,
                look.state.menu_highlighted,
                MenuHandlers {
                    select: Rc::new(move |s: &mut S, id: &str, tx: &mut Tx| {
                        ui(s).dismiss_menu();
                        if let Some(tab) = nav.iter().find(|(tab, _)| tab == id) {
                            select(s, &chosen, &tablist, tab, tx);
                        }
                    }),
                    highlight: Rc::new(move |s: &mut S, index| ui(s).menu_highlighted = index),
                    dismiss: Box::new(move |s: &mut S, _| ui(s).dismiss_menu()),
                },
                m,
                p,
                t,
            ));
        }
    }
    let (shown, read) = strip.shortcut;
    let on_close = strip.on_close;
    let mut close = bar(&keys.close, &strip.close_label, &lucide::PANEL_RIGHT_CLOSE)
        .on_press(move |s: &mut S, tx| on_close(s, tx))
        .build(p, t)
        .help(format!("{} ({shown})", strip.close_title));
    if let Some(read) = read {
        close = close.shortcut_hint(read);
    }
    header.child(close)
}

/// Whether a workbench shows (`data-state`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkbenchState {
    Closed,
    /// Open, behind a surface stacked in front of it.
    Covered,
    Open,
}

/// Applies what the divider asks.
pub type ResizeHandler<S> = Rc<dyn Fn(&mut S, WorkbenchResize)>;

/// The panel (`WorkbenchPanelProps`).
pub struct WorkbenchPanel<S> {
    pub key: String,
    pub resize_key: String,
    pub label: String,
    pub resize_label: String,
    pub state: WorkbenchState,
    /// The person's width and the room there is.
    pub preferred_width: f64,
    pub container_width: f64,
    pub bounds: PanelWidthBounds,
    pub on_resize: ResizeHandler<S>,
    pub strip: WorkbenchStrip<S>,
    /// Shown above the view.
    pub notice: Option<El>,
    /// Floats over the content even where there is room beside it.
    pub floating: bool,
    /// What stands below the content, which the floating sheet leaves free.
    pub floating_above: f32,
    pub view: WorkbenchView,
}

/// The selected tab's view; the others are not built.
pub struct WorkbenchView {
    pub id: String,
    /// Its name, or `None` when what it draws is already the tab panel with
    /// [`workbench_view_key`].
    pub label: Option<String>,
    /// Draws it at the panel's width.
    pub draw: Box<dyn FnOnce(f64) -> El>,
}

/// `WorkbenchPanel`: pinned beside the content, or a sheet over it below the top bar.
pub fn workbench_panel<S: 'static>(panel: WorkbenchPanel<S>, look: &WorkbenchLook<'_, S>) -> El {
    let p = look.p;
    let layout = resolve_environment_panel_layout(panel.preferred_width, panel.container_width, panel.bounds);
    let inline = layout.inline && !panel.floating;
    let bounds = resolve_environment_panel_resize_bounds(panel.container_width, layout.inline, panel.bounds);
    let open = panel.state != WorkbenchState::Closed;

    let mut options = ResizeOptions::new(layout.width as f32, bounds.0 as f32, bounds.1 as f32);
    options.collapsible = true;
    options.disabled = !open;
    let (on_resize, collapse) = (panel.on_resize, Rc::clone(&panel.strip.on_close));
    let divider = workbench_divider(
        &panel.resize_key,
        &panel.resize_label,
        options,
        look.drag,
        Rc::new(move |s: &mut S, event, tx| match event {
            ResizeEvent::Resize(width) => on_resize(s, WorkbenchResize::Live(f64::from(width))),
            ResizeEvent::Commit(width) => on_resize(s, WorkbenchResize::Commit(f64::from(width))),
            ResizeEvent::Resizing(on) => on_resize(s, WorkbenchResize::Resizing(on)),
            ResizeEvent::ToggleCollapse => collapse(s, tx),
        }),
        inline,
        p,
    );

    let WorkbenchView { id, label, draw } = panel.view;
    let drawn = draw(layout.width);
    let view = match label {
        None => drawn,
        Some(label) => col()
            .key(workbench_view_key(&panel.strip.prefix, &id))
            .role("tabpanel")
            .label(label)
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .child(drawn),
    };
    let content = col()
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .child(workbench_tab_strip(panel.strip, look))
        .child(el().h(1.0).w_full().fill(p.separator))
        .children(panel.notice)
        .child(view);

    let mut surface = row()
        .key(panel.key)
        .role("complementary")
        .label(panel.label)
        .description_static(crate::focus_regions::AREA_HINT)
        .w(if open { layout.width as f32 } else { 0.0 });
    surface = workbench_surface::<S>(surface, divider, content, inline, open, panel.floating_above, p);
    if panel.state == WorkbenchState::Open { surface } else { surface.opacity(0.0).inert().a11y_hidden() }
}

/// The divider's hit area (`w-2`).
const DIVIDER_WIDTH: f32 = 8.0;

/// The divider of a panel at the end of the window. Its hit area straddles the panel's edge for
/// the panel's whole height: half lies over the chat, so it still takes a press where a native
/// page covers the panel. It takes no room of the panel's, and a floating panel's line stops where
/// its rounded corners begin. [`workbench_surface`] puts it in place.
pub fn workbench_divider<S: 'static>(
    key: &str,
    label: &str,
    mut options: ResizeOptions,
    drag: DragLens<S>,
    on_event: crate::resize::ResizeHandler<S>,
    inline: bool,
    p: &Pal,
) -> El {
    // The panel is after the divider, so moving the divider toward the start widens it.
    options.panel = PanelSide::End;
    let line = divider_line(Orientation::Vertical, DIVIDER_WIDTH / 2.0, if inline { 0.0 } else { RADII.sheet }, p);
    resize_divider(key, label, options, drag, on_event, line)
        .pin(Some(-DIVIDER_WIDTH / 2.0), Some(0.0), None, Some(0.0))
        .w(DIVIDER_WIDTH)
        .paint_order(1)
}

/// The surface of a panel: the content's full height beside it, or a sheet over it below the top bar
/// that stays clear of the `floating_above` points under it. `surface` is the panel's own empty
/// element, `divider` its [`workbench_divider`] (first, so Tab reaches it before the tabs) and
/// `body` what it holds.
pub fn workbench_surface<S: 'static>(
    surface: El,
    divider: El,
    body: El,
    inline: bool,
    open: bool,
    floating_above: f32,
    p: &Pal,
) -> El {
    let body = body.w_full().h_full().min_h(0.0);
    let surface = surface.child(divider);
    if inline {
        return surface.child(body).fill(p.popover).h_full();
    }
    // The sheet lies over the chat: a press on its blank space stays on it.
    let sheet = if open { surface.on_background_press(|_: &mut S| {}) } else { surface };
    // The corners clip inside the surface: Rune clips an element's own shadow with it, and the
    // divider reaches past the edge.
    let sheet = sheet
        .child(body.clip_rounded(RADII.sheet))
        .fill(p.popover)
        .pin(None, Some(FLOATING_TOP), Some(FLOATING_EDGE), Some(floating_above + FLOATING_EDGE))
        .radius(RADII.sheet)
        .paint_order(55);
    p.apply_shadows(sheet, p.elevation.dialog)
}
