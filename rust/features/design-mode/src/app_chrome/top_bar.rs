//! Chat top bar design-mode controls: `DesignModeToggle` (⇧⌘L), design-mode tight-header
//! `WorkspaceToolButtons` folding, and `ChatTitleMenu` truncation & hover metadata
//! (`renderer/components/chat-top-bar.tsx`).

use std::rc::Rc;

use aiden_icons::lucide;
use aiden_keymap::{
    CommandId, KeyboardPlatform, aria_key_shortcut_for_platform, command, pretty_accelerator_for_platform,
};
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::MenuState;
use aiden_ui::layers::LayerStack;
use aiden_ui::pal::to_shadow;
use aiden_ui::{Pal, Type};
use rune::{Align, El, HasPopup, Key, KeyEvent, Side, Tx, col, el, icon, row, text};

use crate::app_chrome::design_mode::{DesignModeControls, DesignModeSource, DesignModeStore};
use crate::app_chrome::types::{ActionHandler, BoolActionHandler, StrActionHandler};

/// Callback invoked when the top-bar Design mode toggle is pressed.
pub type DesignModeToggleHandler<S> = Rc<dyn Fn(&mut S, bool, DesignModeSource, &mut Tx)>;

/// Key of the `Design mode` top-bar toggle button.
pub const DESIGN_MODE_TOGGLE_KEY: &str = "design-mode-toggle";
/// Key of the `More workspace tools` overflow trigger button.
pub const MORE_WORKSPACE_TOOLS_KEY: &str = "workspace-tools-more";
/// Key of the `More workspace tools` dropdown menu.
pub const WORKSPACE_TOOLS_MENU_KEY: &str = "workspace-tools-menu";
/// Key of the chat title menu trigger button (persisted chat).
pub const CHAT_TITLE_MENU_KEY: &str = "chat-title-menu";
/// Key of the static chat title text (draft / unpersisted chat).
pub const CHAT_TITLE_TEXT_KEY: &str = "chat-title-text";

/// Header content width below which individual workspace tools fold into the overflow menu.
pub const COMPACT_TOOLBAR_CONTENT_WIDTH: f32 = 680.0;

/// Header content width below which Quick View and Terminal fold into the overflow menu in design mode.
pub const TIGHT_TOOLBAR_CONTENT_WIDTH: f32 = 480.0;

/// Computed top-bar density for a header's content width.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolbarDensity {
    Regular,
    Compact,
    Tight,
}

/// Computes [`ToolbarDensity`] from the header's inner content width (`useToolbarDensity`).
pub fn toolbar_density(content_width: f32) -> ToolbarDensity {
    if content_width < TIGHT_TOOLBAR_CONTENT_WIDTH {
        ToolbarDensity::Tight
    } else if content_width < COMPACT_TOOLBAR_CONTENT_WIDTH {
        ToolbarDensity::Compact
    } else {
        ToolbarDensity::Regular
    }
}

/// Shortcut strings for `design.toggle` (`Command+Shift+L` by default) on `platform`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignToggleShortcut {
    pub binding: String,
    pub aria_keyshortcuts: String,
    pub pretty: String,
    pub title: String,
}

/// Computes `aria-keyshortcuts` and hover `title` for `DesignModeToggle` using `aiden-keymap`.
pub fn design_toggle_shortcut(
    platform: KeyboardPlatform,
    override_binding: Option<&str>,
) -> Option<DesignToggleShortcut> {
    let default_binding = command(CommandId::DesignToggle).default_binding;
    let binding = override_binding.or(default_binding)?;
    if binding.is_empty() {
        return None;
    }
    let aria_keyshortcuts = aria_key_shortcut_for_platform(Some(binding), platform)?;
    let pretty = pretty_accelerator_for_platform(Some(binding), platform);
    let title = format!("Design mode ({pretty})");
    Some(DesignToggleShortcut { binding: binding.to_owned(), aria_keyshortcuts, pretty, title })
}

/// Builds the Rune `DesignModeToggle` button (`renderer/components/chat-top-bar.tsx`).
/// Returns `None` when `controls` are absent or belong to another chat.
#[allow(clippy::too_many_arguments, reason = "explicit top bar toggle props")]
pub fn design_mode_toggle_view<S: 'static>(
    bar_chat_id: Option<&str>,
    controls: Option<&DesignModeControls>,
    platform: KeyboardPlatform,
    override_binding: Option<&str>,
    on_toggle: DesignModeToggleHandler<S>,
    p: &Pal,
    t: &Type,
) -> Option<El> {
    let scoped = DesignModeStore::controls_for_bar(controls, bar_chat_id)?;
    let next_on = !scoped.on;
    let shortcut = design_toggle_shortcut(platform, override_binding);
    let title = shortcut.as_ref().map_or_else(|| "Design mode".to_owned(), |s| s.title.clone());

    let mut btn = Button::<S>::new(DESIGN_MODE_TOGGLE_KEY, "Design mode")
        .icon_only()
        .icon(&lucide::PENCIL_RULER)
        .variant(Variant::Bar)
        .size(Size::Small)
        .pressed(scoped.on)
        .on_press(move |s, tx| on_toggle(s, next_on, DesignModeSource::Toggle, tx))
        .build(p, t)
        .help(title);

    if let Some(s) = shortcut {
        btn = btn.description(s.aria_keyshortcuts);
    }
    Some(btn)
}

/// Where a foldable toolbar action sits while there is room in the header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FoldablePlacement {
    Leading,
    #[default]
    Tools,
}

/// A header action (Quick View, Terminal) that folds into the overflow menu when tight in design mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoldableToolbarAction {
    pub key: String,
    pub label: String,
    pub placement: FoldablePlacement,
    pub available: bool,
    pub disabled: bool,
    pub active: bool,
}

impl FoldableToolbarAction {
    /// Creates an available, enabled foldable action.
    pub fn new(key: impl Into<String>, label: impl Into<String>, placement: FoldablePlacement) -> Self {
        Self { key: key.into(), label: label.into(), placement, available: true, disabled: false, active: false }
    }
}

/// Interactive state for the workspace tools header section (`WorkspaceToolButtons`).
#[derive(Debug, Clone)]
pub struct WorkspaceToolButtonsState {
    pub chat_id: String,
    pub toolbar_width: f32,
    pub has_workspace: bool,
    pub has_folder: bool,
    pub has_folder_access: bool,
    pub is_repo: bool,
    pub devices_enabled: bool,
    pub subagents_enabled: bool,
    pub git_operation_dimmed: bool,
    pub foldable: Vec<FoldableToolbarAction>,
    pub overflow_menu: MenuState,
}

impl WorkspaceToolButtonsState {
    /// Creates a workspace tools bar state at `toolbar_width`.
    pub fn new(chat_id: impl Into<String>, toolbar_width: f32) -> Self {
        Self {
            chat_id: chat_id.into(),
            toolbar_width,
            has_workspace: true,
            has_folder: true,
            has_folder_access: true,
            is_repo: false,
            devices_enabled: false,
            subagents_enabled: false,
            git_operation_dimmed: false,
            foldable: Vec::new(),
            overflow_menu: MenuState::new(),
        }
    }

    /// Current toolbar density.
    pub fn density(&self) -> ToolbarDensity {
        toolbar_density(self.toolbar_width)
    }

    /// Whether foldable actions fold into the overflow menu: ONLY when `Tight` AND design mode is on.
    pub fn is_tight(&self, controls: Option<&DesignModeControls>) -> bool {
        let design_on = DesignModeStore::controls_for_bar(controls, Some(&self.chat_id)).is_some_and(|c| c.on);
        self.density() == ToolbarDensity::Tight && design_on
    }

    /// Opens or closes the overflow menu.
    pub fn set_overflow_open(&mut self, layers: &mut LayerStack, open: bool, highlight_first: bool) {
        self.overflow_menu.set_open(layers, open, highlight_first);
    }

    fn standard_tool_labels(&self) -> Vec<(&'static str, &'static str)> {
        if !self.has_workspace {
            return Vec::new();
        }
        let mut out = Vec::new();
        if self.has_folder && self.has_folder_access && self.is_repo {
            out.push(("review", "Changes"));
        }
        out.push(("browser", "Browser"));
        if self.devices_enabled {
            out.push(("devices", "Devices"));
        }
        if self.has_folder && self.has_folder_access {
            out.push(("files", "Files"));
        }
        out
    }

    fn overflow_tool_labels(&self) -> Vec<(&'static str, &'static str)> {
        if !self.has_workspace {
            return Vec::new();
        }
        let compact = self.density() != ToolbarDensity::Regular;
        let mut out = if compact { self.standard_tool_labels() } else { Vec::new() };
        out.push(("context", "Context"));
        if self.subagents_enabled {
            out.push(("subagents", "Subagents"));
        }
        out
    }
}

/// Handlers for [`workspace_tool_buttons_view`].
pub struct WorkspaceToolsHandlers<S> {
    pub on_select_foldable: StrActionHandler<S>,
    pub on_select_tool: StrActionHandler<S>,
    pub on_toggle_menu: BoolActionHandler<S>,
    pub on_dismiss_menu: ActionHandler<S>,
}

/// Builds the Rune `WorkspaceToolButtons` view (`renderer/components/chat-top-bar.tsx`).
pub fn workspace_tool_buttons_view<S: 'static>(
    state: &WorkspaceToolButtonsState,
    controls: Option<&DesignModeControls>,
    handlers: WorkspaceToolsHandlers<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let tight = state.is_tight(controls);
    let compact = state.density() != ToolbarDensity::Regular;

    let mut bar = row().key("workspace-tool-buttons").items_center().gap(2.0);

    if !tight {
        let leading: Vec<&FoldableToolbarAction> =
            state.foldable.iter().filter(|a| a.available && a.placement == FoldablePlacement::Leading).collect();
        if !leading.is_empty() {
            let mut lead_group = row().items_center().gap(2.0);
            for action in leading {
                let key = action.key.clone();
                let on_sel = handlers.on_select_foldable.clone();
                lead_group = lead_group.child(
                    Button::<S>::new(format!("toolbar-foldable-{}", action.key), action.label.clone())
                        .variant(Variant::Bar)
                        .size(Size::Small)
                        .disabled(action.disabled)
                        .on_press(move |s, tx| on_sel(s, &key, tx))
                        .build(p, t),
                );
            }
            bar = bar.child(lead_group).child(el().w(1.0).h(16.0).mx(4.0).fill(p.separator).a11y_hidden());
        }

        for action in state.foldable.iter().filter(|a| a.available && a.placement == FoldablePlacement::Tools) {
            let key = action.key.clone();
            let on_sel = handlers.on_select_foldable.clone();
            bar = bar.child(
                Button::<S>::new(format!("toolbar-foldable-{}", action.key), action.label.clone())
                    .variant(Variant::Bar)
                    .size(Size::Small)
                    .disabled(action.disabled)
                    .on_press(move |s, tx| on_sel(s, &key, tx))
                    .build(p, t),
            );
        }
    }

    if !compact {
        for (id, label) in state.standard_tool_labels() {
            let tool_id = id.to_owned();
            let on_tool = handlers.on_select_tool.clone();
            bar = bar.child(
                Button::<S>::new(format!("workspace-tool-{id}"), format!("Show {label}"))
                    .variant(Variant::Bar)
                    .size(Size::Small)
                    .disabled(state.git_operation_dimmed)
                    .on_press(move |s, tx| on_tool(s, &tool_id, tx))
                    .build(p, t)
                    .help(label),
            );
        }
    }

    let menu_actions: Vec<&FoldableToolbarAction> =
        if tight { state.foldable.iter().filter(|a| a.available).collect() } else { Vec::new() };
    let menu_tools = state.overflow_tool_labels();

    if !menu_actions.is_empty() || !menu_tools.is_empty() {
        let on_toggle_click = handlers.on_toggle_menu.clone();
        let on_toggle_key = handlers.on_toggle_menu;
        let more_btn = Button::<S>::new(MORE_WORKSPACE_TOOLS_KEY, "More workspace tools")
            .icon_only()
            .icon(&lucide::ELLIPSIS)
            .variant(Variant::Bar)
            .size(Size::Small)
            .expanded(state.overflow_menu.open)
            .disabled(state.git_operation_dimmed)
            .on_press(move |s, tx| on_toggle_click(s, false, tx))
            .build(p, t)
            .has_popup(HasPopup::Menu)
            .help("More workspace tools")
            .on_key(move |s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
                if ev.key == Key::Enter {
                    on_toggle_key(s, true, tx);
                    return true;
                }
                false
            });
        bar = bar.child(more_btn);
    }

    let mut root = col().key("workspace-tools-root").child(bar);

    if state.overflow_menu.open && (!menu_actions.is_empty() || !menu_tools.is_empty()) {
        let dismiss = handlers.on_dismiss_menu.clone();
        let dismiss_key = handlers.on_dismiss_menu;
        let mut menu_el = col()
            .key(WORKSPACE_TOOLS_MENU_KEY)
            .role("menu")
            .min_w(192.0)
            .radius(RADII.popover)
            .fill(p.popover)
            .padding(4.0)
            .anchored(MORE_WORKSPACE_TOOLS_KEY.to_owned(), Side::Bottom, Align::End, 6.0)
            .raise()
            .modal_tx(true, move |s: &mut S, tx: &mut Tx| dismiss(s, tx))
            .on_key(move |s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
                if ev.key == Key::Escape {
                    dismiss_key(s, tx);
                    return true;
                }
                false
            });
        for s in p.elevation.popover {
            menu_el = menu_el.box_shadow(to_shadow(s));
        }

        for action in &menu_actions {
            let key = action.key.clone();
            let on_sel = handlers.on_select_foldable.clone();
            let mut item = row()
                .key(format!("folded-toolbar-action-{}", action.key))
                .role("menuitem")
                .label(action.label.clone())
                .focusable(!action.disabled)
                .items_center()
                .min_h(28.0)
                .px(8.0)
                .py(4.0)
                .radius(RADII.menu)
                .fill(aiden_ui::pal::CLEAR)
                .hover_fill(p.fill_accent.rest)
                .child(text(action.label.clone()).font(t.regular).color(p.text));
            if action.disabled {
                item = item.disabled(true);
            } else {
                item = item.on_press(move |s: &mut S, tx: &mut Tx| on_sel(s, &key, tx));
            }
            menu_el = menu_el.child(item);
        }

        if !menu_actions.is_empty() && !menu_tools.is_empty() {
            menu_el = menu_el.child(el().role("separator").h(1.0).my(4.0).w_full().fill(p.separator));
        }

        for (id, label) in menu_tools {
            let tool_id = id.to_owned();
            let on_tool = handlers.on_select_tool.clone();
            menu_el = menu_el.child(
                row()
                    .key(format!("overflow-tool-{id}"))
                    .role("menuitem")
                    .label(label.to_owned())
                    .focusable(true)
                    .items_center()
                    .min_h(28.0)
                    .px(8.0)
                    .py(4.0)
                    .radius(RADII.menu)
                    .fill(aiden_ui::pal::CLEAR)
                    .hover_fill(p.fill_accent.rest)
                    .on_press(move |s: &mut S, tx: &mut Tx| on_tool(s, &tool_id, tx))
                    .child(text(label.to_owned()).font(t.regular).color(p.text)),
            );
        }

        root = root.child(menu_el);
    }

    root
}

/// Interactive state for `ChatTitleMenu` (`renderer/components/chat-top-bar.tsx`).
#[derive(Debug, Clone, Default)]
pub struct ChatTitleMenuState {
    pub title: String,
    pub persisted: bool,
    pub duplicate_disabled_reason: Option<String>,
    pub menu_open: bool,
}

impl ChatTitleMenuState {
    /// Creates a chat title menu state.
    pub fn new(title: impl Into<String>, persisted: bool) -> Self {
        Self { title: title.into(), persisted, duplicate_disabled_reason: None, menu_open: false }
    }
}

/// Builds the Rune `ChatTitleMenu` view (`renderer/components/chat-top-bar.tsx`).
/// Both persisted and draft titles preserve the full title as accessible name and hover `help`
/// (`title` attribute) even when visually truncated in a narrow column.
pub fn chat_title_menu_view<S: 'static>(
    state: &ChatTitleMenuState,
    on_toggle_menu: ActionHandler<S>,
    p: &Pal,
    t: &Type,
) -> El {
    if !state.persisted {
        return text(state.title.clone())
            .key(CHAT_TITLE_TEXT_KEY)
            .label(state.title.clone())
            .help(state.title.clone())
            .font(t.strong_plain)
            .color(p.text)
            .truncate()
            .min_w(0.0);
    }

    Button::<S>::new(CHAT_TITLE_MENU_KEY, state.title.clone())
        .aria_label(state.title.clone())
        .variant(Variant::Bar)
        .size(Size::Small)
        .padding(6.0)
        .gap(4.0)
        .expanded(state.menu_open)
        .on_press(move |s, tx| on_toggle_menu(s, tx))
        .content(
            row()
                .items_center()
                .gap(4.0)
                .min_w(0.0)
                .child(
                    text(state.title.clone())
                        .key(CHAT_TITLE_TEXT_KEY)
                        .font(t.strong_plain)
                        .color(p.text)
                        .help(state.title.clone())
                        .truncate()
                        .min_w(0.0),
                )
                .child(icon(&lucide::CHEVRON_DOWN, 14.0).color(p.text3).a11y_hidden()),
        )
        .build(p, t)
        .has_popup(HasPopup::Menu)
        .help(state.title.clone())
}
